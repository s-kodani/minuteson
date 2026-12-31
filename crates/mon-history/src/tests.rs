use super::*;

#[cfg(unix)]
#[test]
fn physical_directory_alias_reopens_but_database_links_remain_refused() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let physical = dir.path().canonicalize().unwrap();
    let actual = physical.join("actual");
    std::fs::create_dir(&actual).unwrap();
    let alias = physical.join("alias");
    symlink(&actual, &alias).unwrap();
    let root = alias.join("history");
    let time = now();
    {
        let db = open(&root).unwrap();
        upsert(&db, entry("saved", "succeeded", time), time).unwrap();
    }
    let db = open(&root).unwrap();
    assert_eq!(
        query(&db, Query::default(), &BTreeMap::new(), time)
            .unwrap()
            .items
            .len(),
        1
    );
    drop(db);
    let link_root = physical.join("linked-root");
    symlink(actual.join("history"), &link_root).unwrap();
    assert!(open(&link_root).is_err());
    let linked_db_root = physical.join("linked-db");
    std::fs::create_dir(&linked_db_root).unwrap();
    symlink(
        actual.join("history/history.sqlite3"),
        linked_db_root.join("history.sqlite3"),
    )
    .unwrap();
    assert!(open(&linked_db_root).is_err());
}

#[test]
fn model_outcome_follows_who_stopped_the_operation_not_its_wording() {
    let user = Stopped {
        by_user: true,
        by_app: false,
    };
    let app = Stopped {
        by_user: false,
        by_app: true,
    };
    let nobody = Stopped::default();
    for (message, stopped, expected) in [
        ("モデルダウンロードを中断しました", user, "cancelled"),
        ("モデルの事前検査を取り消しました", app, "interrupted"),
        ("モデル配置を中断しました", nobody, "failed"),
        ("取消後の検証エラー", nobody, "failed"),
    ] {
        let result = Err::<(), _>(message.to_owned());
        let outcome = model_failure(&result, stopped, |_| None).unwrap().0;
        assert_eq!(outcome, expected, "{message}");
    }
}

#[test]
fn model_check_outcome_uses_the_recorded_state() {
    let summary = |state| {
        Ok(CheckSummary {
            operation_id: String::new(),
            package_id: String::new(),
            review_hash: String::new(),
            adapter_revision: 0,
            state,
            error_message: Some("取消後の検証エラー".into()),
        })
    };
    let app = Stopped {
        by_user: false,
        by_app: true,
    };
    for (state, stopped, expected) in [
        (CheckState::Failed, Stopped::default(), Some("failed")),
        (CheckState::Cancelled, Stopped::default(), Some("cancelled")),
        (CheckState::Cancelled, app, Some("interrupted")),
        (
            CheckState::Interrupted,
            Stopped::default(),
            Some("interrupted"),
        ),
        (CheckState::Succeeded, app, None),
    ] {
        let outcome =
            model_failure(&summary(state), stopped, check_record).map(|(outcome, _)| outcome);
        assert_eq!(outcome, expected, "{state:?}");
    }
}

#[test]
fn worker_imports_more_than_queue_capacity_and_coalesces_progress_before_persisting() {
    let dir = tempfile::tempdir().unwrap();
    // 後に宣言して先に破棄し、DB を閉じてから一時フォルダーを削除する。
    let history = ModelHistoryFixture::new(dir.path().into());
    let service = history.service();
    let time = now();
    let entries = (0..4200)
        .map(|id| (entry(&format!("{id:05}"), "succeeded", time), None))
        .collect();
    let (reply, response) = mpsc::sync_channel(1);
    assert!(service
        .tx
        .try_send(Message::Backfill(entries, reply))
        .is_ok());
    response
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();
    let page = service
        .query(
            Query {
                limit: Some(100),
                ..Default::default()
            },
            BTreeMap::new(),
        )
        .unwrap();
    assert_eq!(page.items.len(), 100);
    assert!(page.next_cursor.is_some());
    assert!(page.storage_error.is_none());
    let mut running = Entry::new("model", "one-operation", "モデル", None, "running");
    for _ in 0..5000 {
        running.observed_at += 1;
        service.record(running.clone());
    }
    let mut done = running;
    done.state = "succeeded".into();
    done.finished_at = Some(time + 1);
    service.record(done);
    let page = service
        .query(
            Query {
                kind: Some("model".into()),
                ..Default::default()
            },
            BTreeMap::new(),
        )
        .unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].state, "succeeded");
    assert!(page.storage_error.is_none());
}

