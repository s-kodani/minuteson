//! Verified recovery of durably advertised PCM only. This capability cannot
//! be deserialized from IPC. Closure, UTC alignment and lost-tail duration are
//! not inferred from a prefix, a failed process or the time of recovery.
use super::*;
use crate::recording_segments::{Lane, Prefix};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct LaneReview {
    pub lane: String,
    pub state: String,
    pub sealed_segments: usize,
    pub frames: u64,
    pub start_us: Option<i64>,
    pub end_us: Option<i64>,
    pub sample_rate: Option<u32>,
    pub channels: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub session_id: String,
    pub meeting_id: String,
    pub review_hash: String,
    pub duration_us: i64,
    pub lanes: Vec<LaneReview>,
    pub acquisition_end_known: bool,
    pub tail_loss_us: Option<i64>,
}

/// Only Storage inspection can mint this exact-generation capability. The UI
/// controller or automatic save policy retains it through publication; a client
/// summary is not authority to recover a guessed path or an updated prefix.
pub struct Review {
    pub summary: Summary,
    session: RecordingSession,
    config: RecordingConfig,
    config_text: String,
    meeting_version: i64,
    meeting_state: String,
    base: PathBuf,
    origin: i64,
    prefixes: Vec<Prefix>,
    directory: crate::native_fs::Metadata,
}

impl Review {
    /// Compatibility fixtures outside recordings need the historical files,
    /// not a producer handle or a current recovery operation.
    // 別の cfg・feature の単位（試験用・OS 別）でだけ使う。
    #[allow(dead_code)]
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn prepare_legacy_flac_for_test(&self, storage: &Storage) -> Result<(), String> {
        drop(self.legacy_publication_for_test(storage)?);
        Ok(())
    }

    /// Reproduce an already-owned old producer workspace in compatibility
    /// tests. Current recovery deliberately never invokes this converter.
    #[cfg(any(test, feature = "test-support"))]
    pub(in crate::storage::recordings) fn legacy_publication_for_test(
        &self,
        storage: &Storage,
    ) -> Result<super::flac::Publication, String> {
        let content = self.content_hash()?;
        let document = self.document();
        let mut publication = super::flac::Publication::prepare_recovery(
            storage,
            &self.base,
            &self.summary.review_hash,
            &content,
            &document,
            self.origin,
            &self.prefixes,
            &|| false,
        )?;
        publication.recovery_document(storage, &document)?;
        Ok(publication)
    }

    /// Stable input evidence for a qualified native move, not IPC authority.
    /// Fresh Summary comparison and explicit consent remain mandatory.
    #[cfg(any(test, feature = "test-support", target_os = "macos"))]
    pub fn content_hash(&self) -> Result<String, String> {
        let generations = self
            .prefixes
            .iter()
            .map(Prefix::content_hash)
            .collect::<Result<Vec<_>, _>>()?;
        let proof = serde_json::to_vec(&serde_json::json!({"version":1,
            "session":self.session,"config":self.config_text,
            "meetingVersion":self.meeting_version,"meetingState":self.meeting_state,
            "origin":self.origin,"lanes":self.summary.lanes,"generations":generations}))
        .map_err(|e| e.to_string())?;
        Ok(mon_core::hash::sha256_hex(&proof))
    }
    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn input_hash(&self) -> Result<String, String> {
        input_hash(&self.summary.review_hash, self.origin, &self.prefixes)
    }
    fn calculate_review_hash(&self, generations: Vec<String>) -> Result<String, String> {
        let proof = serde_json::to_vec(&serde_json::json!({"version":1,
            "session":self.session,"config":self.config_text,"meetingVersion":self.meeting_version,
            "meetingState":self.meeting_state,"directory":[self.directory.dev(),self.directory.ino(),self.directory.uid()],
            "origin":self.origin,"lanes":self.summary.lanes,"generations":generations}))
        .map_err(|e| e.to_string())?;
        Ok(mon_core::hash::sha256_hex(&proof))
    }

