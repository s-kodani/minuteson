mod legacy;
use super::audio_publication::cleanup::{observe, RetiredAudio};
use super::*;
use crate::audio::VerifiedAudio;
use crate::audio_import::{
    available_bytes, check_cancelled, is_cancellation_error, AudioInfo, FileEvidence,
    ImportManifest, ImportOptions, SavedAudio,
};
use mon_native::file_verification::{Fingerprint, StableFile};
use rusqlite::TransactionBehavior;
use std::fs::File;
use std::io::{Read, Seek, Write};

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ImportSnapshot {
    pub id: String,
    pub meeting_id: String,
    pub state: String,
    pub original_file_name: String,
    pub info: AudioInfo,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
}
/// How an import that did not finish ended.
#[derive(Debug, PartialEq, Eq)]
pub enum ImportError {
    /// Stopped on request.
    Cancelled,
    Failed(String),
}
impl ImportError {
    /// Sorts the error that ended an import. A checkpoint that saw
    /// the request returns one of the cancellation messages; the request alone
    /// cannot tell it from a failure that happened at the same time.
    pub fn of_unsaved(error: String, cancel_requested: bool) -> Self {
        if cancel_requested && is_cancellation_error(&error) {
            Self::Cancelled
        } else {
            Self::Failed(error)
        }
    }
}

/// The managed copy and the saved WAV as the import or its recovery read them. What
/// follows compares size, modification time and file ID instead of hashing again.
pub(in crate::storage) struct ImportFiles {
    original: RetiredAudio,
    audio: RetiredAudio,
}
impl ImportFiles {
    pub(in crate::storage) fn original(&self) -> RetiredAudio {
        self.original.clone()
    }
    pub(in crate::storage) fn require_audio(
        &self,
        storage: &Storage,
        meeting: &str,
        size: i64,
        hash: &str,
    ) -> Result<(), String> {
        if u64::try_from(size).ok() != Some(self.audio.bytes) || hash != self.audio.hash {
            return Err("取り込みWAVの形式と保存記録が一致しません".into());
        }
        self.audio.require_unchanged(storage, meeting)
    }
}

/// Reads the written and synced WAV back once: its hash, its format, and the
/// frames and size that the decoder reported.
fn read_back_wav(
    storage: &Storage,
    meeting: &str,
    relative: &str,
    expected: &SavedAudio,
    cancelled: &impl Fn() -> bool,
) -> Result<RetiredAudio, String> {
    check_cancelled(cancelled)?;
    let observed = observe(storage, meeting, relative, &|| false)?;
    let proof = Fingerprint::capture(&storage.managed_path(Path::new(relative))?, cancelled)?;
    let mut file = File::open(&proof.path).map_err(|e| e.to_string())?;
    let format = mon_media::pcm::wav_format(&mut file, proof.size)?;
    if !expected.matches(&format) || !crate::audio::wave::valid_size(expected.frames, proof.size) {
        return Err("解析用PCMの形式・長さが復号結果と一致しません".into());
    }
    observed.record(&file, proof.size, proof.sha256)
}

fn unfinished(error: &str) -> String {
    format!("取り込み音声の保存を完了できませんでした。元音声は保持しています: {error}")
}

