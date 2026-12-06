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

#[cfg(test)]
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Item {
    pub session_id: String,
    pub meeting_id: String,
    pub title: String,
    pub state: String,
}

#[cfg(test)]
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Listing {
    pub items: Vec<Item>,
    pub next: Option<String>,
}

#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResultItem {
    pub title: String,
    pub summary: Summary,
}
#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResultListing {
    pub items: Vec<ResultItem>,
    pub next: Option<String>,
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
    pub(super) fn input_hash(&self) -> Result<String, String> {
        input_hash(&self.summary.review_hash, self.origin, &self.prefixes)
    }
    fn calculate_review_hash(
        &self,
        device: u64,
        generations: Vec<String>,
    ) -> Result<String, String> {
        let proof = serde_json::to_vec(&serde_json::json!({"version":1,
            "session":self.session,"config":self.config_text,"meetingVersion":self.meeting_version,
            "meetingState":self.meeting_state,"directory":[device,self.directory.ino(),self.directory.uid()],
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

    #[cfg(target_os = "macos")]
    pub(super) fn review_hash_at_saved_device(&self, saved: u64) -> Result<String, String> {
        let generations = self
            .prefixes
            .iter()
            .map(|prefix| prefix.review_hash_at_saved_device(self.directory.dev(), saved))
            .collect::<Result<Vec<_>, _>>()?;
        self.calculate_review_hash(saved, generations)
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
    /// DB-owned unresolved native sessions only; never scan the filesystem or
    /// turn restored provenance into authority. Pagination never hides a tail.
    #[cfg(test)]
    pub(crate) fn partial_recording_listing(&self, after: Option<&str>) -> Result<Listing, String> {
        self.managed_anchor.verify()?;
        if after.is_some_and(|id| !crate::input_levels::valid_owner(id)) {
            return Err("部分救出一覧の続き位置が不正です".into());
        }
        let db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        let mut query = db.prepare("SELECT r.id,r.meeting_id,m.title,r.state FROM recording_sessions r JOIN meetings m ON m.id=r.meeting_id WHERE r.state IN ('interrupted','failed') AND r.audio_manifest_hash IS NULL AND m.source_type='recording' AND m.lifecycle IN ('recording','draft') AND (?1 IS NULL OR r.id>?1) ORDER BY r.id LIMIT 201").map_err(|e|e.to_string())?;
        let mut items = query
            .query_map([after], |row| {
                Ok(Item {
                    session_id: row.get(0)?,
                    meeting_id: row.get(1)?,
                    title: row.get(2)?,
                    state: row.get(3)?,
                })
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        let more = items.len() > 200;
        items.truncate(200);
        let next = more.then(|| items.last().unwrap().session_id.clone());
        Ok(Listing { items, next })
    }

    /// Durable result, not new recovery authority. This remains readable after
    /// restart/restore or intentional audio deletion and says only what commit
    /// recorded, not whether the current bodies are still playable.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn partial_recovery_result(
        &self,
        session_id: &str,
        review_hash: &str,
    ) -> Result<Option<Summary>, String> {
        self.managed_anchor.verify()?;
        if !crate::input_levels::valid_owner(session_id) || !valid_result_hash(review_hash) {
            return Err("部分救出の結果照合条件が不正です".into());
        }
        let db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        read_result(&db, session_id, Some(review_hash))
    }

    /// Startup notification/history only, including restored logical records
    /// and intentionally deleted audio. Never mints a native review or reads
    /// original PCM. A listed commit must validate, rather than silently vanish.
    #[cfg(any(test, feature = "test-support"))]
    pub fn partial_recovery_listing(&self, after: Option<&str>) -> Result<ResultListing, String> {
        self.managed_anchor.verify()?;
        if after.is_some_and(|id| !crate::input_levels::valid_owner(id)) {
            return Err("保存済み部分救出の続き位置が不正です".into());
        }
        let db = self
            .connection
            .lock()
            .map_err(|_| "DBロックを取得できません")?;
        let mut query = db.prepare("SELECT r.id,m.title FROM recording_sessions r JOIN meetings m ON m.id=r.meeting_id WHERE EXISTS(SELECT 1 FROM audio_tracks t WHERE t.session_id=r.id AND t.kind IN ('mic','system','processed') AND json_type(t.processing_config_json,'$.partial_recovery') IS NOT NULL) AND (?1 IS NULL OR r.id>?1) ORDER BY r.id LIMIT 201").map_err(|e|e.to_string())?;
        let rows = query
            .query_map([after], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        let more = rows.len() > 200;
        let mut items = Vec::new();
        for (id, title) in rows.into_iter().take(200) {
            if !crate::input_levels::valid_owner(&id) {
                return Err("保存済み部分救出の録音IDが不正です".into());
            }
            let summary = read_result(&db, &id, None)?
                .ok_or("保存済み部分救出の登録・範囲を確認できません")?;
            items.push(ResultItem { title, summary });
        }
        let next = more.then(|| items.last().unwrap().summary.session_id.clone());
        Ok(ResultListing { items, next })
    }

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
        review.summary.review_hash =
            review.calculate_review_hash(review.directory.dev(), generations)?;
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

#[cfg(any(test, feature = "test-support"))]
fn valid_result_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
#[cfg(any(test, feature = "test-support"))]
fn read_result(
    db: &Connection,
    session_id: &str,
    expected_hash: Option<&str>,
) -> Result<Option<Summary>, String> {
    let Some(session) = load_session(db, session_id)? else {
        return Ok(None);
    };
    if !crate::input_levels::valid_owner(&session.meeting_id) {
        return Err("保存済み部分救出の会議IDが不正です".into());
    }
    let canonical_config: Option<(Option<String>,u32,u32,String,String)> = db.query_row(
        "SELECT CASE WHEN length(CAST(t.processing_config_json AS BLOB))<=4194304 THEN t.processing_config_json ELSE NULL END,t.sample_rate,t.channels,t.format,a.source_json FROM audio_tracks t JOIN meeting_audio_commits a ON a.track_id=t.id AND a.meeting_id=t.meeting_id WHERE t.session_id=?1 AND t.kind='processed'",
        [session_id], |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)),
    ).optional().map_err(|e|e.to_string())?;
    if let Some((text, rate, channels, format, source_json)) = canonical_config {
        let text = text.ok_or("保存済み部分救出の記録上限を超えています")?;
        let config: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        let recovery = &config["partial_recovery"];
        if recovery.is_null() && session.state != "interrupted" {
            return Ok(None);
        }
        if session.state != "interrupted"
            || session.ended_at_utc_ms.is_some()
            || rate != 16000
            || channels != 1
            || format != "wav"
            || recovery["acquisitionEndKnown"] != false
            || !recovery["tailLossUs"].is_null()
        {
            return Err("部分救出の正式WAVの形式・取得終了記録が不正です".into());
        }
        let source: serde_json::Value =
            serde_json::from_str(&source_json).map_err(|error| error.to_string())?;
        if source["partialRecovery"] != *recovery {
            return Err("部分救出の正式WAVと確認記録が一致しません".into());
        }
        let hash = recovery["reviewHash"]
            .as_str()
            .filter(|v| valid_result_hash(v))
            .ok_or("部分救出の結果ハッシュが不正です")?;
        if expected_hash.is_some_and(|expected| expected != hash) {
            return Ok(None);
        }
        if super::super::meeting_audio::read_historical(db, &session.meeting_id)?.is_none() {
            return Err("部分救出の正式WAV記録がありません".into());
        }
        let summary = Summary {
            session_id: session.id,
            meeting_id: session.meeting_id,
            review_hash: hash.into(),
            duration_us: session.duration_us,
            lanes: serde_json::from_value(recovery["lanes"].clone()).map_err(|e| e.to_string())?,
            acquisition_end_known: false,
            tail_loss_us: None,
        };
        summary.validate()?;
        return Ok(Some(summary));
    }
    let mut query = db.prepare("SELECT kind,sample_rate,channels,CASE WHEN length(CAST(processing_config_json AS BLOB))<=4194304 THEN processing_config_json ELSE NULL END FROM audio_tracks WHERE session_id=?1 AND kind IN ('mic','system') ORDER BY kind LIMIT 3").map_err(|e|e.to_string())?;
    let tracks = query
        .query_map([session_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, u32>(1)?,
                r.get::<_, u32>(2)?,
                r.get::<_, Option<String>>(3)?,
            ))
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    if tracks.is_empty() {
        return Ok(None);
    }
    if tracks.len() > 2 || tracks.windows(2).any(|pair| pair[0].0 == pair[1].0) {
        return Err("保存済み部分救出の入力数が不正です".into());
    }
    let configs = tracks
        .iter()
        .map(|t| {
            let text =
                t.3.as_deref()
                    .ok_or("保存済み部分救出の記録上限を超えています")?;
            serde_json::from_str::<serde_json::Value>(text).map_err(|e| e.to_string())
        })
        .collect::<Result<Vec<_>, String>>()?;
    let recovery = &configs[0]["partial_recovery"];
    let Some(hash) = recovery["reviewHash"]
        .as_str()
        .filter(|v| valid_result_hash(v))
    else {
        return Ok(None);
    };
    if expected_hash.is_some_and(|expected| expected != hash) {
        return Ok(None);
    }
    if !super::super::transcription::partial_recording_committed(db, &session.meeting_id)? {
        return Ok(None);
    }
    if configs
        .iter()
        .any(|value| &value["partial_recovery"] != recovery)
    {
        return Err("保存済み部分救出の入力ごとの記録が一致しません".into());
    }
    let lanes: Vec<LaneReview> =
        serde_json::from_value(recovery["lanes"].clone()).map_err(|e| e.to_string())?;
    let summary = Summary {
        session_id: session.id,
        meeting_id: session.meeting_id,
        review_hash: hash.into(),
        duration_us: session.duration_us,
        lanes,
        acquisition_end_known: false,
        tail_loss_us: None,
    };
    summary.validate()?;
    if summary
        .lanes
        .iter()
        .filter(|lane| lane.state == "available")
        .count()
        != tracks.len()
        || tracks.iter().any(|(kind, rate, channels, _)| {
            !summary.lanes.iter().any(|lane| {
                lane.state == "available"
                    && lane.lane
                        == if kind == "mic" {
                            "microphone"
                        } else {
                            "system"
                        }
                    && lane.sample_rate == Some(*rate)
                    && lane.channels == Some(*channels)
            })
        })
    {
        return Err("保存済み部分救出の入力・形式が登録と一致しません".into());
    }
    Ok(Some(summary))
}

#[cfg(any(test, feature = "test-support"))]
impl Summary {
    pub(crate) fn validate(&self) -> Result<(), String> {
        if self.lanes.len() != 2
            || self.lanes[0].lane != "microphone"
            || self.lanes[1].lane != "system"
            || self.acquisition_end_known
            || self.tail_loss_us.is_some()
            || self.duration_us < 0
        {
            return Err("部分救出の範囲・取得終了記録が不正です".into());
        }
        let mut earliest = None;
        let mut extent = 0;
        for lane in &self.lanes {
            if lane.state == "available" {
                let start = lane.start_us.ok_or("部分救出の始端がありません")?;
                let end = lane.end_us.ok_or("部分救出の終端がありません")?;
                if start < 0
                    || end <= start
                    || lane.sealed_segments == 0
                    || lane.sealed_segments > 32768
                    || lane.frames == 0
                    || lane.frames > 9_007_199_254_740_991
                    || !lane
                        .sample_rate
                        .is_some_and(|v| (8000..=384000).contains(&v))
                    || !lane.channels.is_some_and(|v| (1..=8).contains(&v))
                {
                    return Err("部分救出の測定範囲が不正です".into());
                }
                earliest = Some(earliest.map_or(start, |old: i64| old.min(start)));
                extent = extent.max(end);
            } else if !matches!(lane.state.as_str(), "empty" | "missing" | "unreadable")
                || lane.sealed_segments != 0
                || lane.frames != 0
                || lane.start_us.is_some()
                || lane.end_us.is_some()
                || lane.sample_rate.is_some()
                || lane.channels.is_some()
            {
                return Err("検証できない入力に測定範囲があります".into());
            }
        }
        if earliest.is_some_and(|start| start != 0)
            || extent != self.duration_us
            || self.duration_us > 9_007_199_254_740_991
        {
            return Err("部分救出の時間軸が不正です".into());
        }
        Ok(())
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
