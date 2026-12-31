use super::*;
// 別の cfg・feature の単位（試験用・OS 別）でだけ使う。
#[allow(unused_imports)]
use crate::playback::{PlaybackPreparations, PlaybackStore};
use crate::storage::{AnalysisInput, UtteranceInput};

pub(in crate::storage) fn fixture(storage: &Storage) -> (String, String, String) {
    let meeting = storage.create_meeting("再生テスト").unwrap();
    let relative = PathBuf::from("meetings").join(&meeting.id).join("audio");
    let directory = storage.managed_path(&relative).unwrap();
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join("manifest.json"), b"{\"state\":\"saved\"}").unwrap();
    let manifest = storage
        .register_ready_meeting_asset(
            &meeting.id,
            &relative.join("manifest.json"),
            "application/json",
        )
        .unwrap();
    let mut bytes = crate::audio::wave::header(16000).unwrap();
    for i in 0..16000 {
        bytes.extend_from_slice(&(if i < 8000 { 8192i16 } else { -16384i16 }).to_le_bytes());
    }
    std::fs::write(directory.join("meeting.wav"), bytes).unwrap();
    let asset = storage
        .register_ready_meeting_asset(&meeting.id, &relative.join("meeting.wav"), "audio/wav")
        .unwrap();
    {
        let db = storage.connection.lock().unwrap();
        db.execute("UPDATE meetings SET source_type='recording',lifecycle='recorded',duration_us=1000000 WHERE id=?1",[&meeting.id]).unwrap();
        db.execute("INSERT INTO recording_sessions(id,meeting_id,state,capture_mode,capture_config_json,start_operation_id,audio_manifest_hash,duration_us,created_at,updated_at) VALUES('session',?1,'saved','system','{}','start',?2,1000000,0,0)",params![meeting.id,manifest.content_hash]).unwrap();
        db.execute("INSERT INTO audio_tracks(id,meeting_id,session_id,kind,format,sample_rate,channels,state,created_at,updated_at) VALUES('track',?1,'session','processed','wav',16000,1,'ready',0,0)",[&meeting.id]).unwrap();
        db.execute("INSERT INTO audio_chunks(id,meeting_id,track_id,file_asset_id,sequence,start_us,end_us,frame_count,sample_rate,channels,state,created_at) VALUES('chunk',?1,'track',?2,0,0,1000000,16000,16000,1,'ready',0)",params![meeting.id,asset.id]).unwrap();
        db.execute("INSERT INTO meeting_audio_commits VALUES(?1,'track',?2,?3,16000,'{}','[]','cleaned',0)",params![meeting.id,manifest.id,manifest.content_hash]).unwrap();
    }
    let candidate = storage
        .create_analysis_candidate(
            &meeting.id,
            AnalysisInput {
                audio_manifest_hash: manifest.content_hash,
                profile_snapshot: serde_json::json!({}),
                config: serde_json::json!({}),
                speakers: vec![],
                segments: vec![],
                utterances: vec![UtteranceInput {
                    track_id: "track".into(),
                    start_us: 250000,
                    end_us: 750000,
                    text: "発言".into(),
                    speaker_keys: vec![],
                    confidence: None,
                    char_times: None,
                }],
            },
        )
        .unwrap();
    storage
        .commit_analysis_candidate(&meeting.id, &candidate, meeting.lock_version, false)
        .unwrap();
    let utterance = storage
        .load_current_analysis(&meeting.id)
        .unwrap()
        .unwrap()
        .utterances[0]
        .id
        .clone();
    (meeting.id, candidate, utterance)
}