fn read(db: &Connection, id: &str) -> Result<ImportSnapshot, String> {
    let row: (String,String,String,String,String,Option<String>,Option<String>) = db.query_row(
        "SELECT i.id,i.meeting_id,i.state,i.original_file_name,p.info_json,i.error_code,p.error_message FROM audio_imports i JOIN audio_import_commits p ON p.import_id=i.id AND p.meeting_id=i.meeting_id WHERE i.id=?1",
        params![id], |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?)),
    ).map_err(|e|e.to_string())?;
    let info: AudioInfo = serde_json::from_str(&row.4).map_err(|e| e.to_string())?;
    info.validate()?;
    Ok(ImportSnapshot {
        id: row.0,
        meeting_id: row.1,
        state: row.2,
        original_file_name: row.3,
        info,
        error_code: row.5,
        error_message: row.6,
    })
}
pub(super) fn read_options(db: &Connection, id: &str) -> Result<ImportOptions, String> {
    let (json, hash): (String, String) = db
        .query_row(
            "SELECT options_json,options_hash FROM audio_import_options WHERE import_id=?1",
            params![id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|e| e.to_string())?;
    if json.len() > 1048576 || mon_core::hash::sha256_hex(json.as_bytes()) != hash {
        return Err("取り込み条件のハッシュが一致しません".into());
    }
    let options: ImportOptions = super::schema_43::read_import_options(&json)?;
    options.validate()?;
    Ok(options)
}
impl Storage {
    pub fn import_scratch(&self) -> Result<&Path, String> {
        if self.root.canonicalize().map_err(|e| e.to_string())? != self.root {
            return Err("音声取り込みの保存先は正規の管理パスである必要があります".into());
        }
        Ok(&self.root)
    }
    #[cfg(test)]
    pub(crate) fn begin_audio_import(
        &self,
        title: &str,
        operation: &str,
        file_name: &str,
        source: &Fingerprint,
        info: &AudioInfo,
    ) -> Result<(ImportSnapshot, bool), String> {
        self.begin_audio_import_configured(
            title,
            operation,
            file_name,
            source,
            info,
            &ImportOptions::default(),
        )
    }
    pub fn begin_audio_import_configured(
        &self,
        title: &str,
        operation: &str,
        file_name: &str,
        source: &Fingerprint,
        info: &AudioInfo,
        options: &ImportOptions,
    ) -> Result<(ImportSnapshot, bool), String> {
        info.validate()?;
        options.validate_requested()?;
        let title = title.trim();
        if title.is_empty()
            || title.chars().count() > 200
            || operation.is_empty()
            || operation.len() > 200
            || source.size == 0
            || source.size > i64::MAX as u64
            || source.sha256.len() != 64
            || file_name.is_empty()
            || file_name.chars().count() > 255
            || file_name.chars().any(char::is_control)
        {
            return Err("取り込みの会議名・操作ID・元音声が不正です".into());
        }
        let text = serde_json::to_string(info).map_err(|e| e.to_string())?;
        let mut db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        let old: Option<(String,i64,String,String,String,String)> = tx.query_row(
            "SELECT p.import_id,p.source_size,p.source_hash,p.info_json,i.original_file_name,m.title FROM audio_import_commits p JOIN audio_imports i ON i.id=p.import_id JOIN meetings m ON m.id=p.meeting_id WHERE p.operation_id=?1",
            params![operation],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?)),
        ).optional().map_err(|e|e.to_string())?;
        if let Some((id, size, hash, stored, name, old_title)) = old {
            if size != source.size as i64
                || hash != source.sha256
                || stored != text
                || name != file_name
                || old_title != title
                || read_options(&tx, &id)? != *options
            {
                return Err("同じ操作IDの取り込み条件が一致しません".into());
            }
            return read(&tx, &id).map(|s| (s, false));
        }
        let meeting = Uuid::new_v4().to_string();
        let id = Uuid::new_v4().to_string();
        let now = now_ms()?;
        tx.execute("INSERT INTO meetings(id,title,source_type,lifecycle,created_at,updated_at) VALUES(?1,?2,'audio_import','draft',?3,?3)",params![meeting,title,now]).map_err(|e|e.to_string())?;
        tx.execute("INSERT INTO audio_imports(id,meeting_id,state,original_file_name,detected_format,duration_us,created_at,updated_at) VALUES(?1,?2,'copying',?3,?4,?5,?6,?6)",params![id,meeting,file_name,info.detected_format,info.duration_us,now]).map_err(|e|e.to_string())?;
        tx.execute("INSERT INTO audio_import_commits(import_id,meeting_id,operation_id,source_size,source_hash,info_json) VALUES(?1,?2,?3,?4,?5,?6)",params![id,meeting,operation,source.size as i64,source.sha256,text]).map_err(|e|e.to_string())?;
        let options_json = serde_json::to_string(options).map_err(|e| e.to_string())?;
        let options_hash = mon_core::hash::sha256_hex(options_json.as_bytes());
        tx.execute("INSERT INTO audio_import_options(import_id,options_json,options_hash) VALUES(?1,?2,?3)",params![id,options_json,options_hash]).map_err(|e|e.to_string())?;
        let result = read(&tx, &id)?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok((result, true))
    }
    pub(crate) fn audio_import(&self, id: &str) -> Result<ImportSnapshot, String> {
        let db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        read(&db, id)
    }
    pub fn audio_import_directory(&self, import: &ImportSnapshot) -> Result<PathBuf, String> {
        self.import_scratch()?;
        Uuid::parse_str(&import.id).map_err(|e| e.to_string())?;
        Uuid::parse_str(&import.meeting_id).map_err(|e| e.to_string())?;
        let path = self.managed_path(
            &PathBuf::from(mon_native::layout::MEETINGS)
                .join(&import.meeting_id)
                .join("imports")
                .join(&import.id),
        )?;
        for parent in [
            self.root.join(mon_native::layout::MEETINGS),
            self.root
                .join(mon_native::layout::MEETINGS)
                .join(&import.meeting_id),
            self.root
                .join(mon_native::layout::MEETINGS)
                .join(&import.meeting_id)
                .join("imports"),
            path.clone(),
        ] {
            if parent.symlink_metadata().is_ok()
                && (parent.canonicalize().map_err(|e| e.to_string())? != parent || !parent.is_dir())
            {
                return Err("取り込み領域が管理パス外を参照しています".into());
            }
            std::fs::create_dir(&parent)
                .or_else(|e| {
                    if e.kind() == std::io::ErrorKind::AlreadyExists {
                        Ok(())
                    } else {
                        Err(e)
                    }
                })
                .map_err(|e| e.to_string())?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
                .map_err(|e| e.to_string())?;
        }
        Ok(path)
    }
    pub fn audio_import_converting(&self, id: &str) -> Result<(), String> {
        let changed=self.connection.lock().map_err(|_|"DBロックを取得できません")?.execute("UPDATE audio_imports SET state='converting',updated_at=?2 WHERE id=?1 AND state='copying'",params![id,now_ms()?]).map_err(|e|e.to_string())?;
        if changed != 1 {
            return Err("取り込み状態が変更されました".into());
        }
        Ok(())
    }
    pub fn fail_audio_import(&self, id: &str, code: &str, error: &str) -> Result<(), String> {
        let mut db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        let tx = db.transaction().map_err(|e| e.to_string())?;
        let changed=tx.execute("UPDATE audio_imports SET state='failed',error_code=?2,updated_at=?3 WHERE id=?1 AND state IN ('copying','converting','failed')",params![id,code,now_ms()?]).map_err(|e|e.to_string())?;
        if changed != 1 {
            return Err("保存済み取り込みは失敗状態へ戻せません".into());
        }
        tx.execute(
            "UPDATE audio_import_commits SET error_message=?2 WHERE import_id=?1",
            params![id, error.chars().take(2048).collect::<String>()],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(())
    }
    pub fn audio_import_pending_finalization(&self, id: &str, error: &str) -> Result<(), String> {
        let mut db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        let tx = db.transaction().map_err(|e| e.to_string())?;
        tx.execute("UPDATE audio_imports SET error_code='finalize_pending',updated_at=?2 WHERE id=?1 AND state='converting'",params![id,now_ms()?]).map_err(|e|e.to_string())?;
        tx.execute("UPDATE audio_import_commits SET error_message=?2 WHERE import_id=?1 AND manifest_asset_id IS NULL",params![id,error.chars().take(2048).collect::<String>()]).map_err(|e|e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(())
    }
    /// An import that is already ready stays ready: only the publication of its
    /// WAV is left, which the next start finishes. The failure is still reported.
    fn unfinished_if_ready(&self, id: &str, error: String) -> String {
        if self
            .audio_import(id)
            .is_ok_and(|import| import.state == "ready")
        {
            unfinished(&error)
        } else {
            error
        }
    }
    /// Reconcile a crashed worker by its existing operation, never create or
    /// decode another import. A complete manifest is the recovery boundary.
    pub fn reconcile_audio_import_operation(
        &self,
        operation: &str,
        cancelled: &impl Fn() -> bool,
    ) -> Result<ImportSnapshot, String> {
        let id: Option<String> = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?
            .query_row(
                "SELECT import_id FROM audio_import_commits WHERE operation_id=?1",
                [operation],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| error.to_string())?;
        let id = id.ok_or("取り込み処理が予期せず停止しました。元音声は保持しています")?;
        let before = self.audio_import(&id)?;
        if before.state != "ready"
            && !self
                .audio_import_directory(&before)?
                .join("manifest.json")
                .is_file()
        {
            let error = "取り込み処理は音声確定前に停止しました。元音声から再度取り込んでください";
            self.fail_audio_import(&id, "interrupted", error)?;
            return Err(error.into());
        }
        crate::audio_finalization::complete(&|| cancelled() || self.data_write_blocked(), || {
            self.recover_audio_import_cancellable(&id, cancelled)
        })
        .map_err(|error| self.unfinished_if_ready(&id, error))
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn finalize_audio_import(&self, id: &str) -> Result<ImportSnapshot, String> {
        self.recover_audio_import_cancellable(id, &crate::storage::test_support::never_cancelled)
    }
    pub fn finalize_audio_import_cancellable(
        &self,
        id: &str,
        cancelled: &impl Fn() -> bool,
    ) -> Result<ImportSnapshot, String> {
        self.finalize_audio_import_with(id, cancelled, &|_, _| Ok(()), None)
    }

    fn finalize_audio_import_with(
        &self,
        id: &str,
        cancelled: &impl Fn() -> bool,
        prepare: &impl Fn(&ImportSnapshot, &Path) -> Result<(), String>,
        // Without them (recovery), the files are read once here.
        files: Option<&ImportFiles>,
    ) -> Result<ImportSnapshot, String> {
        mon_core::observation::stage("import_checking_audio", None, "bytes");
        if cancelled() {
            return Err(mon_core::cancellation::IMPORT_SAVED_CHECK.into());
        }
        let before = self.audio_import(id)?;
        let _owner = self.begin_meeting_work(&before.meeting_id, "import", None)?;
        if before.state == "ready" {
            self.publish_import_wav(&before.meeting_id, files)?;
            return Ok(before);
        }
        if before.state != "converting"
            && !(before.state == "failed" && before.error_code.as_deref() == Some("interrupted"))
        {
            return Err("この取り込みは保存確定可能な状態ではありません".into());
        }
        let base = self.audio_import_directory(&before)?;
        prepare(&before, &base)?;
        let manifest_path = base.join("manifest.json");
        let evidence = self.checked_import_file(&manifest_path, None, cancelled)?;
        if evidence.size > 16384 {
            return Err("取り込みmanifestが大きすぎます".into());
        }
        let mut bytes = Vec::new();
        File::open(&manifest_path)
            .map_err(|e| e.to_string())?
            .take(16385)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() > 16384 {
            return Err("取り込みmanifestが大きすぎます".into());
        }
        let manifest: ImportManifest = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        let (size, hash): (i64, String) = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?
            .query_row(
                "SELECT source_size,source_hash FROM audio_import_commits WHERE import_id=?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(|e| e.to_string())?;
        manifest.validate_format()?;
        if manifest.import_id != before.id
            || manifest.meeting_id != before.meeting_id
            || manifest.info != before.info
            || manifest.original_file_name != before.original_file_name
            || manifest.original.size != size as u64
            || manifest.original.sha256 != hash
        {
            return Err("取り込みmanifestと固定条件が一致しません".into());
        }
        manifest.info.validate()?;
        let original_path = base.join(format!("original.{}", manifest.info.detected_format));
        let decoded_path = base.join("recording.wav");
        let saved = manifest
            .saved_audio
            .as_ref()
            .ok_or("取り込みの保存形式がありません")?;
        // 復旧は、ここで1回ずつ読んだ結果を、登録と公開に引き継ぐ。
        let recovered;
        let files = match files {
            Some(files) => files,
            None => {
                let relative = |path: &Path| {
                    path.strip_prefix(&self.root)
                        .ok()
                        .and_then(Path::to_str)
                        .map(|path| path.replace('\\', "/"))
                        .ok_or("取り込み音声の保存先が不正です")
                };
                let original = observe(
                    self,
                    &before.meeting_id,
                    &relative(&original_path)?,
                    cancelled,
                )?;
                let proof =
                    self.checked_import_file(&original_path, Some(&manifest.original), cancelled)?;
                let original = original.record(
                    &File::open(&original_path).map_err(|e| e.to_string())?,
                    proof.size,
                    proof.sha256,
                )?;
                let audio = read_back_wav(
                    self,
                    &before.meeting_id,
                    &relative(&decoded_path)?,
                    saved,
                    cancelled,
                )?;
                recovered = ImportFiles { original, audio };
                &recovered
            }
        };
        if manifest.original.size != files.original.bytes
            || manifest.original.sha256 != files.original.hash
        {
            return Err("取り込み音声のサイズ・ハッシュが一致しません".into());
        }
        files.original.require_unchanged(self, &before.meeting_id)?;
        files.require_audio(
            self,
            &before.meeting_id,
            i64::try_from(manifest.audio.size).map_err(|e| e.to_string())?,
            &manifest.audio.sha256,
        )?;
        crate::native_fs::sync_path(&original_path)?;
        crate::native_fs::sync_path(&decoded_path)?;
        // Recheck immutable evidence immediately before opening the DB commit.
        self.checked_import_file(&manifest_path, Some(&evidence), cancelled)?;
        if cancelled() {
            return Err(mon_core::cancellation::IMPORT_SAVED_CHECK.into());
        }
        let mut db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        if read(&tx, id)? != before {
            return Err("保存検証中に取り込み状態が変更されました".into());
        }
        read_options(&tx, id)?;
        let now = now_ms()?;
        let original = insert_asset(
            &tx,
            &before.meeting_id,
            &self.root,
            &original_path,
            &manifest.original,
            mon_media::import::import_format(&manifest.info.detected_format)
                .ok_or("取り込み音声の形式が対応範囲外です")?
                .media_type,
            now,
        )?;
        let converted = insert_asset(
            &tx,
            &before.meeting_id,
            &self.root,
            &decoded_path,
            &manifest.audio,
            "audio/wav",
            now,
        )?;
        let manifest_id = insert_asset(
            &tx,
            &before.meeting_id,
            &self.root,
            &manifest_path,
            &evidence,
            "application/json",
            now,
        )?;
        tx.execute("UPDATE audio_import_commits SET manifest_asset_id=?2,manifest_hash=?3,error_message=NULL WHERE import_id=?1 AND manifest_asset_id IS NULL",params![id,manifest_id,evidence.sha256]).map_err(|e|e.to_string())?;
        tx.execute("UPDATE audio_imports SET state='ready',original_asset_id=?2,converted_asset_id=?3,error_code=NULL,updated_at=?4 WHERE id=?1",params![id,original,converted,now]).map_err(|e|e.to_string())?;
        let track = Uuid::new_v4().to_string();
        tx.execute("INSERT INTO audio_tracks(id,meeting_id,import_id,kind,format,sample_rate,channels,state,processing_config_json,created_at,updated_at) VALUES(?1,?2,?3,'imported','wav',?4,?5,'ready','{\"timeline_alignment\":\"source\"}',?6,?6)",params![track,before.meeting_id,id,saved.sample_rate,saved.channels,now]).map_err(|e|e.to_string())?;
        let chunk = Uuid::new_v4().to_string();
        tx.execute("INSERT INTO audio_chunks(id,meeting_id,track_id,file_asset_id,sequence,start_us,end_us,frame_count,sample_rate,channels,state,created_at) VALUES(?1,?2,?3,?4,0,0,?5,?6,?7,?8,'ready',?9)",params![chunk,before.meeting_id,track,converted,manifest.info.duration_us,saved.frames as i64,saved.sample_rate,saved.channels,now]).map_err(|e|e.to_string())?;
        // The source duration can end between 16kHz frames. Bind all converted
        // samples to the original endpoint explicitly instead of pretending
        // that rounded output frames have the original sample geometry.
        tx.execute("INSERT INTO track_clock_segments(id,track_id,chunk_id,source_frame_start,source_frame_end,timeline_start_us,timeline_end_us,mapping_json) VALUES(?1,?2,?3,0,?4,0,?5,'{\"schema_version\":1,\"method\":\"linear\"}')",
            params![Uuid::new_v4().to_string(),track,chunk,saved.frames as i64,manifest.info.duration_us]).map_err(|e|e.to_string())?;
        if tx.execute("UPDATE meetings SET lifecycle='imported',duration_us=?2,lock_version=lock_version+1,updated_at=?3 WHERE id=?1 AND source_type='audio_import' AND lifecycle='draft'",params![before.meeting_id,manifest.info.duration_us,now]).map_err(|e|e.to_string())?!=1 { return Err("会議の取り込み状態が変更されています".into()); }
        super::analysis_flows::ensure_flow(&tx, &before.meeting_id)?;
        let result = read(&tx, id)?;
        tx.commit().map_err(|e| e.to_string())?;
        drop(db);
        self.publish_import_wav(&before.meeting_id, Some(files))?;
        Ok(result)
    }
    /// The audio is saved from the commit on, so a request to stop no longer
    /// applies here. Only a block on writing stops the publication.
    fn publish_import_wav(&self, meeting: &str, files: Option<&ImportFiles>) -> Result<(), String> {
        mon_core::observation::stage("import_creating_wav", None, "frames");
        // The cleanup keeps the WAV that was read back; no need to read it again.
        let verified = files.map(|files| {
            move || {
                files.audio.require_unchanged(self, meeting)?;
                self.canonical_audio_plan(meeting)
            }
        });
        self.publish_wav_with_cleanup(
            meeting,
            &|| self.data_write_blocked(),
            &|completed, total| {
                mon_core::observation::report("import_creating_wav", completed, total, "frames");
            },
            true,
            verified.as_ref().map(|verified| verified as _),
            files,
        )
    }
    fn checked_import_file(
        &self,
        path: &Path,
        expected: Option<&FileEvidence>,
        cancelled: &impl Fn() -> bool,
    ) -> Result<FileEvidence, String> {
        let metadata = path.symlink_metadata().map_err(|e| e.to_string())?;
        if !metadata.is_file()
            || path.canonicalize().map_err(|e| e.to_string())? != path
            || !path.starts_with(&self.root)
        {
            return Err("取り込み音声が管理領域外または通常ファイルではありません".into());
        }
        let proof = Fingerprint::capture(path, cancelled)?;
        let result = FileEvidence {
            size: proof.size,
            sha256: proof.sha256,
        };
        if expected.is_some_and(|e| e.size != result.size || e.sha256 != result.sha256) {
            return Err("取り込み音声のサイズ・ハッシュが一致しません".into());
        }
        crate::native_fs::sync_path(path)?;
        Ok(result)
    }
    pub fn cleanup_audio_import(&self, id: &str) -> Result<(), String> {
        let snapshot = self.audio_import(id)?;
        let registered: bool = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM file_assets WHERE meeting_id=?1)",
                params![snapshot.meeting_id],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        if snapshot.state != "failed" || registered {
            return Err("確定済み・参照済みの取り込み物は整理できません".into());
        }
        let base = self.audio_import_directory(&snapshot)?;
        let mut owned_files = Vec::new();
        for entry in std::fs::read_dir(&base).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let name = entry.file_name();
            let name = name.to_str().ok_or("取り込み物の名前が不正です")?;
            let owned = matches!(
                name,
                "decoded.caf" | "decoded-voice.caf" | "recording.wav" | "manifest.json"
            ) || name == format!("original.{}", snapshot.info.detected_format)
                || (name.starts_with(".mon-import-manifest-") && name.ends_with(".part"))
                || name.starts_with(".mon-import-report-")
                || (name.starts_with(".mon-import-voice-") && name.ends_with(".part"));
            if !owned || !entry.file_type().map_err(|e| e.to_string())?.is_file() {
                return Err(
                    "取り込み領域に未確認のファイルがあります。削除せず保持しました".into(),
                );
            }
            let proof =
                crate::native_fs::symlink_metadata(entry.path()).map_err(|e| e.to_string())?;
            #[cfg(windows)]
            if proof.nlink() != 1 {
                return Err("取り込み領域の共有ファイルは削除せず保持します".into());
            }
            owned_files.push((entry.path(), proof));
        }
        // Delete only the checked list; files arriving after inspection are
        // retained, and remove_dir refuses a newly non-empty directory.
        for (path, proof) in owned_files {
            crate::native_fs::remove_owned(&path, &proof).map_err(|e| e.to_string())?;
        }
        std::fs::remove_dir(base).map_err(|e| e.to_string())?;
        Ok(())
    }
    #[cfg(test)]
    pub(crate) fn recover_audio_imports(&self) -> Result<Vec<ImportSnapshot>, String> {
        self.recover_audio_imports_cancellable(&crate::storage::test_support::never_cancelled)
    }
    pub fn recover_audio_imports_cancellable(
        &self,
        cancelled: &impl Fn() -> bool,
    ) -> Result<Vec<ImportSnapshot>, String> {
        if self.data_write_blocked() {
            return Ok(vec![]);
        }
        let ids = {
            let db = self
                .connection
                .lock()
                .map_err(|_| "DBロックを取得できません")?;
            let unreserved = super::meeting_access::unreserved_sql(&db, "i.meeting_id")?;
            let mut q = db.prepare(&format!(
                "SELECT i.id,i.meeting_id FROM audio_imports i JOIN audio_import_commits p ON p.import_id=i.id
                 WHERE ((i.state='failed' AND i.error_code='interrupted') OR (i.state='converting' AND i.error_code='finalize_pending')){unreserved} ORDER BY i.created_at"
            )).map_err(|e|e.to_string())?;
            let ids = q
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .map_err(|e| e.to_string())?;
            ids.filter_map(|row| match row {
                Ok(value) => Some(value),
                Err(error) => {
                    self.startup_diagnostic(None, "audio_import_row", &error.to_string());
                    None
                }
            })
            .collect::<Vec<_>>()
        };
        let mut recovered = Vec::new();
        for (id, meeting) in ids {
            if cancelled() {
                return Err(mon_core::cancellation::IMPORT_RECOVERY_CHECK.into());
            }
            let result = (|| {
                let _owner = self.begin_meeting_work(&meeting, "import", None)?;
                {
                    let db = self
                        .connection
                        .lock()
                        .map_err(|_| "DBロックを取得できません")?;
                    if super::deletion::fence::audio_pending(&db, &meeting)?
                        || super::deletion::audio::source_deleted(&db, &meeting)?
                        || super::salvage_schema::meeting(&db, &meeting)?
                            .is_some_and(|record| record.audio_unavailable.is_some())
                    {
                        return Ok(None);
                    }
                }
                let snapshot = self.audio_import(&id)?;
                let base = self.audio_import_directory(&snapshot)?;
                if base
                    .join("manifest.json")
                    .try_exists()
                    .map_err(|error| error.to_string())?
                {
                    let result = crate::audio_finalization::complete(
                        &|| cancelled() || self.data_write_blocked(),
                        || self.recover_audio_import_cancellable(&id, cancelled),
                    );
                    match result {
                        Ok(saved) => Ok(Some(saved)),
                        Err(error) => {
                            if !cancelled() && self.audio_import(&id)?.state != "ready" {
                                self.fail_audio_import(&id, "interrupted", &error)?;
                            }
                            Err(error)
                        }
                    }
                } else {
                    let error = "前回の取り込みは音声確定前に中断しました。元ファイルから再度取り込んでください";
                    self.fail_audio_import(&id, "interrupted", error)?;
                    self.cleanup_audio_import(&id)?;
                    Err(error.into())
                }
            })();
            match result {
                Ok(Some(import)) => recovered.push(import),
                Ok(None) => {}
                Err(error) if cancelled() => return Err(error),
                Err(error) => {
                    self.startup_diagnostic(Some(&meeting), "audio_recovery", &error);
                    mon_core::observation::report_error("audio_recovery", &error);
                }
            }
        }
        Ok(recovered)
    }
}
fn insert_asset(
    db: &Connection,
    meeting: &str,
    root: &Path,
    path: &Path,
    e: &FileEvidence,
    media: &str,
    now: i64,
) -> Result<String, String> {
    let relative = path
        .strip_prefix(root)
        .map_err(|e| e.to_string())?
        .to_str()
        .ok_or("取り込みパスが不正です")?
        .replace(std::path::MAIN_SEPARATOR, "/");
    let id = Uuid::new_v4().to_string();
    let size = i64::try_from(e.size).map_err(|_| "取り込み音声サイズが範囲外です")?;
    db.execute("INSERT INTO file_assets(id,meeting_id,storage_scope,relative_path,media_type,size_bytes,hash_algorithm,content_hash,state,created_at,updated_at) VALUES(?1,?2,'meeting',?3,?4,?5,'sha256',?6,'ready',?7,?7)",params![id,meeting,relative,media,size,e.sha256,now]).map_err(|e|e.to_string())?;
    Ok(id)
}

pub fn import_configured(
    storage: &Storage,
    file: File,
    file_name: &str,
    proof: &Fingerprint,
    source: &StableFile,
    info: &AudioInfo,
    title: &str,
    operation: &str,
    options: &ImportOptions,
    cancelled: &impl Fn() -> bool,
    progress: &impl Fn(&str, u64),
    decode: impl FnOnce(&Path, Option<&Path>, &Path) -> Result<AudioInfo, String>,
) -> Result<ImportSnapshot, ImportError> {
    import_steps(
        storage, file, file_name, proof, source, info, title, operation, options, cancelled,
        progress, decode,
    )
    .map_err(|error| ImportError::of_unsaved(error, cancelled()))
}

fn import_steps(
    storage: &Storage,
    mut file: File,
    file_name: &str,
    proof: &Fingerprint,
    source: &StableFile,
    info: &AudioInfo,
    title: &str,
    operation: &str,
    options: &ImportOptions,
    cancelled: &impl Fn() -> bool,
    progress: &impl Fn(&str, u64),
    decode: impl FnOnce(&Path, Option<&Path>, &Path) -> Result<AudioInfo, String>,
) -> Result<ImportSnapshot, String> {
    info.validate()?;
    check_cancelled(cancelled)?;
    if available_bytes(storage.import_scratch()?)? < info.required_bytes(proof.size)? {
        return Err(
            "保存先の空き容量が不足しています。原本と変換用音声の容量を確保してください".into(),
        );
    }
    let (snapshot, created) =
        storage.begin_audio_import_configured(title, operation, file_name, proof, info, options)?;
    if snapshot.state == "ready" {
        return Ok(snapshot);
    }
    if !created || snapshot.state != "copying" {
        return Err("この取り込みは既に進行中または終了しています".into());
    }
    let _meeting_owner = storage.begin_meeting_work(&snapshot.meeting_id, "import", None)?;
    let base = match storage.audio_import_directory(&snapshot) {
        Ok(base) => base,
        Err(error) => {
            storage.fail_audio_import(&snapshot.id, "failed", &error)?;
            return Err(error);
        }
    };
    let original = base.join(format!("original.{}", info.detected_format));
    let result = (|| -> Result<ImportSnapshot, String> {
        // Only the file hashed at the selection is copied: the same size,
        // modification time and file ID before and after, on the handle and the path.
        let require_source = |file: &File, error: &str| {
            source
                .verify()
                .and_then(|()| source.verify_open(file))
                .map_err(|_| error.to_owned())
        };
        require_source(&file, "選んだ後に元音声が変更または移動されました")?;
        file.rewind().map_err(|e| e.to_string())?;
        let mut output = File::options()
            .write(true)
            .create_new(true)
            .open(&original)
            .map_err(|e| e.to_string())?;
        let mut buffer = [0; 65536];
        let mut size = 0;
        loop {
            check_cancelled(cancelled)?;
            let count = file.read(&mut buffer).map_err(|e| e.to_string())?;
            if count == 0 {
                break;
            }
            size += count as u64;
            if size > proof.size {
                return Err("コピー中に元音声が変更されました".into());
            }
            output
                .write_all(&buffer[..count])
                .map_err(|e| e.to_string())?;
            progress("copying", size);
        }
        output.sync_all().map_err(|e| e.to_string())?;
        drop(output);
        require_source(&file, "コピー中に元音声が変更されました")?;
        if size != proof.size {
            return Err("コピー中に元音声が変更されました".into());
        }
        storage.audio_import_converting(&snapshot.id)?;
        check_cancelled(cancelled)?;
        if available_bytes(&base)? < info.required_bytes(0)? {
            return Err("変換用音声を保存する容量が不足しています".into());
        }
        let relative = |name: &str| {
            format!(
                "meetings/{}/imports/{}/{name}",
                snapshot.meeting_id, snapshot.id
            )
        };
        let copy = observe(
            storage,
            &snapshot.meeting_id,
            &relative(&format!("original.{}", info.detected_format)),
            &|| false,
        )?;
        let wav = base.join("recording.wav");
        progress("decoding", 0);
        let decoded = decode(&original, Some(&wav), &base)?;
        if decoded != *info {
            return Err("管理コピーの復号結果が確認した音声と一致しません".into());
        }
        // The copy holds what was hashed at the selection.
        let copy = copy.record(
            &File::open(&original).map_err(|e| e.to_string())?,
            proof.size,
            proof.sha256.clone(),
        )?;
        let saved_audio = SavedAudio::for_source(&decoded)?;
        let audio = read_back_wav(
            storage,
            &snapshot.meeting_id,
            &relative("recording.wav"),
            &saved_audio,
            cancelled,
        )?;
        let files = ImportFiles {
            original: copy,
            audio,
        };
        progress("converting", decoded.frames);
        check_cancelled(cancelled)?;
        let manifest = ImportManifest {
            schema_version: 4,
            audio_format: Some("wav".into()),
            saved_audio: Some(saved_audio),
            meeting_id: snapshot.meeting_id.clone(),
            import_id: snapshot.id.clone(),
            original_file_name: file_name.to_owned(),
            info: decoded.clone(),
            original: FileEvidence {
                size: proof.size,
                sha256: proof.sha256.clone(),
            },
            audio: FileEvidence {
                size: files.audio.bytes,
                sha256: files.audio.hash.clone(),
            },
        };
        let mut pending = tempfile::Builder::new()
            .prefix(".mon-import-manifest-")
            .suffix(".part")
            .tempfile_in(&base)
            .map_err(|e| e.to_string())?;
        pending
            .write_all(&serde_json::to_vec(&manifest).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        pending.as_file().sync_all().map_err(|e| e.to_string())?;
        pending
            .persist_noclobber(base.join("manifest.json"))
            .map_err(|e| e.to_string())?;
        crate::native_fs::sync_directory(&base)?;
        progress("saving", decoded.frames);
        crate::audio_finalization::complete(&|| cancelled() || storage.data_write_blocked(), || {
            storage.finalize_audio_import_with(
                &snapshot.id,
                cancelled,
                &|_, _| Ok(()),
                Some(&files),
            )
        })
    })();
    match result {
        Ok(saved) => Ok(saved),
        Err(error) => {
            if storage.audio_import(&snapshot.id)?.state == "ready" {
                return Err(unfinished(&error));
            }
            let cancellation =
                ImportError::of_unsaved(error.clone(), cancelled()) == ImportError::Cancelled;
            if base.join("manifest.json").exists() && !cancellation {
                storage.audio_import_pending_finalization(&snapshot.id, &error)?;
                Err(unfinished(&error))
            } else {
                storage.fail_audio_import(
                    &snapshot.id,
                    if cancellation { "cancelled" } else { "failed" },
                    &error,
                )?;
                storage.cleanup_audio_import(&snapshot.id).map_err(|cause| {
                    format!("取り込みの一時ファイルを整理できませんでした。元ファイルは保持しています。{cause}")
                })?;
                Err(error)
            }
        }
    }
}

#[cfg(all(test, unix))]
#[path = "import_unix.rs"]
pub(crate) mod import_unix;

#[cfg(any(test, feature = "test-support"))]
#[path = "import_tests.rs"]
pub(crate) mod tests;
