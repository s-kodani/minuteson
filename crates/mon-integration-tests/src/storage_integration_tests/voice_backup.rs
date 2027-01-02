use mon_storage::storage::Storage;
use mon_storage::test_support::backup::with_prepared_restore;

#[test]
fn owned_voice_audio_roundtrips_without_its_deleted_source_meeting() {
    use super::voice::{fixture, register};
    use mon_storage::storage::deletion::operations;
    let (_root, storage, meeting, speaker) = fixture();
    let person = register(&storage, &meeting, &speaker);
    let id = storage.voice_people().unwrap()[0].samples[0].id.clone();
    let before = std::fs::read(
        storage
            .root()
            .join(mon_storage::storage::voice::audio::relative(&person, &id).unwrap()),
    )
    .unwrap();
    let controller = mon_admission::Admission::default();
    let lease = controller
        .begin_data_maintenance(false, false, &|| false)
        .unwrap();
    let mut deletion =
        operations::Prepared::fresh_directory(&storage, &meeting, &|| false).unwrap();
    let preview = deletion.preview();
    assert!(
        deletion
            .execute(
                &storage,
                &lease,
                &preview.confirmation_id,
                false,
                &|| false,
                &|_| {}
            )
            .unwrap()
            .deleted
    );
    drop(lease);
    assert!(storage.list_meetings().unwrap().is_empty());
    assert!(storage.voice_people().unwrap()[0].samples[0].audio_available);
    assert!(!storage.voice_people().unwrap()[0].samples[0].source_available);
    storage
        .prepare_voice_sample_audio_cancellable(&id, &|| false)
        .unwrap();
    let output = tempfile::tempdir().unwrap();
    let path = output.path().join("independent-voice.monbackup");
    storage.create_backup_archive(&path, &|| false).unwrap();
    with_prepared_restore(&path, output.path(), |restore| {
        assert_eq!(restore.format_version(), 13);
        let target = tempfile::tempdir().unwrap();
        let restored = Storage::open(target.path().into()).unwrap();
        restore.publish(&restored).unwrap();
        let p = restored.voice_people().unwrap().remove(0);
        assert_ne!(p.id, person);
        assert_ne!(p.samples[0].id, id);
        assert!(p.samples[0].source_meeting_id.is_none());
        assert!(p.samples[0].audio_available);
        let file = restored
            .root()
            .join(mon_storage::storage::voice::audio::relative(&p.id, &p.samples[0].id).unwrap());
        assert_eq!(std::fs::read(file).unwrap(), before);
        assert_eq!(
            restored
                .prepare_voice_sample_audio_cancellable(&p.samples[0].id, &|| false)
                .unwrap()
                .total_frames(),
            16000
        );
        restore.publish(&restored).unwrap();
        assert_eq!(restored.voice_people().unwrap().len(), 1);
        restored
            .create_backup_archive(&output.path().join("second.monbackup"), &|| false)
            .unwrap();
    });
}

#[cfg(any(unix, windows))]
mod retained {
    use super::Storage;
    use mon_storage::storage::{AnalysisInput, SpeakerInput, SpeakerSegmentInput, UtteranceInput};
    use mon_storage::test_support::{
        audio_cleanup::publish_single_wav, backup::*, backup_fixture_meeting,
        voice::SpeakerNameEdit,
    };
    use serde_json::json;
    use uuid::Uuid;