    #[cfg(target_os = "macos")]
    pub(super) fn directory_identity(
        &self,
    ) -> Result<crate::storage::publication_files::Identity, String> {
        crate::storage::publication_files::Identity::read(&self.directory)
    }

    /// 確認した範囲より後ろに、読めずに除いた末尾があるか。
    #[cfg(target_os = "macos")]
    pub(super) fn has_cut_tail(&self) -> bool {
        self.prefixes.iter().any(Prefix::is_truncated)
    }

    #[cfg(target_os = "macos")]
    pub(super) fn input_hash_for_review(&self, review_hash: &str) -> Result<String, String> {
        input_hash(review_hash, self.origin, &self.prefixes)
    }

    pub(super) fn meeting_state(&self) -> (&str, i64) {
        (&self.meeting_state, self.meeting_version)
    }

    pub(super) fn document(&self) -> serde_json::Value {
        serde_json::json!({"schemaVersion":crate::current_formats::LEGACY_CAPTURE,"inputDiagnosticsState":"unavailable","state":"interrupted",
            "captureMode":self.config.mode,"backend":self.config.backend,
            "targetPIDs":self.config.target_pids,"recordingOwnerId":self.session.id,
            "errors":[],"partialRecovery":{
                "schemaVersion":1,"kind":"sealed_prefix",
                "truncated":self.prefixes.iter().any(Prefix::is_truncated)
                    || self.summary.lanes.iter().any(|lane| matches!(lane.state.as_str(), "missing" | "unreadable")),
                "reviewHash":self.summary.review_hash,"acquisitionEndKnown":false,
                "tailLossUs":null,"timelineUtcOriginKnown":false,
                "originalState":self.session.state,
                "originalObservedEndUtcMs":self.session.ended_at_utc_ms,
                "originalDurationUs":self.session.duration_us,
                "timelineOriginNanoseconds":self.origin,"lanes":self.summary.lanes}})
    }
}
pub(super) fn input_hash(review: &str, origin: i64, prefixes: &[Prefix]) -> Result<String, String> {
    let proof = serde_json::to_vec(&serde_json::json!({
        "version":1,"mode":"sealed_prefix","review":review,"origin":origin,
        "lanes":prefixes.iter().map(|p|p.lane().name()).collect::<Vec<_>>()
    }))
    .map_err(|e| e.to_string())?;
    Ok(mon_core::hash::sha256_hex(&proof))
}

impl Storage {
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn review_partial_recording(&self, session_id: &str) -> Result<Review, String> {
        self.review_partial_recording_checked(
            session_id,
            &crate::storage::test_support::never_cancelled,
        )
    }

    pub(crate) fn review_partial_recording_checked(
        &self,
        session_id: &str,
        cancelled: &impl Fn() -> bool,
    ) -> Result<Review, String> {
        self.require_data_writable()?;
        let review = self.inspect_partial_recording(session_id, cancelled, true)?;
        self.require_data_writable()?;
        Ok(review)
    }

    /// Read-only recapture across source retirement, only behind the held
    /// native snapshot. Public review/recovery still requires writable data.
    #[cfg(any(target_os = "macos", windows))]
    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn inspect_partial_for_relocation(
        &self,
        snapshot: &super::super::backup::relocation::NativeSnapshot<'_>,
        session_id: &str,
        cancelled: &impl Fn() -> bool,
    ) -> Result<Review, String> {
        if self.root != snapshot.source_root() {
            return Err("部分救出の検査先と保持中の移動元が一致しません".into());
        }
        snapshot.verify_source(cancelled)?;
        let review = self.inspect_partial_recording(session_id, cancelled, false)?;
        snapshot.verify_source(cancelled)?;
        Ok(review)
    }