fn entry(id: &str, state: &str, time: i64) -> Entry {
    let mut e = Entry::new("transcription", id, "会議", None, state);
    e.accepted_at = Some(time - 10);
    e.observed_at = time;
    e.finished_at = if state == "succeeded" {
        Some(time)
    } else {
        None
    };
    e
}

#[test]
fn recording_receipts_survive_reopen_and_initial_workspace_reset_only_runs_once() {
    let dir = tempfile::tempdir().unwrap();
    let time = now();
    let mut recording = Entry::new(
        "recording_save",
        "session",
        "会議",
        Some("meeting".into()),
        "succeeded",
    );
    recording.finished_at = Some(time);
    {
        let db = open(dir.path()).unwrap();
        assert!(clear_history(&db, Some("workspace")).unwrap());
        import_rows(
            &db,
            vec![(recording.clone(), Some("verified-source".into()))],
            time,
        )
        .unwrap();
    }
    let db = open(dir.path()).unwrap();
    assert!(!clear_history(&db, Some("workspace")).unwrap());
    assert_eq!(
        recording_proofs(&db)
            .unwrap()
            .get(&recording.id)
            .map(String::as_str),
        Some("verified-source")
    );
    assert!(clear_history(&db, Some("next-workspace")).unwrap());
    assert!(recording_proofs(&db).unwrap().is_empty());
}

#[test]
fn paging_is_stable_for_identical_times_and_duplicates_and_filters_are_checked() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(dir.path()).unwrap();
    for id in ["a", "b", "c"] {
        assert!(upsert(&db, entry(id, "succeeded", 1000), 1000).unwrap());
    }
    assert!(!upsert(&db, entry("a", "succeeded", 1000), 1000).unwrap());
    let page = query(
        &db,
        Query {
            limit: Some(2),
            ..Default::default()
        },
        &BTreeMap::new(),
        1000,
    )
    .unwrap();
    assert_eq!(
        page.items.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
        vec!["transcription:c", "transcription:b"]
    );
    let next = query(
        &db,
        Query {
            cursor: page.next_cursor,
            limit: Some(2),
            ..Default::default()
        },
        &BTreeMap::new(),
        1000,
    )
    .unwrap();
    assert_eq!(next.items.len(), 1);
    assert_eq!(next.items[0].id, "transcription:a");
    assert!(next.next_cursor.is_none());
    assert!(query(
        &db,
        Query {
            kind: Some("unknown".into()),
            ..Default::default()
        },
        &BTreeMap::new(),
        1000
    )
    .is_err());
    assert!(query(
        &db,
        Query {
            limit: Some(101),
            ..Default::default()
        },
        &BTreeMap::new(),
        1000
    )
    .is_err());
}
#[test]
fn ninety_day_boundary_retains_active_work_and_never_prunes_source_database() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(dir.path()).unwrap();
    for (id, state, t) in [
        ("expired", "succeeded", 999),
        ("boundary", "succeeded", 1000),
        ("active", "running", 900),
    ] {
        upsert(&db, entry(id, state, t), t).unwrap();
    }
    let page = query(&db, Query::default(), &BTreeMap::new(), RETENTION_MS + 1000).unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].id, "transcription:boundary");
    assert_eq!(
        db.query_row("SELECT count(*) FROM history WHERE active=1", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
}
#[test]
fn deleted_meetings_erase_names_and_reject_late_records_but_keep_anonymous_deletion_summary() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(dir.path()).unwrap();
    let mut e = entry("source", "succeeded", 1000);
    e.meeting_id = Some("meeting".into());
    e.target = "削除された会議名".into();
    upsert(&db, e.clone(), 1000).unwrap();
    let mut deletion = Entry::new("deletion", "operation", "会議 1件", None, "succeeded");
    deletion.observed_at = 1000;
    deletion.finished_at = Some(1000);
    upsert(&db, deletion, 1000).unwrap();
    let page = query(&db, Query::default(), &BTreeMap::new(), 1000).unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].kind, "deletion");
    e.observed_at = 1001;
    assert!(!upsert(&db, e, 1001).unwrap());
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM history WHERE target LIKE '%削除された%'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}
#[test]
fn cold_start_marks_unconfirmed_work_interrupted_and_preserves_confirmed_results() {
    let dir = tempfile::tempdir().unwrap();
    {
        let db = open(dir.path()).unwrap();
        upsert(&db, entry("active", "running", 1000), 1000).unwrap();
        upsert(&db, entry("done", "succeeded", 1000), 1000).unwrap();
    }
    let db = open(dir.path()).unwrap();
    let page = query(&db, Query::default(), &BTreeMap::new(), 1001).unwrap();
    assert_eq!(page.items.len(), 2);
    let interrupted = page
        .items
        .iter()
        .find(|e| e.id.ends_with(":active"))
        .unwrap();
    assert_eq!(interrupted.state, "interrupted");
    assert!(interrupted.finished_at.is_none());
    let mut stale = entry("done", "running", 999);
    stale.finished_at = None;
    assert!(!upsert(&db, stale, 1001).unwrap());
}

