//! Unfinished and completed deletions left behind by the version that still wrote
//! the file change time (#362). `earlier_format` makes the real write paths
//! produce those records; the current version then has to finish them.
use crate::storage::deletion::{
    audio::{operations as audio_operations, tests::Fixture as AudioFixture},
    automatic, completion,
    models::{operations as model_operations, tests::Fixture as ModelFixture},
    operations,
    operations::test_support::Fixture as MeetingFixture,
};
use crate::storage::Storage;
use crate::test_support::maintenance::DataMaintenanceLease;
use mon_native::identity::earlier_format;
use std::cell::Cell;
use std::path::Path;

const LEASE: DataMaintenanceLease = DataMaintenanceLease;
const CHANGE_TIME: &str = "\"changeSeconds\"";

#[derive(Clone, Copy, Debug)]
enum Resume {
    Startup,
    Manual,
}
const RESUMES: [Resume; 2] = [Resume::Startup, Resume::Manual];

fn text(storage: &Storage, sql: &str, params: impl rusqlite::Params) -> String {
    storage
        .connection
        .lock()
        .unwrap()
        .query_row(sql, params, |row| row.get(0))
        .unwrap()
}
const PROGRESS: &str = "SELECT progress_json FROM maintenance_operations WHERE id=?1";
fn saved_progress(storage: &Storage, operation: &str) -> String {
    text(storage, PROGRESS, [operation])
}
/// Where an interrupted deletion stops: at a reported phase, or when the saved
/// progress reaches a state.
struct Stop<'a> {
    storage: &'a Storage,
    operation: &'a str,
    at: &'a str,
    reached: Cell<bool>,
}
impl<'a> Stop<'a> {
    fn new(storage: &'a Storage, operation: &'a str, at: &'a str) -> Self {
        Self {
            storage,
            operation,
            at,
            reached: Cell::new(false),
        }
    }
    fn check(&self) -> bool {
        // The deletion checks for cancellation while it holds the connection
        // too, so never wait for it here.
        let saved = || -> String {
            self.storage
                .connection
                .try_lock()
                .ok()
                .and_then(|db| {
                    db.query_row(PROGRESS, [self.operation], |row| row.get(0))
                        .ok()
                })
                .unwrap_or_default()
        };
        let reached = self.reached.get()
            || match self.at {
                "armed" => saved().contains("\"staged\":null"),
                "staged" => saved().contains("\"staged\":{"),
                "filesRemoved" => saved().contains("\"phase\":\"audioFilesRemoved\""),
                _ => false,
            };
        self.reached.set(reached);
        reached
    }
    fn phase(&self, phase: &str) {
        if phase == self.at {
            self.reached.set(true);
        }
    }
}

fn reopen(storage: &mut Storage) {
    let root = storage.root().to_path_buf();
    let spare = tempfile::tempdir().unwrap();
    drop(std::mem::replace(
        storage,
        Storage::open(spare.path().to_owned()).unwrap(),
    ));
    *storage = Storage::open(root).unwrap();
}

/// The automatic cleanup that the app runs after it starts.
fn startup(storage: &Storage, models: Option<&Path>) -> Vec<String> {
    let mut errors = Vec::new();
    for item in operations::listing(storage).unwrap().items {
        if let Err(error) = automatic::meeting(storage, &LEASE, &item.operation_id, &|| false) {
            errors.push(error);
        }
    }
    for item in audio_operations::listing(storage).unwrap().items {
        errors.extend(item.error_message);
        if item.review_allowed {
            if let Err(error) = automatic::audio(storage, &LEASE, &item.operation_id, &|| false) {
                errors.push(error);
            }
        }
    }
    if let Some(root) = models {
        for item in model_operations::listing(storage, root).unwrap().items {
            errors.extend(item.error_message);
            if item.review_allowed {
                if let Err(error) =
                    automatic::model(storage, root, &LEASE, &item.operation_id, &|| false)
                {
                    errors.push(error);
                }
            }
        }
    }
    errors
}

// ---- meeting deletion ----

