//! Exclusive new paths, no overwrite, and cleanup of only inode-owned entries.
use super::*;

struct Owned {
    path: PathBuf,
    metadata: Metadata,
    directory: bool,
    proof: Option<(u64, String)>,
    // 内容を照合した時点の実体の情報。
    stamp: Option<Metadata>,
    // 作業領域から移したファイルの元の位置。
    origin: Option<PathBuf>,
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
const CHANGED: &str = "追加復元中に管理ファイルが変更されています";

/// 展開して照合した時点から変わっていない、展開先の実体の情報。
fn unchanged(source: &restore_fixed::workspace::seal::Source) -> Result<Metadata, String> {
    let now = crate::native_fs::symlink_metadata(&source.path).map_err(|e| e.to_string())?;
    if !same_file(&source.stamp, &now) {
        return Err(CHANGED.into());
    }
    Ok(now)
}
/// 同じドライブ内で、上書きせずにファイルを移す。実体とアクセス権は変わらない。
fn move_file(from: &Path, to: &Path) -> Result<(), String> {
    let folder = |path: &Path| {
        crate::storage::publication_files::Directory::open(
            path.parent().ok_or("追加復元の親パスがありません")?,
        )
    };
    let name = |path: &Path| {
        path.file_name()
            .and_then(|name| name.to_str())
            .map(str::to_owned)
            .ok_or_else(|| "追加復元の管理パスが不正です".to_owned())
    };
    folder(from)?.move_to(&name(from)?, &folder(to)?, &name(to)?)
}

fn sync_directory(path: &Path) -> Result<(), String> {
    #[cfg(test)]
    counted::add(&counted::DIRECTORY_SYNCS);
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
            origin: None,
        });
        #[cfg(test)]
        fault::at("created")?;
        if let Some(journal) = &self.journal {
            journal.record(
                &self.owned.last().ok_or("復元実体がありません")?.path,
                &self.owned.last().ok_or("復元実体がありません")?.metadata,
            )?;
        }
        Ok(())
    }
    #[cfg(test)]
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
        let first = install.owned.len();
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
            let source = sealed.source(&asset.relative_path)?;
            install.owned.push(Owned {
                metadata: unchanged(source)?,
                path: crate::native_fs::join(root, &asset.relative_path),
                directory: false,
                proof: Some((asset.size_bytes as u64, asset.content_hash)),
                stamp: None,
                origin: Some(source.path.clone()),
            });
        }
        // 移しても実体は変わらないので、1つ目を移す前に全てを1回で記録する。どこで異常終了
        // しても、置いたファイルには記録があり、次の起動で回収できる。
        #[cfg(test)]
        fault::at("listed")?;
        if let Some(journal) = &install.journal {
            journal.record_all(
                install.owned[first..]
                    .iter()
                    .map(|entry| (entry.path.as_path(), &entry.metadata)),
            )?;
        }
        #[cfg(test)]
        fault::at("recorded")?;
        // 作業領域は同じドライブにあるので、書き直さずに移す。
        for (moved, entry) in install.owned[first..].iter().enumerate() {
            #[cfg(not(test))]
            let _ = moved;
            #[cfg(test)]
            fault::at(&format!("move-{moved}"))?;
            check_cancelled(check)?;
            directory(entry.path.parent().ok_or("追加復元の親パスがありません")?)?;
            let origin = entry.origin.as_ref().ok_or("復元実体がありません")?;
            // 展開して照合した時点から変わっていないことを、移す直前にも確かめる。中身は
            // 置いた後に読み戻して照合する。
            let now = crate::native_fs::symlink_metadata(origin).map_err(|e| e.to_string())?;
            if !same_file(&entry.metadata, &now) {
                return Err(CHANGED.into());
            }
            #[cfg(test)]
            fault::at(&format!("recorded-{moved}"))?;
            move_file(origin, &entry.path)?;
            if let Some((size, _)) = &entry.proof {
                mon_core::observation::advance(*size);
            }
        }
        mon_core::observation::report("copying_restore", total, total, "bytes");
        #[cfg(test)]
        fault::at("moved")?;
        install.read_back(total, check)?;
        install.sync_directories()?;
        Ok(install)
    }
    /// 置いたものを公開の前にディスクへ確定する。フォルダーは、置いた数によらず1回ずつ同期する。
    fn sync_directories(&self) -> Result<(), String> {
        let mut folders = std::collections::BTreeSet::from([self.root.as_path()]);
        for entry in &self.owned {
            if entry.directory {
                folders.insert(&entry.path);
            }
            let mut parent = entry.path.parent();
            while let Some(path) = parent.filter(|path| *path != self.root) {
                if !folders.insert(path) {
                    break;
                }
                parent = path.parent();
            }
        }
        // 子を先に同期する。
        for folder in folders.into_iter().rev() {
            sync_directory(folder)?;
        }
        Ok(())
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
            #[cfg(test)]
            fault::at("read-back")?;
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
        // 確定の前と分かるときだけ、移した音声を作業領域へ戻して、同じバックアップで
        // 再試行できるようにする。戻せなくても元の失敗はそのまま返る。
        if self
            .journal
            .as_ref()
            .is_none_or(journal::Journal::unpublished)
        {
            for entry in self.owned.iter().rev() {
                let Some(origin) = &entry.origin else {
                    continue;
                };
                if crate::native_fs::symlink_metadata(&entry.path)
                    .is_ok_and(|now| same_inode(&entry.metadata, &now))
                {
                    let _ = move_file(&entry.path, origin);
                }
            }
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

/// 試験用：復元の途中の決まった位置で、エラー・取り消し・異常終了を起こす。
#[cfg(test)]
pub(in crate::storage::backup) mod fault {
    type Hook = Box<dyn FnMut(&str) -> Result<(), String>>;
    thread_local! {
        static HOOK: std::cell::RefCell<Option<Hook>> = const { std::cell::RefCell::new(None) };
    }
    pub struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            HOOK.with(|hook| hook.replace(None));
        }
    }
    pub fn set(hook: impl FnMut(&str) -> Result<(), String> + 'static) -> Guard {
        HOOK.with(|slot| slot.replace(Some(Box::new(hook))));
        Guard
    }
    pub fn at(point: &str) -> Result<(), String> {
        HOOK.with(|hook| {
            hook.borrow_mut()
                .as_mut()
                .map_or(Ok(()), |hook| hook(point))
        })
    }
}
