use super::*;
fn saved(root: &Path) -> (Storage, String) {
    let (storage, meeting) = crate::storage::analysis_flows::tests::fixture(root);
    save_analysis(&storage, &meeting);
    (storage, meeting)
}

fn save_analysis(storage: &Storage, meeting: &str) {
    storage.ensure_analysis_flow(meeting).unwrap();
    for _ in 0..2 {
        crate::analysis_flow::advance(storage, &|| false, &|_| {}).unwrap();
        let job = storage.acquire_local_inference_job().unwrap().unwrap();
        match job.kind {
            JobKind::Transcription => {
                crate::transcription::process(storage, &job.id, &|| false, &|_| {}).unwrap();
            }
            JobKind::Diarization => {
                crate::diarization::process(storage, &job.id, &|| false, &|_| {}).unwrap();
            }
            _ => panic!("unexpected fixture job"),
        }
    }
    crate::analysis_flow::advance(storage, &|| false, &|_| {}).unwrap();
}

#[test]
fn automatic_analysis_saves_followup_for_an_existing_voice_registry() {
    let root = tempfile::tempdir().unwrap();
    let (storage, meeting) = crate::storage::analysis_flows::tests::fixture(root.path());
    crate::storage::voice::tests::seed_person(&storage, &meeting);
    save_analysis(&storage, &meeting);
    let context = storage.voice_context(&meeting).unwrap();
    assert_eq!(context.people[0].samples.len(), 1);
    storage.drain_post_analysis(&|| false).unwrap();
    let db = storage.connection.lock().unwrap();
    let id: String = db
        .query_row(
            "SELECT id FROM post_analysis_intents WHERE meeting_id=?1",
            [&meeting],
            |row| row.get(0),
        )
        .unwrap();
    let intent = read(&db, &id).unwrap();
    assert_eq!(intent.current_analysis_id, context.analysis_id);
    assert_eq!(intent.working_hash, context.working_hash);
    assert_eq!(intent.policy.book_hash, context.book_hash);
    // 既存の文字起こしフィクスチャの発言は照合に必要な1秒に満たない。
    assert!(context.windows.is_empty());
    assert_eq!(intent.phase, "completed");
}
#[test]
fn saved_transcript_and_one_frozen_intent_survive_reopen_without_callback() {
    let root = tempfile::tempdir().unwrap();
    let (storage, meeting) = saved(root.path());
    let original = storage.load_current_analysis(&meeting).unwrap().unwrap();
    let id: String = storage
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT id FROM post_analysis_intents WHERE meeting_id=?1",
            [&meeting],
            |r| r.get(0),
        )
        .unwrap();
    let first = {
        let db = storage.connection.lock().unwrap();
        read(&db, &id).unwrap()
    };
    let mut changed = first.policy.completion;
    changed.similarity_threshold_milli = 500;
    storage
        .save_speaker_completion_preferences(0, changed)
        .unwrap();
    {
        let db = storage.connection.lock().unwrap();
        assert!(db
            .execute(
                "UPDATE post_analysis_intents SET spec_json='{}' WHERE id=?1",
                [&id]
            )
            .is_err());
    }
    drop(storage);
    let reopened = Storage::open(root.path().to_owned()).unwrap();
    let db = reopened.connection.lock().unwrap();
    let next = read(&db, &id).unwrap();
    assert_eq!(next.analysis_id, original.id);
    assert_eq!(next.policy.completion, first.policy.completion);
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM post_analysis_intents WHERE meeting_id=?1",
            [&meeting],
            |r| r.get::<_, u32>(0)
        )
        .unwrap(),
        1
    );
}
#[test]
fn job_registration_and_intent_acknowledgement_are_atomic() {
    let root = tempfile::tempdir().unwrap();
    let (storage, meeting) = saved(root.path());
    let mut db = storage.connection.lock().unwrap();
    let id: String = db
        .query_row(
            "SELECT id FROM post_analysis_intents WHERE meeting_id=?1",
            [&meeting],
            |r| r.get(0),
        )
        .unwrap();
    db.execute(
        "UPDATE post_analysis_intents SET phase='completion_pending' WHERE id=?1",
        [&id],
    )
    .unwrap();
    let intent = read(&db, &id).unwrap();
    let hash: String = db
        .query_row(
            "SELECT content_hash FROM analysis_revisions WHERE id=?1",
            [&intent.current_analysis_id],
            |r| r.get(0),
        )
        .unwrap();
    let spec = JobSpec {
        meeting_id: meeting,
        input_analysis_id: Some(intent.current_analysis_id.clone()),
        kind: JobKind::SpeakerCompletion,
        operation_id: intent.completion_operation_id.clone(),
        input_hash: hash,
        profile_snapshot: serde_json::json!({}),
        parameters: serde_json::json!({"completion":{"schemaVersion":crate::current_formats::COMPLETION}}),
        total_units: Some(1),
    };
    {
        let tx = db.transaction().unwrap();
        let job = jobs::enqueue_in_transaction(&tx, &spec).unwrap();
        intent.enqueued(&tx, &job.id, true).unwrap();
    }
    assert_eq!(read(&db, &id).unwrap().phase, "completion_pending");
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM processing_jobs WHERE operation_id=?1",
            [&intent.completion_operation_id],
            |r| r.get::<_, u32>(0)
        )
        .unwrap(),
        0
    );
    {
        let tx = db.transaction().unwrap();
        let job = jobs::enqueue_in_transaction(&tx, &spec).unwrap();
        intent.enqueued(&tx, &job.id, true).unwrap();
        tx.commit().unwrap();
    }
    assert_eq!(read(&db, &id).unwrap().phase, "completion_enqueued");
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM processing_jobs WHERE operation_id=?1",
            [&intent.completion_operation_id],
            |r| r.get::<_, u32>(0)
        )
        .unwrap(),
        1
    );
}
#[test]
fn followup_backup_keeps_current_transcript_without_job_or_intent_history() {
    let root = tempfile::tempdir().unwrap();
    let output = tempfile::tempdir().unwrap();
    let (storage, meeting) = saved(root.path());
    let source_analysis = storage.load_current_analysis(&meeting).unwrap().unwrap().id;
    let path = output.path().join("followups.monbackup");
    storage.create_backup_archive(&path, &|| false).unwrap();
    let target = tempfile::tempdir().unwrap();
    let restored = Storage::open(target.path().into()).unwrap();
    let prepared = restored
        .prepare_additive_restore(&path, &|| false, &|_| {})
        .unwrap();
    prepared
        .publish(
            &restored,
            &prepared.preview().confirmation_id,
            &|| false,
            &|_| {},
        )
        .unwrap();
    let db = restored.connection.lock().unwrap();
    validate(&db).unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM post_analysis_intents", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    drop(db);
    let restored_meeting = restored.list_meetings().unwrap().remove(0).id;
    assert_ne!(restored_meeting, meeting);
    assert_ne!(
        restored
            .load_current_analysis(&restored_meeting)
            .unwrap()
            .unwrap()
            .id,
        source_analysis
    );
    restored.drain_post_analysis(&|| false).unwrap();
    assert!(restored.list_jobs(&restored_meeting).unwrap().is_empty());
}
#[test]
fn drain_is_idempotent_after_restart_and_cancellation_preserves_pending_work() {
    let root = tempfile::tempdir().unwrap();
    let (storage, meeting) = saved(root.path());
    {
        let db = storage.connection.lock().unwrap();
        db.execute(
            "UPDATE post_analysis_intents SET phase='matching_pending' WHERE meeting_id=?1",
            [&meeting],
        )
        .unwrap();
    }
    storage.drain_post_analysis(&|| true).unwrap();
    {
        let db = storage.connection.lock().unwrap();
        assert_eq!(
            db.query_row(
                "SELECT phase FROM post_analysis_intents WHERE meeting_id=?1",
                [&meeting],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            "matching_pending"
        );
    }
    drop(storage);
    let reopened = Storage::open(root.path().into()).unwrap();
    reopened.drain_post_analysis(&|| false).unwrap();
    reopened.drain_post_analysis(&|| false).unwrap();
    let db = reopened.connection.lock().unwrap();
    assert_eq!(
        db.query_row(
            "SELECT phase FROM post_analysis_intents WHERE meeting_id=?1",
            [&meeting],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "completed"
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM post_analysis_intents WHERE meeting_id=?1",
            [&meeting],
            |r| r.get::<_, u32>(0)
        )
        .unwrap(),
        1
    );
}
#[test]
fn reversible_meeting_reservation_pauses_without_poisoning_the_intent() {
    let root = tempfile::tempdir().unwrap();
    let (storage, meeting) = saved(root.path());
    {
        let db = storage.connection.lock().unwrap();
        db.execute(
            "UPDATE post_analysis_intents SET phase='matching_pending' WHERE meeting_id=?1",
            [&meeting],
        )
        .unwrap();
    }
    storage.reserve_meeting_deletion(&meeting).unwrap();
    storage.drain_post_analysis(&|| false).unwrap();
    {
        let db = storage.connection.lock().unwrap();
        assert_eq!(
            db.query_row(
                "SELECT phase FROM post_analysis_intents WHERE meeting_id=?1",
                [&meeting],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            "matching_pending"
        );
    }
    storage.release_meeting_deletion(&meeting).unwrap();
    storage.drain_post_analysis(&|| false).unwrap();
    let db = storage.connection.lock().unwrap();
    assert_eq!(
        db.query_row(
            "SELECT phase FROM post_analysis_intents WHERE meeting_id=?1",
            [&meeting],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "completed"
    );
}
#[test]
fn concurrent_publication_and_worker_drains_do_not_poison_or_duplicate_an_intent() {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Barrier,
    };
    let root = tempfile::tempdir().unwrap();
    let (storage, meeting) = saved(root.path());
    {
        let db = storage.connection.lock().unwrap();
        db.execute(
            "UPDATE post_analysis_intents SET phase='matching_pending' WHERE meeting_id=?1",
            [&meeting],
        )
        .unwrap();
    }
    let storage = Arc::new(storage);
    let entered = Arc::new(Barrier::new(2));
    let resume = Arc::new(Barrier::new(2));
    let child = {
        let storage = storage.clone();
        let entered = entered.clone();
        let resume = resume.clone();
        std::thread::spawn(move || {
            let first = AtomicBool::new(true);
            storage.drain_post_analysis(&|| {
                if first.swap(false, Ordering::SeqCst) {
                    entered.wait();
                    resume.wait();
                }
                false
            })
        })
    };
    entered.wait();
    storage.drain_post_analysis(&|| true).unwrap();
    let waiting = Arc::new(Barrier::new(2));
    let follower = {
        let storage = storage.clone();
        let waiting = waiting.clone();
        std::thread::spawn(move || {
            let first = AtomicBool::new(true);
            storage.drain_post_analysis(&|| {
                if first.swap(false, Ordering::SeqCst) {
                    waiting.wait();
                }
                false
            })
        })
    };
    waiting.wait();
    {
        let db = storage.connection.lock().unwrap();
        assert_eq!(
            db.query_row(
                "SELECT phase FROM post_analysis_intents WHERE meeting_id=?1",
                [&meeting],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            "matching_pending"
        );
    }
    resume.wait();
    child.join().unwrap().unwrap();
    follower.join().unwrap().unwrap();
    let db = storage.connection.lock().unwrap();
    assert_eq!(
        db.query_row(
            "SELECT phase FROM post_analysis_intents WHERE meeting_id=?1",
            [&meeting],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "completed"
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM post_analysis_intents WHERE meeting_id=?1",
            [&meeting],
            |r| r.get::<_, u32>(0)
        )
        .unwrap(),
        1
    );
}
#[test]
fn eligible_completion_uses_its_own_hash_domain_and_the_intent_voice_guard() {
    let (root, storage, meeting, _, mut plan) =
        crate::storage::speaker_completion::tests::fixture();
    let proof = |name: &str| {
        let path = root.path().join(name);
        std::fs::write(&path, name).unwrap();
        mon_native::file_verification::Fingerprint::capture_retained(&path, &|| false).unwrap()
    };
    plan.engine.executable = proof("sherpa-cli");
    plan.engine.segmentation_model = proof("seg.onnx");
    plan.engine.embedding_model = proof("emb.onnx");
    plan.engine.runtime_libraries = vec![proof("runtime.dylib")];
    plan.extractor.library = plan.engine.runtime_libraries[0].clone();
    plan.extractor.helper = proof("extractor");
    let intent = {
        let mut db = storage.connection.lock().unwrap();
        let tx = db.transaction().unwrap();
        let analysis = voice::working(&tx, &meeting).unwrap().0.id;
        record_fixed(
            &tx,
            &meeting,
            &analysis,
            true,
            Ok(Execution {
                engine: plan.engine,
                extractor: plan.extractor,
                managed: None,
                runtime: plan.resident_runtime,
            }),
        )
        .unwrap();
        let id: String = tx
            .query_row(
                "SELECT id FROM post_analysis_intents WHERE meeting_id=?1",
                [&meeting],
                |r| r.get(0),
            )
            .unwrap();
        let intent = read(&tx, &id).unwrap();
        tx.commit().unwrap();
        intent
    };
    let first = storage.enqueue_completion_intent(&intent).unwrap().unwrap();
    assert_eq!(first.operation_id, intent.completion_operation_id);
    assert_eq!(first.kind, JobKind::SpeakerCompletion);
    let current = {
        let db = storage.connection.lock().unwrap();
        read(&db, &intent.id).unwrap()
    };
    assert_eq!(current.phase, "completion_enqueued");
    storage.drain_post_analysis(&|| false).unwrap();
    assert_eq!(
        storage
            .list_jobs(&meeting)
            .unwrap()
            .iter()
            .filter(|job| job.kind == JobKind::SpeakerCompletion)
            .count(),
        1
    );
}
#[test]
fn unmanaged_execution_conditions_are_excluded_from_current_backup() {
    let (_root, storage, meeting, spec, plan) =
        crate::storage::speaker_completion::tests::fixture();
    {
        let mut db = storage.connection.lock().unwrap();
        let tx = db.transaction().unwrap();
        record_fixed(
            &tx,
            &meeting,
            spec.input_analysis_id.as_deref().unwrap(),
            true,
            Ok(Execution {
                engine: plan.engine,
                extractor: plan.extractor,
                managed: None,
                runtime: plan.resident_runtime,
            }),
        )
        .unwrap();
        tx.commit().unwrap();
    }
    let output = tempfile::tempdir().unwrap();
    let path = output.path().join("unmanaged.monbackup");
    storage.create_backup_archive(&path, &|| false).unwrap();
    let target = tempfile::tempdir().unwrap();
    let restored = Storage::open(target.path().into()).unwrap();
    let prepared = restored
        .prepare_additive_restore(&path, &|| false, &|_| {})
        .unwrap();
    prepared
        .publish(
            &restored,
            &prepared.preview().confirmation_id,
            &|| false,
            &|_| {},
        )
        .unwrap();
    let db = restored.connection.lock().unwrap();
    validate(&db).unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM post_analysis_intents", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM processing_jobs", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}
#[test]
fn concurrently_deleted_intent_is_skipped_without_poisoning_the_drain() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let root = tempfile::tempdir().unwrap();
    let (storage, meeting) = saved(root.path());
    {
        let db = storage.connection.lock().unwrap();
        db.execute(
            "UPDATE post_analysis_intents SET phase='matching_pending' WHERE meeting_id=?1",
            [&meeting],
        )
        .unwrap();
    }
    let first = AtomicBool::new(true);
    storage
        .drain_post_analysis(&|| {
            if first.swap(false, Ordering::SeqCst) {
                storage
                    .connection
                    .lock()
                    .unwrap()
                    .execute(
                        "DELETE FROM post_analysis_intents WHERE meeting_id=?1",
                        [&meeting],
                    )
                    .unwrap();
            }
            false
        })
        .unwrap();
    assert!(storage.load_current_analysis(&meeting).unwrap().is_some());
}
#[test]
fn completion_publication_commits_the_next_intent_before_any_callback_or_restart() {
    let (root, storage, meeting, mut spec, plan) =
        crate::storage::speaker_completion::tests::fixture();
    let intent = {
        let mut db = storage.connection.lock().unwrap();
        let tx = db.transaction().unwrap();
        record_fixed(
            &tx,
            &meeting,
            spec.input_analysis_id.as_deref().unwrap(),
            true,
            Ok(Execution {
                engine: plan.engine.clone(),
                extractor: plan.extractor.clone(),
                managed: None,
                runtime: plan.resident_runtime.clone(),
            }),
        )
        .unwrap();
        let id: String = tx
            .query_row(
                "SELECT id FROM post_analysis_intents WHERE meeting_id=?1",
                [&meeting],
                |r| r.get(0),
            )
            .unwrap();
        let intent = read(&tx, &id).unwrap();
        spec.operation_id = intent.completion_operation_id.clone();
        let job = jobs::enqueue_in_transaction(&tx, &spec).unwrap();
        intent.enqueued(&tx, &job.id, true).unwrap();
        tx.commit().unwrap();
        intent
    };
    let job = storage.acquire_local_inference_job().unwrap().unwrap();
    let old_snapshot = {
        let db = storage.connection.lock().unwrap();
        read(&db, &intent.id).unwrap()
    };
    let decision = crate::speaker_completion::Decision {
        needs_review: false,
        lineage: plan.targets[0].lineage.clone(),
        speaker_id: Some(plan.references[0].speaker_id.clone()),
        body_best: Some(plan.references[0].speaker_id.clone()),
        similarity: Some(0.95),
        runner_up: Some(0.1),
        reason: "applied".into(),
    };
    storage
        .publish_completion_result(&spec, &plan, &[decision], &job.id)
        .unwrap();
    // Simulate a drain that read completion_enqueued just before the
    // publisher committed the matching handoff in another thread.
    storage.advance_followup(&old_snapshot).unwrap();
    {
        let db = storage.connection.lock().unwrap();
        assert_eq!(read(&db, &intent.id).unwrap().phase, "matching_pending");
    }
    let output = storage.load_current_analysis(&meeting).unwrap().unwrap().id;
    assert_ne!(output, intent.current_analysis_id);
    drop(storage);
    let reopened = Storage::open(root.path().into()).unwrap();
    {
        let db = reopened.connection.lock().unwrap();
        let next = read(&db, &intent.id).unwrap();
        assert_eq!(next.phase, "matching_pending");
        assert_eq!(next.current_analysis_id, output);
        validate(&db).unwrap();
    }
    reopened.drain_post_analysis(&|| false).unwrap();
    let db = reopened.connection.lock().unwrap();
    assert_eq!(read(&db, &intent.id).unwrap().phase, "completed");
}