fn interrupted_meeting(f: &MeetingFixture, directory: bool, at: &str) -> String {
    let mut p = if directory {
        operations::Prepared::fresh_directory(&f.storage, &f.meeting, &|| false).unwrap()
    } else {
        f.prepared()
    };
    let preview = p.preview();
    // The rows are already deleted: only the database purge remains.
    let rows_deleted = at == "rowsDeleted";
    let stop_at = if rows_deleted {
        "deleting_database"
    } else {
        at
    };
    let stop = Stop::new(&f.storage, &preview.operation_id, stop_at);
    let result = p.execute(
        &f.storage,
        &LEASE,
        &preview.confirmation_id,
        false,
        &|| stop.check(),
        &|phase| stop.phase(phase),
    );
    assert_eq!(
        result.is_ok(),
        at == "completed",
        "{at}: {:?}",
        result.err()
    );
    if rows_deleted {
        let operation = &preview.operation_id;
        let mut receipt = completion::read(&f.storage, operation, &|| false).unwrap();
        let committed = Cell::new(false);
        assert!(completion::run_observed(
            &f.storage,
            &mut receipt,
            &|| committed.get(),
            &|phase| committed.set(committed.get() || phase == "rowsCommitted"),
        )
        .is_err());
        assert!(saved_progress(&f.storage, operation).contains("rowsDeleted"));
    }
    preview.operation_id
}
fn finish_meeting(storage: &Storage, operation: &str) -> Result<(), String> {
    let mut p = operations::Prepared::pending(storage, operation, &|| false)?;
    let preview = p.preview();
    p.execute(
        storage,
        &LEASE,
        &preview.confirmation_id,
        false,
        &|| false,
        &|_| {},
    )
    .map(|_| ())
}

fn meeting_deletions_are_finished(directory: bool) {
    for at in [
        "delete_scope_fixed",
        "armed",
        "staged",
        "deleting_database",
        "rowsDeleted",
        "completed",
    ] {
        for resume in RESUMES {
            let case = format!("{directory} {at} {resume:?}");
            let mut f = MeetingFixture::new();
            let writing = earlier_format::writing();
            let operation = interrupted_meeting(&f, directory, at);
            drop(writing);
            let recorded = text(
                &f.storage,
                "SELECT identity_json FROM maintenance_paths WHERE operation_id=?1 LIMIT 1",
                [&operation],
            );
            assert!(recorded.contains(CHANGE_TIME), "{case}: {recorded}");
            if matches!(at, "armed" | "staged") {
                let progress = saved_progress(&f.storage, &operation);
                assert!(progress.contains(CHANGE_TIME), "{case}: {progress}");
            }
            reopen(&mut f.storage);
            // An unstarted request for individual files is only kept by the
            // automatic cleanup; carrying it out needs the user.
            let kept =
                !directory && at == "delete_scope_fixed" && matches!(resume, Resume::Startup);
            match resume {
                Resume::Startup => {
                    assert_eq!(startup(&f.storage, None), Vec::<String>::new(), "{case}")
                }
                Resume::Manual => finish_meeting(&f.storage, &operation)
                    .unwrap_or_else(|error| panic!("{case}: {error}")),
            }
            assert_eq!(f.audio.exists(), kept, "{case}");
            assert_eq!(
                f.storage.get_meeting(&f.meeting).unwrap().is_some(),
                kept,
                "{case}"
            );
            f.unaffected();
            // The finished record still loads after another start. A database
            // purge resumed after a start blocks writes until the next one.
            reopen(&mut f.storage);
            assert!(!f.storage.data_write_blocked(), "{case}");
            assert_eq!(startup(&f.storage, None), Vec::<String>::new(), "{case}");
            for item in operations::listing(&f.storage).unwrap().items {
                assert_eq!(item.error_code, None, "{case}");
            }
        }
    }
}

#[test]
fn earlier_version_meeting_folder_deletions_are_finished_at_startup_and_by_hand() {
    meeting_deletions_are_finished(true);
}

#[test]
fn earlier_version_meeting_file_deletions_are_finished_at_startup_and_by_hand() {
    meeting_deletions_are_finished(false);
}

