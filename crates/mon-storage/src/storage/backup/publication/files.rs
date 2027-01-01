//! Exclusive new paths, no overwrite, and cleanup of only inode-owned entries.
use super::*;

struct Owned {
    path: PathBuf,
    metadata: Metadata,
    directory: bool,
    proof: Option<(u64, String)>,
    // 内容を照合した時点の実体の情報。
    stamp: Option<Metadata>,
}
pub(super) struct Installed<'a> {
    root: PathBuf,
    owned: Vec<Owned>,
    keep: bool,
    journal: Option<journal::Journal<'a>>,
}
fn same_inode(a: &Metadata, b: &Metadata) -> bool {
    #[cfg(any(unix, windows))]
    {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        a.dev() == b.dev() && a.ino() == b.ino() && a.file_type() == b.file_type()
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (a, b);
        false
    } // Windows cleanup is deliberately not claimed.
}
fn directory(path: &Path) -> Result<(), String> {
    if !crate::native_fs::symlink_metadata(path)
        .map_err(|e| e.to_string())?
        .is_dir()
        || path.canonicalize().map_err(|e| e.to_string())? != path
    {
        return Err("追加復元の親フォルダーが変更されています".into());
    }
    Ok(())
}
fn copy(
    input: &mut File,
    output: &mut File,
    expected: u64,
    check: &impl Fn() -> bool,
) -> Result<(), String> {
    let mut buffer = [0_u8; BUFFER_BYTES];
    let mut size = 0_u64;
    loop {
        check_cancelled(check)?;
        let count = input.read(&mut buffer).map_err(|e| e.to_string())?;
        size += count as u64;
        // 外部で伸びたファイルを読み続けない。
        if size > expected || (count == 0 && size != expected) {
            return Err("管理ファイルのサイズが変更されています".into());
        }
        if count == 0 {
            return Ok(());
        }
        output
            .write_all(&buffer[..count])
            .map_err(|e| e.to_string())?;
        mon_core::observation::advance(count as u64);
    }
}
fn sync_directory(path: &Path) -> Result<(), String> {
    crate::native_fs::sync_directory(path)
}
impl<'a> Installed<'a> {
    fn create_directory(&mut self, path: PathBuf) -> Result<(), String> {
        directory(path.parent().ok_or("追加復元の親パスがありません")?)?;
        // unix では DirBuilderExt::mode が &mut self を要する。Windows では変更しないため警告を抑える。
        #[cfg_attr(windows, allow(unused_mut))]
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&path).map_err(|e| e.to_string())?;
        #[cfg(windows)]
        crate::windows_files::set_private(&path)?;
        self.owned.push(Owned {
            metadata: crate::native_fs::symlink_metadata(&path).map_err(|e| e.to_string())?,
            path,
            directory: true,
            proof: None,
            stamp: None,
        });
        if let Some(journal) = &self.journal {
            journal.record(
                &self.owned.last().ok_or("復元実体がありません")?.path,
                &self.owned.last().ok_or("復元実体がありません")?.metadata,
            )?;
        }
        Ok(())
    }
    pub(super) fn prepare(
        root: &Path,
        sealed: &SealedWorkspace,
        check: &impl Fn() -> bool,
    ) -> Result<Self, String> {
        Self::prepare_inner(root, sealed, None, check)
    }
    pub(super) fn prepare_recorded(
        root: &Path,
        sealed: &SealedWorkspace,
        journal: journal::Journal<'a>,
        check: &impl Fn() -> bool,
    ) -> Result<Self, String> {
        Self::prepare_inner(root, sealed, Some(journal), check)
    }
    fn prepare_inner(
        root: &Path,
        sealed: &SealedWorkspace,
        journal: Option<journal::Journal<'a>>,
        check: &impl Fn() -> bool,
    ) -> Result<Self, String> {
        directory(root)?;
        let mut install = Self {
            root: root.into(),
            owned: vec![],
            keep: false,
            journal,
        };
        let parent = root.join(mon_native::layout::MEETINGS);
        match crate::native_fs::symlink_metadata(&parent) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                install.create_directory(parent.clone())?
            }
            Err(e) => return Err(e.to_string()),
            Ok(_) => directory(&parent)?,
        }
        for meeting in read_meetings(sealed.connection())? {
            check_cancelled(check)?;
            if !Uuid::parse_str(&meeting.id).is_ok_and(|id| id.to_string() == meeting.id) {
                return Err("追加復元の会議IDが不正です".into());
            }
            let path = parent.join(meeting.id);
            install.create_directory(path.clone())?;
            install.create_directory(path.join("restored"))?;
        }
        let voice_assets = crate::storage::voice::audio::assets(sealed.connection())?;
        if !voice_assets.is_empty() {
            let parent = root.join(mon_native::layout::VOICES);
            match crate::native_fs::symlink_metadata(&parent) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    install.create_directory(parent.clone())?
                }
                Err(e) => return Err(e.to_string()),
                Ok(_) => directory(&parent)?,
            }
            let people: std::collections::BTreeSet<_> = voice_assets
                .iter()
                .map(|a| a.relative_path.split('/').nth(1).unwrap().to_owned())
                .collect();
            for person in people {
                install.create_directory(parent.join(person))?;
            }
        }
        let total = sealed.audio_bytes();
        mon_core::observation::stage("copying_restore", Some(total), "bytes");
        let mut query = sealed.connection().prepare("SELECT id,meeting_id,relative_path,media_type,size_bytes,content_hash,state FROM file_assets WHERE state='ready' UNION ALL SELECT id,'',relative_path,'audio/wav',size_bytes,content_hash,state FROM voice_sample_audio WHERE state='ready' ORDER BY id").map_err(|e|e.to_string())?;
        let mut rows = query.query([]).map_err(|e| e.to_string())?;
        while let Some(row) = rows.next().map_err(|e| e.to_string())? {
            check_cancelled(check)?;
            let asset = FileAsset {
                id: row.get(0).map_err(|e| e.to_string())?,
                meeting_id: row.get(1).map_err(|e| e.to_string())?,
                relative_path: row.get(2).map_err(|e| e.to_string())?,
                media_type: row.get(3).map_err(|e| e.to_string())?,
                size_bytes: row.get(4).map_err(|e| e.to_string())?,
                content_hash: row.get(5).map_err(|e| e.to_string())?,
                state: row.get(6).map_err(|e| e.to_string())?,
            };
            if (!asset.meeting_id.is_empty()
                && asset.relative_path
                    != format!("meetings/{}/restored/{}", asset.meeting_id, asset.id))
                || asset.size_bytes < 0
            {
                return Err("追加復元の管理パスが不正です".into());
            }
            let target = crate::native_fs::join(root, &asset.relative_path);
            directory(target.parent().ok_or("追加復元の親パスがありません")?)?;
            let source = sealed.source(&asset.relative_path)?;
            let (mut input, before) = open_source(&source.path)?;
            if !same_file(&source.stamp, &before) {
                return Err("追加復元中に管理ファイルが変更されています".into());
            }
            let mut output = private_file(&target)?;
            install.owned.push(Owned {
                metadata: crate::native_fs::metadata(&output).map_err(|e| e.to_string())?,
                path: target,
                directory: false,
                proof: Some((asset.size_bytes as u64, asset.content_hash)),
                stamp: None,
            });
            if let Some(journal) = &install.journal {
                journal.record(
                    &install.owned.last().ok_or("復元実体がありません")?.path,
                    &install.owned.last().ok_or("復元実体がありません")?.metadata,
                )?;
            }
            // 中身の照合は、ディスクへ同期した後の読み戻しで行う。
            copy(&mut input, &mut output, asset.size_bytes as u64, check)?;
            if !same_file(
                &before,
                &crate::native_fs::metadata(&input).map_err(|e| e.to_string())?,
            ) || !same_file(
                &before,
                &crate::native_fs::symlink_metadata(&source.path).map_err(|e| e.to_string())?,
            ) {
                return Err("追加復元中に管理ファイルが変更されています".into());
            }
            output.sync_all().map_err(|e| e.to_string())?;
        }
        mon_core::observation::report("copying_restore", total, total, "bytes");
        install.read_back(total, check)?;
        for entry in install.owned.iter().rev().filter(|entry| entry.directory) {
            sync_directory(&entry.path)?;
        }
        sync_directory(&parent)?;
        sync_directory(root)?;
        Ok(install)
    }
    /// 置いた実体が、この操作で作ったものから差し替わっていないことを確かめる。
    fn inspect_entry(&self, entry: &Owned) -> Result<Metadata, String> {
        directory(entry.path.parent().ok_or("追加復元の親パスがありません")?)?;
        let now = crate::native_fs::symlink_metadata(&entry.path).map_err(|e| e.to_string())?;
        if !same_inode(&entry.metadata, &now) {
            return Err("追加復元の専用保存先が変更されています".into());
        }
        // Windows の `native_fs::Metadata` は、ハンドルから読んだリンク数（nNumberOfLinks）と、
        // ACL から導いた mode（非公開なら 0o600/0o700、それ以外は 0o777）を返す。
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        if now.mode() & 0o077 != 0 || (!entry.directory && now.nlink() != 1) {
            return Err("追加復元の非公開権限・リンク数が変更されています".into());
        }
        Ok(now)
    }
    /// 置いたファイルを読み戻して内容を照合し、照合した時点の実体の情報を残す。
    fn read_back(&mut self, total: u64, check: &impl Fn() -> bool) -> Result<(), String> {
        directory(&self.root)?;
        mon_core::observation::stage("checking_restore", Some(total), "bytes");
        for index in 0..self.owned.len() {
            check_cancelled(check)?;
            let entry = &self.owned[index];
            let now = self.inspect_entry(entry)?;
            let Some(proof) = &entry.proof else {
                continue;
            };
            let actual = digest_file_with(&entry.path, |file, size| {
                stream_observed(file, None, size, check)
            })?;
            let after =
                crate::native_fs::symlink_metadata(&entry.path).map_err(|e| e.to_string())?;
            if actual != *proof || !same_file(&now, &after) {
                return Err("公開前の管理ファイルのSHA・容量が不正です".into());
            }
            self.owned[index].stamp = Some(now);
        }
        mon_core::observation::report("checking_restore", total, total, "bytes");
        Ok(())
    }
    /// 読み戻しで照合した後は、中身を読み直さずに実体の情報を比べる。
    pub(super) fn verify(&self, check: &impl Fn() -> bool) -> Result<(), String> {
        directory(&self.root)?;
        for entry in &self.owned {
            check_cancelled(check)?;
            let now = self.inspect_entry(entry)?;
            if entry.proof.is_some()
                && !entry
                    .stamp
                    .as_ref()
                    .is_some_and(|stamp| same_file(stamp, &now))
            {
                return Err("公開前の管理ファイルのSHA・容量が不正です".into());
            }
        }
        Ok(())
    }
    pub(super) fn keep(&mut self) {
        self.keep = true;
    }
    pub(super) fn completed(&self, db: &Connection) -> Result<(), String> {
        self.journal
            .as_ref()
            .ok_or("公開する復元回収記録がありません")?
            .completed(db)
    }
}
impl Drop for Installed<'_> {
    fn drop(&mut self) {
        if self.keep {
            return;
        }
        if let Some(journal) = &self.journal {
            // Durable batch/body checks precede ANY unlink, even on unwind
            // immediately after a successful DB commit.
            let _ = journal.recover();
            return;
        }
        for entry in self.owned.iter().rev() {
            // No recursive deletion: substituted ancestors/inodes and unknown
            // files are never removed, even if this leaves a recoverable orphan.
            let safe = directory(&self.root).is_ok()
                && entry.path.parent().is_some_and(|p| directory(p).is_ok())
                && crate::native_fs::symlink_metadata(&entry.path)
                    .is_ok_and(|m| same_inode(&entry.metadata, &m));
            if safe {
                if entry.directory {
                    let _ = std::fs::remove_dir(&entry.path);
                } else {
                    let _ = std::fs::remove_file(&entry.path);
                }
            }
        }
    }
}
