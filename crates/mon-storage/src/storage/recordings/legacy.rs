//! 旧 CAF・FLAC 録音の救出と正式 WAV への移行。
use self::manifest::CaptureManifest;
use super::manifest::{insert_capture_asset, CapturedFile};
use super::*;

mod clock;
#[cfg(any(unix, windows))]
mod legacy_wav;
mod manifest;
#[cfg(any(unix, windows))]
pub(super) use legacy_wav::save as save_rescued_wav;

fn require_unreceived_caf_absent(
    path: &Path,
    microphone_missing: bool,
    system_missing: bool,
) -> Result<(), String> {
    if !microphone_missing && !system_missing {
        return Ok(());
    }
    let directory = crate::input_levels::open_capture_directory(path)?;
    for (missing, name, error) in [
        (
            microphone_missing,
            "microphone.caf",
            "未取得のマイク音声に音声ファイルがあります",
        ),
        (
            system_missing,
            "system.caf",
            "未取得のPC音声に音声ファイルがあります",
        ),
    ] {
        if missing
            && crate::input_levels::open_capture_file_at_optional(&directory, name)?.is_some()
        {
            return Err(error.into());
        }
    }
    Ok(())
}

#[cfg(all(any(test, feature = "test-support"), any(unix, windows)))]
pub(super) fn completed_prefix_fixture(
    storage: &Storage,
    base: &Path,
    owner: &str,
) -> (CapturedFile, Vec<crate::recording_segments::Prefix>) {
    let proof = storage
        .checked_capture_file(&base.join("manifest.json"), None)
        .unwrap();
    let manifest = storage.read_capture_manifest(&proof).unwrap();
    let prefixes = storage
        .verify_completed_raw_prefixes(base, &manifest, owner)
        .unwrap();
    (proof, prefixes)
}

impl Storage {
    #[cfg(any(test, feature = "test-support"))]
    pub fn finalize_available_recording(
        &self,
        session_id: &str,
        cancelled: &impl Fn() -> bool,
    ) -> Result<RecordingSession, String> {
        self.recover_recording(session_id, false, cancelled)
            .map(|(session, _)| session)
    }

    /// ヘルパー終了後に既存の確定範囲を救出する。未公表の末尾は採用しない。
    pub(super) fn recover_recording(
        &self,
        session_id: &str,
        recover_saved_owner: bool,
        cancelled: &impl Fn() -> bool,
    ) -> Result<(RecordingSession, Option<wav::CommittedAudio>), String> {
        partial::check_cancel(cancelled)?;
        self.require_data_writable()?;
        let (session, registered) = self.recording_for_finalization(session_id)?;
        if registered {
            let _owner = self.begin_meeting_work(&session.meeting_id, "recording", None)?;
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            if let Some(saved) = legacy_wav::migrate_registered(self, &session, cancelled)? {
                return Ok((saved, None));
            }
            self.publish_single_wav(&session.meeting_id, cancelled, &|_, _| {})?;
            return Ok((session, None));
        }
        if self.has_single_wav(&session)? {
            return self
                .finalize_single_wav_recording(&session, recover_saved_owner, cancelled)
                .map(|(saved, proof)| (saved, Some(proof)));
        }
        match self.finalize_legacy_recording(session_id) {
            Ok(saved) => return Ok((saved, None)),
            Err(error) => mon_core::observation::report_error("recording_save", &error),
        }
        partial::check_cancel(cancelled)?;
        if matches!(
            session.state.as_str(),
            "preparing" | "recording" | "stopping"
        ) {
            self.interrupt_recording(session_id)?;
        }
        let review = self.review_partial_recording_checked(session_id, cancelled)?;
        if review
            .summary
            .lanes
            .iter()
            .all(|lane| lane.state == "empty")
        {
            return Err(NO_CAPTURED_AUDIO.into());
        }
        // The recording policy authorizes automatic salvage of verified audio.
        // The existing generation/ownership checks remain unchanged.
        self.recover_partial_recording_checked(&review, true, cancelled)
            .map(|saved| (saved, None))
    }