#[test]
fn earlier_version_meeting_deletion_with_a_second_review_is_finished() {
    for renewed_by_earlier in [true, false] {
        for resume in RESUMES {
            let case = format!("{renewed_by_earlier} {resume:?}");
            let mut f = MeetingFixture::new();
            let writing = earlier_format::writing();
            let operation = interrupted_meeting(&f, false, "armed");
            let writing = renewed_by_earlier.then_some(writing);
            let added = f.audio.with_file_name("added.flac");
            std::fs::write(&added, b"ADDED").unwrap();
            let mut p = operations::Prepared::pending(&f.storage, &operation, &|| false).unwrap();
            let preview = p.preview();
            p.review_remaining(&f.storage, &LEASE, &preview.confirmation_id, &|| false)
                .unwrap_or_else(|error| panic!("{case}: {error}"));
            let stop = Stop::new(&f.storage, &operation, "delete_scope_fixed");
            assert!(p
                .execute(
                    &f.storage,
                    &LEASE,
                    &p.preview().confirmation_id,
                    true,
                    &|| stop.check(),
                    &|phase| stop.phase(phase),
                )
                .is_err());
            drop(writing);
            if !renewed_by_earlier {
                // Records written now do not carry the change time over.
                let written = text(
                    &f.storage,
                    "SELECT group_concat(progress_json||target_manifest_json,'') FROM maintenance_operations WHERE id=?1 OR progress_json='{\"confirmationRecorded\":true}'",
                    [&operation],
                );
                assert!(!written.contains(CHANGE_TIME), "{case}: {written}");
            }
            reopen(&mut f.storage);
            match resume {
                Resume::Startup => {
                    assert_eq!(startup(&f.storage, None), Vec::<String>::new(), "{case}")
                }
                Resume::Manual => finish_meeting(&f.storage, &operation)
                    .unwrap_or_else(|error| panic!("{case}: {error}")),
            }
            assert!(!f.audio.exists() && !added.exists(), "{case}");
            assert!(
                f.storage.get_meeting(&f.meeting).unwrap().is_none(),
                "{case}"
            );
            f.unaffected();
        }
    }
}

/// Only the change time itself, where the earlier version wrote it, is accepted.
#[test]
fn altered_records_of_an_earlier_version_are_still_rejected() {
    let swap = |text: &str| {
        let pair = ",\"changeSeconds\":9,\"changeNanos\":9";
        text.replacen(pair, "", 1).replacen(
            ",\"modifiedSeconds\"",
            &format!("{pair},\"modifiedSeconds\""),
            1,
        )
    };
    let alterations: [(&str, &dyn Fn(&str) -> String); 6] = [
        ("unknown field", &|text: &str| {
            text.replacen("\"changeNanos\"", "\"changedAt\"", 1)
        }),
        ("type", &|text: &str| {
            text.replacen("\"changeSeconds\":9", "\"changeSeconds\":\"9\"", 1)
        }),
        ("null", &|text: &str| {
            text.replacen("\"changeSeconds\":9", "\"changeSeconds\":null", 1)
        }),
        ("position", &swap),
        ("one of the two", &|text: &str| {
            text.replacen(",\"changeNanos\":9", "", 1)
        }),
        ("range", &|text: &str| {
            text.replacen("\"changeNanos\":9", "\"changeNanos\":1000000000", 1)
        }),
    ];
    for (name, alter) in alterations {
        let mut f = MeetingFixture::new();
        let writing = earlier_format::writing();
        let operation = interrupted_meeting(&f, true, "armed");
        drop(writing);
        let saved = saved_progress(&f.storage, &operation);
        let altered = alter(&saved);
        assert_ne!(saved, altered, "{name}");
        // The app holds an exclusive lock: edit the database while it is closed.
        let root = f.storage.root().to_path_buf();
        let spare = tempfile::tempdir().unwrap();
        drop(std::mem::replace(
            &mut f.storage,
            Storage::open(spare.path().to_owned()).unwrap(),
        ));
        rusqlite::Connection::open(root.join("meetings.sqlite3"))
            .unwrap()
            .execute(
                "UPDATE maintenance_operations SET progress_json=?2 WHERE id=?1",
                [&operation, &altered],
            )
            .unwrap();
        f.storage = Storage::open(root).unwrap();
        assert_ne!(startup(&f.storage, None), Vec::<String>::new(), "{name}");
        assert!(finish_meeting(&f.storage, &operation).is_err(), "{name}");
        assert!(f.audio.exists(), "{name}");
        assert!(
            f.storage.get_meeting(&f.meeting).unwrap().is_some(),
            "{name}"
        );
    }
}