    fn inspect_partial_recording(
        &self,
        session_id: &str,
        cancelled: &impl Fn() -> bool,
        recover_prefix: bool,
    ) -> Result<Review, String> {
        check_cancel(cancelled)?;
        self.managed_anchor.verify()?;
        if !crate::input_levels::valid_owner(session_id) {
            return Err("部分救出の録音IDが不正です".into());
        }
        let (session, config_text, meeting_version, meeting_state) = {
            let db = self
                .connection
                .lock()
                .map_err(|_| "DBロックを取得できません")?;
            partial_admission(&db, session_id)?
        };
        let config: RecordingConfig =
            serde_json::from_str(&config_text).map_err(|e| e.to_string())?;
        config.validate()?;
        let base = PathBuf::from("meetings")
            .join(&session.meeting_id)
            .join("audio")
            .join(session_id);
        let directory = crate::input_levels::open_capture_directory(&self.root.join(&base))?;
        let identity = crate::native_fs::metadata(&directory).map_err(|e| e.to_string())?;
        let mut prefixes = Vec::new();
        let mut lanes = Vec::new();
        for lane in [Lane::Microphone, Lane::System] {
            let pinned = directory.try_clone().map_err(|e| e.to_string())?;
            let result = if recover_prefix {
                Prefix::read_recovery_optional(pinned, session_id, lane, cancelled)
            } else {
                Prefix::read_optional(pinned, session_id, lane, cancelled)
            };
            let state = match result {
                Ok(Some(prefix)) if prefix.frames() > 0 => {
                    prefixes.push(prefix);
                    "available"
                }
                Ok(Some(_)) => "empty",
                Ok(None) => "missing",
                // The other lane's valid sealed prefix is still recoverable.
                // Do not guess CAF names or consume unadvertised trailing files.
                Err(_) => {
                    check_cancel(cancelled)?;
                    "unreadable"
                }
            };
            lanes.push(LaneReview {
                lane: lane.name().into(),
                state: state.into(),
                sealed_segments: 0,
                frames: 0,
                start_us: None,
                end_us: None,
                sample_rate: None,
                channels: None,
            });
        }
        let origin = prefixes
            .iter()
            .map(Prefix::first_capture_nanoseconds)
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .min()
            .unwrap_or(0);
        let mut duration_us = 0;
        for prefix in &prefixes {
            check_cancel(cancelled)?;
            let groups = prefix.flac_groups(origin)?;
            let first = prefix
                .entries()
                .next()
                .ok_or("部分救出の確定範囲がありません")?;
            let summary = lanes
                .iter_mut()
                .find(|lane| lane.lane == prefix.lane().name())
                .unwrap();
            summary.sealed_segments = prefix.entries().len();
            summary.frames = prefix.frames();
            summary.start_us = Some(groups[0].clock_segments[0].timeline_start_us);
            summary.end_us = Some(
                groups
                    .last()
                    .unwrap()
                    .clock_segments
                    .last()
                    .unwrap()
                    .timeline_end_us,
            );
            summary.sample_rate = Some(first.sample_rate);
            summary.channels = Some(first.channels);
            duration_us = duration_us.max(summary.end_us.unwrap());
        }
        let generations = prefixes
            .iter()
            .map(Prefix::review_hash)
            .collect::<Result<Vec<_>, _>>()?;
        self.managed_anchor.verify()?;
        for prefix in &prefixes {
            prefix.verify_at(&self.root.join(&base), cancelled)?;
        }
        check_cancel(cancelled)?;
        let mut review = Review {
            summary: Summary {
                session_id: session.id.clone(),
                meeting_id: session.meeting_id.clone(),
                review_hash: String::new(),
                duration_us,
                lanes,
                acquisition_end_known: false,
                tail_loss_us: None,
            },
            session,
            config,
            config_text,
            meeting_version,
            meeting_state,
            base,
            origin,
            prefixes,
            directory: identity,
        };
        review.summary.review_hash = review.calculate_review_hash(generations)?;
        Ok(review)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn recover_partial_recording(
        &self,
        reviewed: &Review,
        confirmed: bool,
    ) -> Result<RecordingSession, String> {
        self.recover_partial_recording_checked(
            reviewed,
            confirmed,
            &crate::storage::test_support::never_cancelled,
        )
    }

    pub(crate) fn recover_partial_recording_checked(
        &self,
        reviewed: &Review,
        confirmed: bool,
        cancelled: &impl Fn() -> bool,
    ) -> Result<RecordingSession, String> {
        let _meeting_owner =
            self.begin_meeting_work(&reviewed.session.meeting_id, "recording", None)?;
        check_cancel(cancelled)?;
        if !confirmed {
            return Err("確定済み部分だけを救出する明示的な同意が必要です".into());
        }
        let current = self.review_partial_recording_checked(&reviewed.session.id, cancelled)?;
        if current.summary != reviewed.summary {
            return Err("部分救出の対象が確認後に変更されました。再確認してください".into());
        }
        drop(current);
        if reviewed.prefixes.is_empty() || reviewed.summary.duration_us <= 0 {
            return Err("部分救出できる確定済み音声がありません".into());
        }
        super::legacy::save_rescued_wav(
            self,
            &reviewed.session,
            &reviewed.base,
            reviewed.document(),
            &reviewed.prefixes,
            reviewed.origin,
            reviewed.summary.duration_us,
            None,
            None,
            Some(reviewed),
            None,
            cancelled,
        )
    }
}

pub(super) fn check_cancel(cancelled: &impl Fn() -> bool) -> Result<(), String> {
    if cancelled() {
        Err("部分救出を安全な区切りで停止しました。原音声と途中出力は保持します".into())
    } else {
        Ok(())
    }
}

fn partial_admission(
    db: &Connection,
    id: &str,
) -> Result<(RecordingSession, String, i64, String), String> {
    let session = load_session(db, id)?.ok_or("部分救出する録音がありません")?;
    let restored: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM restore_provenance WHERE meeting_id=?1 AND domain='meetings' AND entity_key=?1)",
            [&session.meeting_id],
            |row| row.get(0),
        )
        .map_err(|error| error.to_string())?;
    if restored {
        return Err("復元した会議の記録を元録音の救出証拠として使用できません".into());
    }
    if !matches!(session.state.as_str(), "interrupted" | "failed") {
        return Err("未終了または失敗した録音だけを部分救出できます".into());
    }
    let (config, mode, manifest): (String, String, Option<String>) = db.query_row(
        "SELECT capture_config_json,capture_mode,audio_manifest_hash FROM recording_sessions WHERE id=?1",
        [id],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?))).map_err(|e|e.to_string())?;
    let parsed: RecordingConfig = serde_json::from_str(&config).map_err(|e| e.to_string())?;
    parsed.validate()?;
    if mode != parsed.mode || manifest.is_some() {
        return Err("部分救出の開始条件・元録音の所属または未確定状態が一致しません".into());
    }
    let occupied: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM recording_sessions WHERE state IN ('preparing','recording','stopping')) OR EXISTS(SELECT 1 FROM audio_tracks WHERE meeting_id=?1) OR EXISTS(SELECT 1 FROM processing_jobs WHERE meeting_id=?1 AND state IN ('queued','running','pausing','paused','interrupted'))",
        [&session.meeting_id],|row|row.get(0)).map_err(|e|e.to_string())?;
    if occupied {
        return Err("録音中・解析中または登録済みの音声は部分救出できません".into());
    }
    let (version, lifecycle, source): (i64, String, Option<String>) = db
        .query_row(
            "SELECT lock_version,lifecycle,source_type FROM meetings WHERE id=?1",
            [&session.meeting_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .map_err(|e| e.to_string())?;
    if source.as_deref() != Some("recording")
        || !matches!(lifecycle.as_str(), "recording" | "draft")
    {
        return Err("部分救出の会議状態が不正です".into());
    }
    Ok((session, config, version, lifecycle))
}

#[cfg(any(test, feature = "test-support"))]
mod test_support;