#[test]
fn canonical_playback_is_version_scoped_and_reads_the_requested_timeline() {
    let temp = tempfile::tempdir().unwrap();
    let storage = Storage::open(temp.path().into()).unwrap();
    let (meeting, analysis, utterance) = fixture(&storage);
    {
        let db = storage.connection.lock().unwrap();
        db.execute(
            "INSERT INTO audio_gaps VALUES('gap','track',375000,500000,'meeting_input_missing',0)",
            [],
        )
        .unwrap();
        db.execute("UPDATE meeting_audio_commits SET source_json=json_object('wavRecovery',json_object('unknownGapFrames',json_array(8000))) WHERE meeting_id=?1", [&meeting]).unwrap();
        db.execute("INSERT INTO audio_tracks(id,meeting_id,session_id,kind,format,sample_rate,channels,state,created_at,updated_at) VALUES('raw',?1,'session','system','wav',16000,1,'ready',0,0)", [&meeting]).unwrap();
        db.execute("INSERT INTO audio_gaps VALUES('raw-gap','raw',375000,500000,'capture_timestamp_gap',0)", []).unwrap();
    }
    assert_eq!(
        serde_json::to_value(storage.meeting_audio_summary(&meeting).unwrap()).unwrap(),
        serde_json::json!({"schemaVersion":1,"durationUs":1000000,"modes":["mixed"]})
    );
    assert_eq!(
        storage
            .prepare_track_audio(&meeting, "raw", 250000, 750000)
            .err()
            .unwrap(),
        "この発言の音声に欠損区間があります"
    );
    assert!(storage
        .prepare_utterance_audio("other", &analysis, &utterance)
        .is_err());
    assert!(storage
        .prepare_utterance_audio(&meeting, "other", &utterance)
        .is_err());
    let store = PlaybackStore::default();
    let info = store
        .insert(
            storage
                .prepare_utterance_audio(&meeting, &analysis, &utterance)
                .unwrap(),
        )
        .unwrap();
    assert_eq!(info.total_frames, 8000);
    assert_eq!(info.sample_rate, 16000);
    let pcm = store.read(&info.token, 0).unwrap();
    for (i, value) in pcm[12..].chunks_exact(4).enumerate() {
        assert_eq!(
            f32::from_le_bytes(value.try_into().unwrap()),
            if i < 4000 { 0.25 } else { -0.5 }
        );
    }
    assert!(store.read(&info.token, 8000).is_err());
    store.close(&info.token).unwrap();
    assert!(store.read(&info.token, 0).is_err());
}

#[test]
fn canonical_meeting_and_interval_playback_publish_16khz_pcm() {
    let temp = tempfile::tempdir().unwrap();
    let storage = Storage::open(temp.path().into()).unwrap();
    let (meeting, _, _) = fixture(&storage);
    let store = PlaybackStore::default();
    let full = store
        .insert_meeting(
            storage
                .prepare_meeting_audio(&MeetingPlaybackRequest {
                    meeting_id: meeting.clone(),
                    mode: MeetingPlaybackMode::Mixed,
                    start_reference: None,
                })
                .unwrap(),
        )
        .unwrap();
    assert_eq!(
        (full.sample_rate, full.channels, full.total_frames),
        (16000, 1, 16000)
    );
    assert_eq!((full.start_us, full.end_us), (0, 1000000));
    assert_eq!(full.track_kind, "mixed");
    assert_eq!(full.alignment, "unverified");
    assert!(full.missing_ranges.is_empty());
    // A reference near EOF must read at 0.75s, not at 36000 frames (48 kHz).
    let pcm = store.read(&full.token, 12000).unwrap();
    assert_eq!(u32::from_le_bytes(pcm[..4].try_into().unwrap()), 16000);
    assert_eq!(u32::from_le_bytes(pcm[8..12].try_into().unwrap()), 4000);
    assert!(pcm[12..]
        .chunks_exact(4)
        .all(|sample| f32::from_le_bytes(sample.try_into().unwrap()) == -0.5));
    store.close(&full.token).unwrap();

    for (start_us, end_us, frames, sample) in
        [(250001, 300000, 799, 0.25), (999937, 1000000, 1, -0.5)]
    {
        let audio = storage
            .prepare_meeting_interval_cancellable(
                &MeetingIntervalRequest {
                    meeting_id: meeting.clone(),
                    mode: MeetingPlaybackMode::Mixed,
                    start_us,
                    end_us,
                    expected_duration_us: 1000000,
                },
                &crate::storage::test_support::never_cancelled,
            )
            .unwrap();
        let info = store.insert_interval(audio).unwrap();
        assert_eq!(
            (info.sample_rate, info.channels, info.total_frames),
            (16000, 1, frames)
        );
        assert_eq!((info.start_us, info.end_us), (start_us, end_us));
        assert_eq!(info.track_kind, "mixed");
        let pcm = store.read(&info.token, 0).unwrap();
        assert_eq!(pcm.len(), 12 + frames as usize * 4);
        assert!(pcm[12..]
            .chunks_exact(4)
            .all(|bytes| f32::from_le_bytes(bytes.try_into().unwrap()) == sample));
        assert!(store.read(&info.token, frames).is_err());
        store.close(&info.token).unwrap();
    }
}

#[test]
fn canonical_playback_reuses_unchanged_wav_and_hashes_same_size_edits() {
    let temp = tempfile::tempdir().unwrap();
    let storage = Storage::open(temp.path().into()).unwrap();
    let (meeting, _, _) = fixture(&storage);
    let track = &storage.canonical_audio_plan(&meeting).unwrap().tracks[0];
    let path = storage.meeting_mix_path(&meeting, track).unwrap();
    let request = MeetingPlaybackRequest {
        meeting_id: meeting,
        mode: MeetingPlaybackMode::Mixed,
        start_reference: None,
    };
    let checks = std::cell::Cell::new(0);
    let prepare = || {
        checks.set(0);
        storage.prepare_meeting_audio_cancellable(&request, &|| {
            checks.set(checks.get() + 1);
            false
        })
    };
    assert!(prepare().is_ok());
    let cold_checks = checks.get();
    assert!(prepare().is_ok());
    // The hash loop checks once per buffer and again at EOF.
    assert_eq!(cold_checks - checks.get(), 2);

    let mut bytes = std::fs::read(&path).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    // The verified-audio reuse keys on the modification time, so a same-length
    // edit must not share the original's clock tick.
    mon_native::test_support::rewrite_with_distinct_modified(&path, || {
        std::fs::write(&path, &bytes).unwrap()
    });
    let error = prepare().err().unwrap();
    assert!(error.contains("ハッシュ"));
}