// ---- meeting deletion across the schema 45 migration (#363) ----

/// The analysis flow that an earlier version stopped after speaker separation
/// failed. The deletion record verifies this row as it was at consent.
fn stopped_flow(f: &MeetingFixture) {
    let db = f.storage.connection.lock().unwrap();
    let jobs = [("transcription", "succeeded", 5), ("diarization", "failed", 3)].map(
        |(kind, state, version)| {
            let id = uuid::Uuid::new_v4().to_string();
            let parameters = format!(r#"{{"schemaVersion":{version},"mode":"whisperWholeInput"}}"#);
            db.execute(
                "INSERT INTO processing_jobs(id,meeting_id,kind,state,operation_id,input_hash,profile_snapshot_json,parameters_json,spec_hash,attempt,completed_units,created_at,updated_at) VALUES(?1,?2,?3,?4,?1,?5,'{}',?6,?5,1,0,0,0)",
                rusqlite::params![id, f.meeting, kind, state, "a".repeat(64), parameters],
            )
            .unwrap();
            id
        },
    );
    let plan = r#"{"whisper":{},"sherpa":{}}"#;
    db.execute(
        "INSERT INTO analysis_flows(id,meeting_id,stage,plan_json,plan_hash,transcription_job_id,diarization_job_id,error_message,created_at,updated_at) VALUES(?1,?2,'attention',?3,?4,?5,?6,'earlier guidance',0,0)",
        rusqlite::params![
            uuid::Uuid::new_v4().to_string(),
            f.meeting,
            plan,
            mon_core::hash::sha256_hex(plan.as_bytes()),
            jobs[0],
            jobs[1]
        ],
    )
    .unwrap();
}
fn flow_row(storage: &Storage, meeting: &str) -> Option<String> {
    use rusqlite::OptionalExtension;
    storage
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT json_array(id,meeting_id,stage,plan_json,plan_hash,transcription_job_id,diarization_job_id,error_message,lock_version,created_at,updated_at) FROM analysis_flows WHERE meeting_id=?1",
            [meeting],
            |row| row.get(0),
        )
        .optional()
        .unwrap()
}
/// Closes the database, gives it the earlier version's schema 44 definition
/// without touching any row, and starts the current version on it.
fn update_from_schema_44(storage: &mut Storage) {
    use crate::storage::{current_schema, revert_to_schema_46, schema_44, schema_45};
    let root = storage.root().to_path_buf();
    let spare = tempfile::tempdir().unwrap();
    drop(std::mem::replace(
        storage,
        Storage::open(spare.path().to_owned()).unwrap(),
    ));
    {
        let db = rusqlite::Connection::open(root.join("meetings.sqlite3")).unwrap();
        let layout = current_schema::current_layout(&db).unwrap();
        revert_to_schema_46(&db);
        db.execute_batch("PRAGMA legacy_alter_table=ON").unwrap();
        schema_45::replace_flow_table(&db, &schema_44::current_sql(layout), layout).unwrap();
        db.execute(
            "UPDATE schema_migrations SET version=?1,checksum=?2",
            rusqlite::params![
                schema_44::SCHEMA_VERSION as i64,
                schema_44::checksum_for(layout)
            ],
        )
        .unwrap();
        schema_44::verify_44(&db).unwrap();
    }
    *storage = Storage::open(root).unwrap();
    current_schema::current_layout(&storage.connection.lock().unwrap()).unwrap();
}