#[test]
fn recording_retry_updates_one_result_preserves_the_first_start_and_rejects_a_different_meeting() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(dir.path()).unwrap();
    let mut first = Entry::new(
        "recording_save",
        "session",
        "会議",
        Some("meeting".into()),
        "failed",
    );
    first.accepted_at = Some(10);
    first.observed_at = 100;
    first.finished_at = Some(100);
    upsert(&db, first.clone(), 100).unwrap();
    let mut retry = first.clone();
    retry.state = "queued".into();
    retry.accepted_at = Some(200);
    retry.observed_at = 200;
    upsert(&db, retry.clone(), 200).unwrap();
    retry.state = "succeeded".into();
    retry.observed_at = 300;
    retry.finished_at = Some(300);
    upsert(&db, retry.clone(), 300).unwrap();
    let rows = query(
        &db,
        Query::default(),
        &BTreeMap::from([("meeting".into(), "会議".into())]),
        300,
    )
    .unwrap()
    .items;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].accepted_at, Some(10));
    assert_eq!(rows[0].finished_at, Some(300));
    assert_eq!(rows[0].state, "succeeded");
    retry.meeting_id = Some("different".into());
    assert!(upsert(&db, retry, 300).is_err());
    assert!(!upsert(&db, first, 300).unwrap());
}
#[test]
fn new_defaults_are_used_only_when_not_saved_and_threshold_boundaries_are_inclusive() {
    use mon_storage::storage::{
        completion_preferences::CompletionPreferences, voice_preferences::VoiceMatchingPreferences,
    };
    let voice = VoiceMatchingPreferences::default();
    let completion = CompletionPreferences::default();
    assert_eq!(voice.similarity_threshold_milli, 700);
    assert_eq!(completion.similarity_threshold_milli, 700);
    assert!(voice.accepts(0.7, None, true));
    assert!(!voice.accepts(0.699, None, true));
    assert!(completion.accepts(0.7, Some(0.6), true));
    assert!(!completion.accepts(0.7, Some(0.601), true));
}
#[test]
fn stored_old_preferences_survive_reopen_instead_of_being_migrated_to_new_defaults() {
    use mon_storage::storage::{
        completion_preferences::CompletionPreferences, voice_preferences::VoiceMatchingPreferences,
        Storage,
    };
    let dir = tempfile::tempdir().unwrap();
    let store = Storage::open(dir.path().into()).unwrap();
    let mut diarization = store.diarization_preferences().unwrap().payload;
    assert_eq!(diarization.standard.cluster_threshold_milli, 1100);
    assert_eq!(diarization.high_accuracy.cluster_threshold_milli, 1100);
    diarization.standard.cluster_threshold_milli = 500;
    diarization.high_accuracy.cluster_threshold_milli = 1300;
    store.save_diarization_preferences(0, diarization).unwrap();
    store
        .save_voice_matching_preferences(
            0,
            VoiceMatchingPreferences {
                similarity_threshold_milli: 800,
                margin_threshold_milli: 100,
            },
        )
        .unwrap();
    store
        .save_speaker_completion_preferences(
            0,
            CompletionPreferences {
                similarity_threshold_milli: 800,
                margin_threshold_milli: 50,
            },
        )
        .unwrap();
    drop(store);
    let store = Storage::open(dir.path().into()).unwrap();
    assert_eq!(
        store
            .diarization_preferences()
            .unwrap()
            .payload
            .standard
            .cluster_threshold_milli,
        500
    );
    assert_eq!(
        store
            .diarization_preferences()
            .unwrap()
            .payload
            .high_accuracy
            .cluster_threshold_milli,
        1300
    );
    assert_eq!(
        store
            .voice_matching_preferences()
            .unwrap()
            .payload
            .similarity_threshold_milli,
        800
    );
    assert_eq!(
        store
            .speaker_completion_preferences()
            .unwrap()
            .payload
            .similarity_threshold_milli,
        800
    );
}