#[test]
fn cancellation_and_revoked_utterance_never_publish_audio() {
    for revoke in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let storage = Storage::open(temp.path().into()).unwrap();
        let (meeting, analysis, utterance) = fixture(&storage);
        let checks = std::cell::Cell::new(0);
        let result =
            storage.prepare_utterance_audio_cancellable(&meeting, &analysis, &utterance, &|| {
                checks.set(checks.get() + 1);
                if checks.get() == 4 && revoke {
                    storage
                        .connection
                        .lock()
                        .unwrap()
                        .execute(
                            "UPDATE meetings SET current_analysis_id=NULL WHERE id=?1",
                            [&meeting],
                        )
                        .unwrap();
                }
                !revoke && checks.get() >= 4
            });
        assert!(result.is_err());
    }
}

#[test]
fn lost_prepare_reply_can_close_native_playback_by_preparation_id() {
    let temp = tempfile::tempdir().unwrap();
    let storage = Storage::open(temp.path().into()).unwrap();
    let (meeting, analysis, utterance) = fixture(&storage);
    let store = PlaybackStore::default();
    let preparations = PlaybackPreparations::default();
    let id = Uuid::new_v4().to_string();
    preparations.reserve(&id).unwrap();
    let guard = preparations.claim(&id).unwrap();
    let info = guard
        .publish(|| store.insert(storage.prepare_utterance_audio(&meeting, &analysis, &utterance)?))
        .unwrap();
    drop(guard);
    preparations.cancel(&id, &store).unwrap();
    assert!(store.read(&info.token, 0).is_err());
    assert!(preparations.acknowledge(&id, &info.token).is_err());
}

#[test]
fn changed_canonical_pcm_is_rejected_without_changing_transcript() {
    let temp = tempfile::tempdir().unwrap();
    let storage = Storage::open(temp.path().into()).unwrap();
    let (meeting, analysis, utterance) = fixture(&storage);
    let before = storage.load_current_analysis(&meeting).unwrap();
    let plan = storage.canonical_audio_plan(&meeting).unwrap();
    let path = storage.meeting_mix_path(&meeting, &plan.tracks[0]).unwrap();
    crate::audio::reuse::release_all();
    mon_native::file_verification::verification::release(&path).unwrap();
    let mut bytes = std::fs::read(&path).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    std::fs::write(&path, bytes).unwrap();
    assert!(storage
        .prepare_utterance_audio(&meeting, &analysis, &utterance)
        .is_err());
    assert_eq!(storage.load_current_analysis(&meeting).unwrap(), before);
}

#[cfg(test)]
#[test]
fn playback_from_an_utterance_does_not_hash_the_whole_transcript() {
    use crate::storage::meeting_playback::MeetingPlaybackStartReference;
    use crate::storage::revisions::content_hashes;
    let temp = tempfile::tempdir().unwrap();
    let storage = Storage::open(temp.path().into()).unwrap();
    let (meeting, analysis, utterance) = fixture(&storage);
    let content_hash = storage
        .load_current_analysis(&meeting)
        .unwrap()
        .unwrap()
        .content_hash;
    let request = |expected: &str, start_us| MeetingPlaybackRequest {
        meeting_id: meeting.clone(),
        mode: MeetingPlaybackMode::Mixed,
        start_reference: Some(MeetingPlaybackStartReference::Utterance {
            analysis_id: analysis.clone(),
            utterance_id: utterance.clone(),
            expected_content_hash: expected.into(),
            start_us,
            end_us: 750000,
        }),
    };
    let before = content_hashes();
    storage
        .prepare_utterance_audio(&meeting, &analysis, &utterance)
        .unwrap();
    storage
        .prepare_meeting_audio(&request(&content_hash, 250000))
        .unwrap();
    // 画面が見ている版のハッシュや区間と違う発言からは、再生を始めない。
    for stale in [
        request(&"0".repeat(64), 250000),
        request(&content_hash, 260000),
    ] {
        assert_eq!(
            storage.prepare_meeting_audio(&stale).err().unwrap(),
            "確認した発言と再生開始位置が一致しません"
        );
    }
    assert_eq!(content_hashes(), before);
}