/// Interrupted while the database still had the schema 44 definition, with the
/// change time (the version before #362) or without it (the one after).
fn schema_44_meeting_deletions_are_finished(directory: bool, change_time: bool) {
    for at in [
        "delete_scope_fixed",
        "armed",
        "staged",
        "deleting_database",
        "rowsDeleted",
        "completed",
    ] {
        for resume in RESUMES {
            let case = format!("{directory} {change_time} {at} {resume:?}");
            let mut f = MeetingFixture::new();
            stopped_flow(&f);
            let writing = change_time.then(earlier_format::writing);
            let operation = interrupted_meeting(&f, directory, at);
            drop(writing);
            let recorded = text(
                &f.storage,
                "SELECT identity_json FROM maintenance_paths WHERE operation_id=?1 LIMIT 1",
                [&operation],
            );
            assert_eq!(recorded.contains(CHANGE_TIME), change_time, "{case}");
            let consented = flow_row(&f.storage, &f.meeting);
            update_from_schema_44(&mut f.storage);
            // The migration keeps the row, and the analysis worker cannot
            // take the meeting while its deletion is unfinished.
            assert_eq!(flow_row(&f.storage, &f.meeting), consented, "{case}");
            if !matches!(at, "rowsDeleted" | "completed") {
                assert!(consented.is_some(), "{case}");
                assert!(
                    f.storage
                        .begin_meeting_work(&f.meeting, "job", None)
                        .is_err(),
                    "{case}"
                );
            }
            let kept =
                !directory && at == "delete_scope_fixed" && matches!(resume, Resume::Startup);
            match resume {
                Resume::Startup => {
                    assert_eq!(startup(&f.storage, None), Vec::<String>::new(), "{case}")
                }
                Resume::Manual => finish_meeting(&f.storage, &operation)
                    .unwrap_or_else(|error| panic!("{case}: {error}")),
            }
            assert_eq!(f.audio.exists(), kept, "{case}");
            assert_eq!(
                f.storage.get_meeting(&f.meeting).unwrap().is_some(),
                kept,
                "{case}"
            );
            f.unaffected();
            reopen(&mut f.storage);
            assert!(!f.storage.data_write_blocked(), "{case}");
            assert_eq!(startup(&f.storage, None), Vec::<String>::new(), "{case}");
            // An unstarted request that was kept leaves the meeting usable;
            // a finished deletion removes its flow with it.
            assert_eq!(
                flow_row(&f.storage, &f.meeting),
                kept.then(|| consented.clone()).flatten(),
                "{case}"
            );
            assert_eq!(
                f.storage
                    .begin_meeting_work(&f.meeting, "job", None)
                    .is_ok(),
                kept,
                "{case}"
            );
        }
    }
}

#[test]
fn schema_44_meeting_folder_deletions_are_finished_after_the_update() {
    schema_44_meeting_deletions_are_finished(true, false);
}

#[test]
fn schema_44_meeting_file_deletions_are_finished_after_the_update() {
    schema_44_meeting_deletions_are_finished(false, false);
}

#[test]
fn schema_44_meeting_folder_deletions_with_change_time_are_finished_after_the_update() {
    schema_44_meeting_deletions_are_finished(true, true);
}

#[test]
fn schema_44_meeting_file_deletions_with_change_time_are_finished_after_the_update() {
    schema_44_meeting_deletions_are_finished(false, true);
}

// ---- audio-only deletion ----

fn interrupted_audio(f: &AudioFixture, at: &str) -> String {
    let mut p =
        audio_operations::Prepared::fresh(&f.storage, &f.meeting, &LEASE, &|| false).unwrap();
    let preview = p.preview();
    let stop = Stop::new(&f.storage, &preview.operation_id, at);
    let result = p.execute(
        &f.storage,
        &LEASE,
        &preview.confirmation_id,
        false,
        &|| stop.check(),
        &|phase| stop.phase(phase),
    );
    assert_eq!(
        result.is_ok(),
        at == "completed",
        "{at}: {:?}",
        result.err()
    );
    preview.operation_id
}
fn finish_audio(storage: &Storage, operation: &str, include: bool) -> Result<(), String> {
    let mut p = audio_operations::Prepared::pending(storage, operation, &LEASE, &|| false)?;
    let preview = p.preview();
    p.execute(
        storage,
        &LEASE,
        &preview.confirmation_id,
        include,
        &|| false,
        &|_| {},
    )
    .map(|_| ())
}