    #[test]
    fn current_speaker_person_and_voice_links_keep_shared_identity_and_match_states() {
        use super::super::voice::{fixture, register};
        let (_root, s, meeting, speaker) = fixture();
        let person = register(&s, &meeting, &speaker);
        publish_single_wav(&s, &meeting, &|| false, &|_, _| {}).unwrap();
        let view = s.load_current_analysis(&meeting).unwrap().unwrap();
        let speaker = view.speakers[0].id.clone();
        let mut draft = s.create_transcript_draft(&meeting, &view.id).unwrap();
        draft
            .payload
            .speaker_names
            .retain(|n| n.speaker_id != speaker);
        draft.payload.speaker_names.push(SpeakerNameEdit {
            speaker_id: speaker.clone(),
            display_name: Some("表示専用の名前".into()),
        });
        s.save_transcript_draft(&draft.id, draft.lock_version, draft.payload)
            .unwrap();
        let mut originals = vec![(meeting.clone(), speaker, "confirmed")];
        for state in ["candidate", "automatic", "dismissed"] {
            let m = backup_fixture_meeting(&s, state);
            clear_working_draft(&s, &m);
            let plan = s.canonical_audio_plan(&m).unwrap();
            let track = plan.tracks[0].id.clone();
            let a = s
                .create_analysis_candidate(
                    &m,
                    AnalysisInput {
                        audio_manifest_hash: plan.manifest_hash,
                        profile_snapshot: json!({}),
                        config: json!({}),
                        speakers: vec![SpeakerInput {
                            key: "a".into(),
                            label: "話者A".into(),
                        }],
                        segments: vec![SpeakerSegmentInput {
                            track_id: track.clone(),
                            speaker_key: Some("a".into()),
                            start_us: 0,
                            end_us: 1_000_000,
                            overlap_group: None,
                            confidence: None,
                        }],
                        utterances: vec![UtteranceInput {
                            track_id: track,
                            start_us: 0,
                            end_us: 1_000_000,
                            text: state.into(),
                            speaker_keys: vec!["a".into()],
                            confidence: None,
                            char_times: None,
                        }],
                    },
                )
                .unwrap();
            s.commit_analysis_candidate(
                &m,
                &a,
                s.get_meeting(&m).unwrap().unwrap().lock_version,
                false,
            )
            .unwrap();
            let sid = s.load_current_analysis(&m).unwrap().unwrap().speakers[0]
                .id
                .clone();
            seed_voice_match(&s, &m, &a, &sid, &person, state);
            originals.push((m, sid, state));
        }
        let out = tempfile::tempdir().unwrap();
        let path = out.path().join("links.monbackup");
        s.create_backup_archive(&path, &|| false).unwrap();
        let target_root = tempfile::tempdir().unwrap();
        let target = Storage::open(target_root.path().into()).unwrap();
        let existing = Uuid::new_v4().to_string();
        seed_existing_person(&target, &existing);
        let selected = target
            .prepare_additive_restore(&path, &|| false, &|_| {})
            .unwrap();
        let preview = selected.preview();
        assert_eq!(preview.registry.people, 1);
        assert_eq!(preview.registry.links, 4);
        assert_eq!(preview.registry.audio, 1);
        let receipt = selected
            .publish(&target, &preview.confirmation_id, &|| false, &|_| {})
            .unwrap();
        assert_eq!(receipt.meeting_ids.len(), 4);
        with_voice_backup(&target, |db| {
            let restored_person: String = db.new_person(&existing);
            assert_ne!(restored_person, person);
            for (m, sid, state) in originals {
                let (new_meeting, new_speaker, new_person, new_state): (
                    String,
                    String,
                    String,
                    String,
                ) = db.restored_match(&preview.batch_id, &m, &sid);
                assert_ne!(new_meeting, m);
                assert_ne!(new_speaker, sid);
                assert_eq!(new_person, restored_person);
                assert_eq!(new_state, state);
                assert_eq!(db.segment_count(&new_meeting), 1);
                if state == "confirmed" {
                    assert_eq!(db.display_name(&new_speaker), "表示専用の名前");
                }
            }
            assert_eq!(db.job_count(), 0);
        });
        assert_eq!(target.voice_people().unwrap().len(), 2);
        let replay = selected
            .publish(&target, &preview.confirmation_id, &|| false, &|_| {})
            .unwrap();
        assert!(replay.already_published);
        assert_eq!(target.voice_people().unwrap().len(), 2);
        target
            .create_backup_archive(&out.path().join("again.monbackup"), &|| false)
            .unwrap();
    }

    #[test]
    fn deleted_person_is_not_recreated_from_registration_jobs_or_name_snapshots() {
        use super::super::voice::{fixture, register};
        let (_root, s, meeting, speaker) = fixture();
        let person = register(&s, &meeting, &speaker);
        let version = s.voice_people().unwrap()[0].version;
        s.manage_voice_person(&person, version, None, None).unwrap();
        publish_single_wav(&s, &meeting, &|| false, &|_, _| {}).unwrap();
        let out = tempfile::tempdir().unwrap();
        let path = out.path().join("deleted-person.monbackup");
        s.create_backup_archive(&path, &|| false).unwrap();
        let target_root = tempfile::tempdir().unwrap();
        let target = Storage::open(target_root.path().into()).unwrap();
        let prepared = target
            .prepare_additive_restore(&path, &|| false, &|_| {})
            .unwrap();
        let receipt = prepared
            .publish(
                &target,
                &prepared.preview().confirmation_id,
                &|| false,
                &|_| {},
            )
            .unwrap();
        assert!(target.voice_people().unwrap().is_empty());
        let context = target.voice_context(&receipt.meeting_ids[0]).unwrap();
        assert_eq!(context.matches.len(), 1);
        assert!(context.matches[0].person_id.is_none());
        assert_eq!(context.matches[0].state, "confirmed");
    }
    #[test]
    fn placed_image_requires_registered_voice_clips_with_their_hashes() {
        use mon_storage::storage::backup::relocation::verify_placed_image_with_controls;
        let (_root, storage, meeting, speaker) = super::super::voice::fixture();
        let person = super::super::voice::register(&storage, &meeting, &speaker);
        let id = storage.voice_people().unwrap()[0].samples[0].id.clone();
        let relative = mon_storage::storage::voice::audio::relative(&person, &id).unwrap();
        let snapshot = storage.prepare_relocation_snapshot(&|| false).unwrap();
        let image = relocation_image(&snapshot);
        let mut expected = snapshot.manifest().clone();
        let verify =
            |expected: &_| verify_placed_image_with_controls(image, expected, &|| false, &[]);
        verify(&expected).unwrap();
        // ファイルの一覧も同じ内容に合わせ、登録した声の音声との照合だけで拒否することを確かめる。
        let file = image.join(&relative);
        let mut changed = std::fs::read(&file).unwrap();
        changed[44] ^= 1;
        std::fs::write(&file, &changed).unwrap();
        let entry = expected
            .entries
            .iter()
            .position(|entry| entry.relative_path == relative)
            .unwrap();
        expected.entries[entry].hash = Some(mon_core::hash::sha256_hex(&changed));
        assert_eq!(
            verify(&expected).unwrap_err(),
            "移動対象の登録音声が一致しません"
        );
        std::fs::remove_file(&file).unwrap();
        expected.entries.remove(entry);
        assert_eq!(
            verify(&expected).unwrap_err(),
            "移動対象の登録音声がありません"
        );
    }
}