    #[cfg(any(unix, windows))]
    fn verify_completed_raw_prefixes(
        &self,
        base: &Path,
        manifest: &CaptureManifest,
        owner: &str,
    ) -> Result<Vec<crate::recording_segments::Prefix>, String> {
        use crate::recording_segments::{Lane, Prefix};
        self.require_data_writable()?;
        self.managed_anchor.verify()?;
        let directory = crate::input_levels::open_capture_directory(&self.root.join(base))?;
        let mut prefixes = Vec::new();
        for (lane, track) in [
            (Lane::Microphone, &manifest.microphone),
            (Lane::System, &manifest.system),
        ] {
            let prefix = Prefix::read_optional(
                directory.try_clone().map_err(|e| e.to_string())?,
                owner,
                lane,
                &|| false,
            )?;
            match (prefix, &track.raw_segments) {
                (Some(prefix), Some(status))
                    if ((lane == Lane::System && manifest.system_audio_unreceived)
                        || (lane == Lane::Microphone && manifest.microphone_audio_unreceived))
                        && status.agrees_with_unreceived(prefix.tip()) =>
                {
                    prefix.verify_at(&self.root.join(base), &|| false)?;
                    prefixes.push(prefix);
                }
                (Some(prefix), Some(status))
                    if manifest.schema_version == crate::current_formats::LEGACY_CAPTURE
                        && manifest.recording_owner_id.as_deref() == Some(owner)
                        && status.agrees_with_completed(prefix.tip(), track.frames as u64) =>
                {
                    prefixes.push(prefix);
                }
                _ => return Err("録音manifestと原音声の確定範囲・保存完了が一致しません".into()),
            }
        }
        if !prefixes.is_empty() && prefixes.len() != 2 {
            return Err("原音声の確定証拠が両入力で揃っていません".into());
        }
        self.require_data_writable()?;
        self.managed_anchor.verify()?;
        Ok(prefixes)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn finalize_recording(&self, session_id: &str) -> Result<RecordingSession, String> {
        self.finalize_legacy_recording(session_id)
    }

    fn finalize_legacy_recording(&self, session_id: &str) -> Result<RecordingSession, String> {
        mon_core::observation::stage("checking_audio", None, "bytes");
        let session = {
            let connection = self.connection.observed_lock()?;
            load_session(&connection, session_id)?.ok_or("録音セッションが見つかりません")?
        };
        let _meeting_owner = self.begin_meeting_work(&session.meeting_id, "recording", None)?;
        if session.state == "saved" {
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            if let Some(saved) = legacy_wav::migrate_registered(self, &session, &|| false)? {
                return Ok(saved);
            }
            self.publish_single_wav(&session.meeting_id, &|| false, &|_, _| {})?;
            return Ok(session);
        }
        if self.has_single_wav(&session)? {
            drop(_meeting_owner);
            return self
                .finalize_single_wav_recording(&session, false, &|| false)
                .map(|(session, _)| session);
        }
        if !matches!(
            session.state.as_str(),
            "recording" | "stopping" | "interrupted" | "failed"
        ) {
            return Err("録音が確定可能な状態ではありません".into());
        }
        let already_registered: bool = self
            .connection
            .observed_lock()?
            .query_row(
                "SELECT audio_manifest_hash IS NOT NULL FROM recording_sessions WHERE id=?1",
                [session_id],
                |row| row.get(0),
            )
            .map_err(|e| e.to_string())?;
        if already_registered {
            return Err("登録済みの部分救出を正常な録音終了へ置き換えることはできません".into());
        }
        let base = PathBuf::from("meetings")
            .join(&session.meeting_id)
            .join("audio")
            .join(session_id);
        let manifest_file = self.checked_capture_file(&base.join("manifest.json"), None)?;
        let mut manifest = self.read_capture_manifest(&manifest_file)?;
        if manifest.schema_version != crate::current_formats::LEGACY_CAPTURE
            || manifest.state != "saved"
            || !manifest.errors.is_empty()
        {
            return Err("録音manifestは保存完了を示していません".into());
        }
        let (stored_mode, stored_config): (String, String) = self
            .connection
            .observed_lock()?
            .query_row(
                "SELECT capture_mode, capture_config_json FROM recording_sessions WHERE id = ?1",
                params![session_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(|error| error.to_string())?;
        let config: RecordingConfig =
            serde_json::from_str(&stored_config).map_err(|error| error.to_string())?;
        config.validate()?;
        if manifest.capture_mode != stored_mode
            || manifest.capture_mode != config.mode
            || manifest.backend != config.backend
            || manifest.target_pids != config.target_pids
            || config
                .microphone_device_uid
                .as_ref()
                .is_some_and(|uid| manifest.microphone_device_uid.as_ref() != Some(uid))
            || config
                .target_application_identity
                .as_ref()
                .is_some_and(|identity| {
                    manifest.target_application_identity.as_ref() != Some(identity)
                })
        {
            return Err("録音manifestと開始条件が一致しません".into());
        }
        let mic_unreceived = manifest.validated_unreceived_microphone(session_id)?;
        let mic_format = if mic_unreceived {
            None
        } else {
            Some(manifest.microphone.validated_format()?)
        };
        let unreceived = manifest.validated_unreceived_system(session_id)?;
        let system_format = if unreceived {
            None
        } else {
            Some(manifest.system.validated_format()?)
        };
        manifest.validated_capture_clock()?;
        if mic_unreceived && unreceived {
            return Err("両方の入力が未取得の録音は完了できません".into());
        }
        require_unreceived_caf_absent(&self.root.join(&base), mic_unreceived, unreceived)?;
        #[cfg(any(unix, windows))]
        let raw_prefixes = if manifest.microphone.raw_segments.is_some()
            || manifest.system.raw_segments.is_some()
        {
            Some(self.verify_completed_raw_prefixes(&base, &manifest, session_id)?)
        } else {
            None
        };
        #[cfg(any(unix, windows))]
        if let Some(prefixes) = &raw_prefixes {
            let (mic, system) = clock::canonical_maps(&manifest, prefixes)?;
            if !mic_unreceived {
                manifest.microphone.clock_segments = Some(mic);
            }
            if !unreceived {
                manifest.system.clock_segments = Some(system);
            }
        }
        let capture_clock = manifest.validated_capture_clock()?;
        let mic_timeline = if mic_unreceived {
            clock::CaptureTimeline {
                start_us: 0,
                end_us: 0,
                segments: &[],
            }
        } else {
            manifest
                .microphone
                .validated_timeline(capture_clock.is_some())?
        };
        let system_timeline = if unreceived {
            clock::CaptureTimeline {
                start_us: 0,
                end_us: 0,
                segments: &[],
            }
        } else {
            manifest
                .system
                .validated_timeline(capture_clock.is_some())?
        };
        let first_saved_us = if mic_unreceived {
            system_timeline.start_us
        } else if unreceived {
            mic_timeline.start_us
        } else {
            mic_timeline.start_us.min(system_timeline.start_us)
        };
        if capture_clock.is_some() && first_saved_us != 0 {
            return Err("録音の共通原点が最初の保存音声と一致しません".into());
        }
        let ending = manifest.validated_capture_end(session_id, &mic_timeline, &system_timeline)?;
        let duration_us = ending.map_or_else(
            || mic_timeline.end_us.max(system_timeline.end_us),
            |end| end.end_us,
        );
        let ended_at = if let (Some(clock), Some(end)) = (capture_clock, ending) {
            Some(
                clock
                    .origin_utc_ms
                    .checked_add(end.end_us / 1000)
                    .filter(|v| (0..=8_640_000_000_000_000).contains(v))
                    .ok_or("録音終了UTCが範囲外です")?,
            )
        } else {
            None
        };
        let started_at = capture_clock
            .map(|clock| clock.origin_utc_ms)
            .or(session.started_at_utc_ms);
        let processing_config = if let Some(clock) = capture_clock {
            serde_json::json!({"timeline_alignment":"unverified","capture_clock":clock}).to_string()
        } else {
            "{\"timeline_alignment\":\"unverified\"}".into()
        };
        #[cfg(any(unix, windows))]
        if let Some(prefixes) = &raw_prefixes {
            let origin = prefixes
                .iter()
                .filter(|p| p.frames() > 0)
                .map(|p| p.first_capture_nanoseconds())
                .collect::<Result<Vec<_>, _>>()?
                .into_iter()
                .min()
                .ok_or("保存音声がありません")?;
            let document: serde_json::Value = serde_json::from_slice(
                &std::fs::read(self.managed_path(&manifest_file.relative)?)
                    .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
            self.read_capture_manifest(&manifest_file)?;
            return legacy_wav::save(
                self,
                &session,
                &base,
                document,
                prefixes,
                origin,
                duration_us,
                started_at,
                ended_at,
                None,
                Some(&manifest_file),
                &|| false,
            );
        }
        let segmented = false;
        let mic_file =
            if mic_unreceived {
                None
            } else if segmented {
                None
            } else {
                Some(self.checked_capture_file(
                    &base.join("microphone.caf"),
                    Some(&manifest.microphone),
                )?)
            };
        let system_file = if unreceived {
            None
        } else if segmented {
            None
        } else {
            Some(self.checked_capture_file(&base.join("system.caf"), Some(&manifest.system))?)
        };
        // Conversion can take time. Revalidate the manifest before the DB
        // transition, and keep the conversion lease alive through commit.
        mon_core::observation::stage("committing_audio", None, "files");
        let current_manifest = self.checked_capture_file(&manifest_file.relative, None)?;
        if current_manifest.size_bytes != manifest_file.size_bytes
            || current_manifest.hash != manifest_file.hash
        {
            return Err("原音声の検証中に録音manifestが変更されました".into());
        }
        self.require_data_writable()?;
        let mut connection = self.connection.observed_lock()?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| error.to_string())?;
        let current =
            load_session(&transaction, session_id)?.ok_or("録音セッションが見つかりません")?;
        if current != session {
            return Err("録音状態が検証中に変わりました".into());
        }
        let now = now_ms()?;
        #[cfg(unix)]
        for prefix in raw_prefixes.iter().flatten() {
            prefix.verify_at(&self.root.join(&base), &|| false)?;
        }
        #[cfg(windows)]
        if let Some(prefixes) = &raw_prefixes {
            for prefix in prefixes {
                prefix.verify_at(&self.root.join(&base), &|| false)?;
            }
        }
        insert_capture_asset(
            &transaction,
            &session.meeting_id,
            &manifest_file,
            "application/json",
            now,
        )?;
        if !segmented {
            let mut tracks = Vec::new();
            if let (Some(mic_file), Some(mic_format)) = (&mic_file, mic_format) {
                tracks.push((
                    "mic",
                    mic_file,
                    mic_format,
                    &mic_timeline,
                    manifest.microphone.frames,
                ));
            }
            if let (Some(system_file), Some(system_format)) = (&system_file, system_format) {
                tracks.push((
                    "system",
                    system_file,
                    system_format,
                    &system_timeline,
                    manifest.system.frames,
                ));
            }
            for (kind, file, format, timeline, frames) in tracks {
                let asset_id = insert_capture_asset(
                    &transaction,
                    &session.meeting_id,
                    file,
                    "audio/x-caf",
                    now,
                )?;
                let track_id = Uuid::new_v4().to_string();
                transaction.execute(
                "INSERT INTO audio_tracks (id, meeting_id, session_id, kind, format, sample_rate, channels, state, processing_config_json, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, 'caf', ?5, ?6, 'ready', ?7, ?8, ?8)",
                params![track_id, session.meeting_id, session_id, kind, format.0, format.1, processing_config, now],
            ).map_err(|error| error.to_string())?;
                let chunk_id = Uuid::new_v4().to_string();
                transaction.execute(
                "INSERT INTO audio_chunks (id, meeting_id, track_id, file_asset_id, sequence, start_us, end_us, frame_count, sample_rate, channels, state, created_at) VALUES (?1, ?2, ?3, ?4, 0, ?5, ?6, ?7, ?8, ?9, 'ready', ?10)",
                params![chunk_id, session.meeting_id, track_id, asset_id, timeline.start_us, timeline.end_us, frames, format.0, format.1, now],
            ).map_err(|error| error.to_string())?;
                timeline.insert(&transaction, &track_id, &chunk_id)?;
                if ending.is_some() {
                    timeline.insert_boundary_gaps(&transaction, &track_id, duration_us)?;
                }
            }
        }
        transaction.execute(
            "UPDATE recording_sessions SET state = 'saved', duration_us = ?1, audio_manifest_hash = ?2, ended_at_utc_ms = ?3, last_committed_us = ?1, updated_at = ?6, started_at_utc_ms = ?5 WHERE id = ?4 AND state IN ('recording', 'stopping', 'interrupted')",
            params![duration_us, manifest_file.hash, ended_at.unwrap_or(now), session_id, started_at, now],
        ).map_err(|error| error.to_string())?;
        transaction.execute(
            "UPDATE meetings SET lifecycle = 'recorded', duration_us = ?1, started_at_utc_ms = ?2, lock_version = lock_version + 1, updated_at = ?3 WHERE id = ?4 AND lifecycle = 'recording'",
            params![duration_us, started_at, now, session.meeting_id],
        ).map_err(|error| error.to_string())?;
        let saved =
            load_session(&transaction, session_id)?.ok_or("録音セッションを読み込めません")?;
        crate::storage::analysis_flows::ensure_flow(&transaction, &session.meeting_id)?;
        #[cfg(unix)]
        for prefix in raw_prefixes.iter().flatten() {
            prefix.verify_at(&self.root.join(&base), &|| false)?;
        }
        #[cfg(windows)]
        if let Some(prefixes) = &raw_prefixes {
            for prefix in prefixes {
                prefix.verify_at(&self.root.join(&base), &|| false)?;
            }
        }
        self.require_data_writable()?;
        self.read_capture_manifest(&manifest_file)?;
        #[cfg(test)]
        flac::crash_point("completed-before-db-commit");
        transaction.commit().map_err(|error| error.to_string())?;
        drop(connection);
        self.publish_single_wav(&session.meeting_id, &|| false, &|completed, total| {
            mon_core::observation::report("mixing_audio", completed, total, "frames");
        })?;
        Ok(saved)
    }
}