#[test]
fn earlier_version_audio_deletions_are_finished_at_startup_and_by_hand() {
    for at in [
        "audio_delete_scope_fixed",
        "armed",
        "staged",
        "filesRemoved",
        "completed",
    ] {
        for resume in RESUMES {
            let case = format!("{at} {resume:?}");
            let f = AudioFixture::new();
            let writing = earlier_format::writing();
            let operation = interrupted_audio(&f, at);
            drop(writing);
            if matches!(at, "armed" | "staged") {
                let progress = saved_progress(&f.storage, &operation);
                assert!(progress.contains(CHANGE_TIME), "{case}: {progress}");
            }
            let f = f.reopen();
            let kept = at == "audio_delete_scope_fixed" && matches!(resume, Resume::Startup);
            match resume {
                Resume::Startup => {
                    assert_eq!(startup(&f.storage, None), Vec::<String>::new(), "{case}")
                }
                Resume::Manual => finish_audio(&f.storage, &operation, false)
                    .unwrap_or_else(|error| panic!("{case}: {error}")),
            }
            assert_eq!(f.path.exists(), kept, "{case}");
            let f = f.reopen();
            assert_eq!(startup(&f.storage, None), Vec::<String>::new(), "{case}");
            assert!(audio_operations::listing(&f.storage)
                .unwrap()
                .items
                .is_empty());
        }
    }
}

#[test]
fn earlier_version_audio_deletion_with_a_second_review_is_finished() {
    for renewed_by_earlier in [true, false] {
        for resume in RESUMES {
            let case = format!("{renewed_by_earlier} {resume:?}");
            let f = AudioFixture::new();
            let writing = earlier_format::writing();
            let operation = interrupted_audio(&f, "armed");
            let writing = renewed_by_earlier.then_some(writing);
            let added = f.unregistered_audio();
            let mut p =
                audio_operations::Prepared::pending(&f.storage, &operation, &LEASE, &|| false)
                    .unwrap_or_else(|error| panic!("{case}: {error}"));
            let preview = p.preview();
            p.review_remaining(&f.storage, &LEASE, &preview.confirmation_id, &|| false)
                .unwrap_or_else(|error| panic!("{case}: {error}"));
            let stop = Stop::new(&f.storage, &operation, "audio_delete_scope_fixed");
            assert!(p
                .execute(
                    &f.storage,
                    &LEASE,
                    &p.preview().confirmation_id,
                    true,
                    &|| stop.check(),
                    &|phase| stop.phase(phase),
                )
                .is_err());
            drop(writing);
            if !renewed_by_earlier {
                let written = text(
                    &f.storage,
                    "SELECT group_concat(progress_json||target_manifest_json,'') FROM maintenance_operations WHERE kind='delete_assets'",
                    [],
                );
                assert!(!written.contains(CHANGE_TIME), "{case}: {written}");
            }
            let f = f.reopen();
            match resume {
                Resume::Startup => {
                    assert_eq!(startup(&f.storage, None), Vec::<String>::new(), "{case}")
                }
                Resume::Manual => finish_audio(&f.storage, &operation, false)
                    .unwrap_or_else(|error| panic!("{case}: {error}")),
            }
            assert!(!f.path.exists() && !added.exists(), "{case}");
        }
    }
}

#[test]
fn audio_found_again_after_an_earlier_version_deletion_can_be_deleted() {
    for reviewed_by_earlier in [false, true] {
        let f = AudioFixture::new();
        let writing = earlier_format::writing();
        let operation = interrupted_audio(&f, "completed");
        let writing = reviewed_by_earlier.then_some(writing);
        std::fs::write(&f.path, b"FOUND AGAIN").unwrap();
        let mut p = audio_operations::Prepared::pending(&f.storage, &operation, &LEASE, &|| false)
            .unwrap_or_else(|error| panic!("{reviewed_by_earlier}: {error}"));
        p.review_remaining(&f.storage, &LEASE, &p.preview().confirmation_id, &|| false)
            .unwrap_or_else(|error| panic!("{reviewed_by_earlier}: {error}"));
        let next = p.preview().operation_id;
        let stop = Stop::new(&f.storage, &next, "audio_delete_scope_fixed");
        assert!(p
            .execute(
                &f.storage,
                &LEASE,
                &p.preview().confirmation_id,
                true,
                &|| stop.check(),
                &|phase| stop.phase(phase),
            )
            .is_err());
        drop(writing);
        let f = f.reopen();
        finish_audio(&f.storage, &next, false)
            .unwrap_or_else(|error| panic!("{reviewed_by_earlier}: {error}"));
        assert!(!f.path.exists(), "{reviewed_by_earlier}");
        assert_eq!(startup(&f.storage, None), Vec::<String>::new());
    }
}

/// Deleting the meeting takes over its earlier audio deletion history.
#[test]
fn earlier_version_audio_history_survives_an_interrupted_meeting_deletion() {
    let f = AudioFixture::new();
    let writing = earlier_format::writing();
    interrupted_audio(&f, "completed");
    let mut p = operations::Prepared::fresh_directory(&f.storage, &f.meeting, &|| false).unwrap();
    let preview = p.preview();
    let stop = Stop::new(&f.storage, &preview.operation_id, "deleting_database");
    assert!(p
        .execute(
            &f.storage,
            &LEASE,
            &preview.confirmation_id,
            false,
            &|| stop.check(),
            &|phase| stop.phase(phase),
        )
        .is_err());
    drop(writing);
    let f = f.reopen();
    assert_eq!(startup(&f.storage, None), Vec::<String>::new());
    assert!(f.storage.get_meeting(&f.meeting).unwrap().is_none());
    let f = f.reopen();
    assert_eq!(startup(&f.storage, None), Vec::<String>::new());
    assert!(!f.storage.data_write_blocked());
}

/// Resumes `operation` after the update and stops once the progress was rewritten.
fn rewritten_progress(
    storage: &Storage,
    operation: &str,
    execute: impl FnOnce(&Stop<'_>),
) -> String {
    let stop = Stop::new(storage, operation, "staged");
    execute(&stop);
    assert!(stop.reached.get());
    saved_progress(storage, operation)
}

#[test]
fn progress_rewritten_after_the_update_does_not_carry_the_change_time() {
    // Meeting folder
    let mut f = MeetingFixture::new();
    let writing = earlier_format::writing();
    let operation = interrupted_meeting(&f, true, "armed");
    drop(writing);
    reopen(&mut f.storage);
    let progress = rewritten_progress(&f.storage, &operation, |stop| {
        let mut p = operations::Prepared::pending(&f.storage, &operation, &|| false).unwrap();
        let preview = p.preview();
        assert!(p
            .execute(
                &f.storage,
                &LEASE,
                &preview.confirmation_id,
                false,
                &|| stop.check(),
                &|_| {},
            )
            .is_err());
    });
    assert!(!progress.contains(CHANGE_TIME), "{progress}");
    finish_meeting(&f.storage, &operation).unwrap();

    // Audio only
    let f = AudioFixture::new();
    let writing = earlier_format::writing();
    let operation = interrupted_audio(&f, "armed");
    drop(writing);
    let f = f.reopen();
    let progress = rewritten_progress(&f.storage, &operation, |stop| {
        let mut p =
            audio_operations::Prepared::pending(&f.storage, &operation, &LEASE, &|| false).unwrap();
        let preview = p.preview();
        assert!(p
            .execute(
                &f.storage,
                &LEASE,
                &preview.confirmation_id,
                false,
                &|| stop.check(),
                &|_| {},
            )
            .is_err());
    });
    assert!(!progress.contains(CHANGE_TIME), "{progress}");
    finish_audio(&f.storage, &operation, false).unwrap();

    // Model folder
    let mut f = ModelFixture::new();
    let writing = earlier_format::writing();
    let operation = interrupted_model(&f, true, "armed");
    drop(writing);
    reopen(&mut f.storage);
    let progress = rewritten_progress(&f.storage, &operation, |stop| {
        let mut p =
            model_operations::Prepared::pending(&f.storage, &f.root, &operation, &LEASE, &|| false)
                .unwrap();
        let preview = p.preview();
        assert!(p
            .execute(
                &f.storage,
                &LEASE,
                &preview.confirmation_id,
                false,
                &|| stop.check(),
                &|_| {},
            )
            .is_err());
    });
    assert!(!progress.contains(CHANGE_TIME), "{progress}");
    finish_model(&f, &operation, false).unwrap();
}

// ---- model deletion ----

fn interrupted_model(f: &ModelFixture, directory: bool, at: &str) -> String {
    let prepare = if directory {
        model_operations::Prepared::fresh_directory
    } else {
        model_operations::Prepared::fresh
    };
    let mut p = prepare(&f.storage, &f.root, &f.package, &f.review, &LEASE, &|| {
        false
    })
    .unwrap();
    let preview = p.preview();
    let stop = Stop::new(&f.storage, &preview.operation_id, at);
    let result = p.execute(
        &f.storage,
        &LEASE,
        &preview.confirmation_id,
        false,
        &|| stop.check(),
        &|phase| stop.phase(phase),
    );
    assert_eq!(
        result.is_ok(),
        at == "completed",
        "{at}: {:?}",
        result.err()
    );
    preview.operation_id
}
fn finish_model(f: &ModelFixture, operation: &str, include: bool) -> Result<(), String> {
    let mut p =
        model_operations::Prepared::pending(&f.storage, &f.root, operation, &LEASE, &|| false)?;
    let preview = p.preview();
    p.execute(
        &f.storage,
        &LEASE,
        &preview.confirmation_id,
        include,
        &|| false,
        &|_| {},
    )
    .map(|_| ())
}

fn model_deletions_are_finished(directory: bool) {
    for at in ["model_delete_scope_fixed", "armed", "staged", "completed"] {
        for resume in RESUMES {
            let case = format!("{directory} {at} {resume:?}");
            let mut f = ModelFixture::new();
            let writing = earlier_format::writing();
            let operation = interrupted_model(&f, directory, at);
            drop(writing);
            if matches!(at, "armed" | "staged") {
                let progress = saved_progress(&f.storage, &operation);
                assert!(progress.contains(CHANGE_TIME), "{case}: {progress}");
            }
            reopen(&mut f.storage);
            let kept =
                !directory && at == "model_delete_scope_fixed" && matches!(resume, Resume::Startup);
            match resume {
                Resume::Startup => assert_eq!(
                    startup(&f.storage, Some(&f.root)),
                    Vec::<String>::new(),
                    "{case}"
                ),
                Resume::Manual => finish_model(&f, &operation, false)
                    .unwrap_or_else(|error| panic!("{case}: {error}")),
            }
            assert_eq!(f.root.join(&f.package).join("cli").exists(), kept, "{case}");
            reopen(&mut f.storage);
            assert_eq!(
                startup(&f.storage, Some(&f.root)),
                Vec::<String>::new(),
                "{case}"
            );
        }
    }
}

#[test]
fn earlier_version_model_folder_deletions_are_finished_at_startup_and_by_hand() {
    model_deletions_are_finished(true);
}

#[test]
fn earlier_version_model_file_deletions_are_finished_at_startup_and_by_hand() {
    model_deletions_are_finished(false);
}

#[test]
fn earlier_version_model_deletion_with_a_second_review_is_finished() {
    for renewed_by_earlier in [true, false] {
        for resume in RESUMES {
            let case = format!("{renewed_by_earlier} {resume:?}");
            let mut f = ModelFixture::new();
            let writing = earlier_format::writing();
            let operation = interrupted_model(&f, false, "armed");
            let writing = renewed_by_earlier.then_some(writing);
            let added = f.root.join(&f.package).join("added");
            std::fs::write(&added, b"ADDED").unwrap();
            let mut p = model_operations::Prepared::pending(
                &f.storage,
                &f.root,
                &operation,
                &LEASE,
                &|| false,
            )
            .unwrap_or_else(|error| panic!("{case}: {error}"));
            p.review_remaining(&f.storage, &LEASE, &p.preview().confirmation_id, &|| false)
                .unwrap_or_else(|error| panic!("{case}: {error}"));
            let stop = Stop::new(&f.storage, &operation, "model_delete_scope_fixed");
            assert!(p
                .execute(
                    &f.storage,
                    &LEASE,
                    &p.preview().confirmation_id,
                    true,
                    &|| stop.check(),
                    &|phase| stop.phase(phase),
                )
                .is_err());
            drop(writing);
            if !renewed_by_earlier {
                let written = text(
                    &f.storage,
                    "SELECT group_concat(progress_json||target_manifest_json,'') FROM maintenance_operations WHERE kind='delete_assets'",
                    [],
                );
                assert!(!written.contains(CHANGE_TIME), "{case}: {written}");
            }
            reopen(&mut f.storage);
            match resume {
                Resume::Startup => assert_eq!(
                    startup(&f.storage, Some(&f.root)),
                    Vec::<String>::new(),
                    "{case}"
                ),
                Resume::Manual => finish_model(&f, &operation, false)
                    .unwrap_or_else(|error| panic!("{case}: {error}")),
            }
            assert!(!f.root.join(&f.package).exists(), "{case}");
        }
    }
}
