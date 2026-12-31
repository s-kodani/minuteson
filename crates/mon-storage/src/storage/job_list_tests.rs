//! Which saved jobs each list shows, for every kind and state. The lists are built
//! from the job types, so this fixes what a saved row must keep doing.
use super::*;
use mon_contracts::{JobKind, JobState};

/// Replaces every job with one of `kind` and `state` and a newer finished one of
/// the same meeting, so that the first is not shown only for being the latest.
/// Only one job can be running at a time, so each combination has its own turn.
fn seed(storage: &Storage, meeting: &str, kind: JobKind, state: JobState) {
    let mut parameters = serde_json::json!(kind.format());
    for key in kind.parameter_path().iter().rev() {
        parameters = serde_json::json!({ *key: parameters });
    }
    let db = storage.connection.lock().unwrap();
    db.execute("DELETE FROM processing_jobs", []).unwrap();
    for (id, state, created) in [("older", state, 1), ("newer", JobState::Succeeded, 2)] {
        db.execute(
            "INSERT INTO processing_jobs(id,meeting_id,kind,state,operation_id,input_hash,profile_snapshot_json,parameters_json,spec_hash,created_at,updated_at) VALUES(?1,?2,?3,?4,?1,?5,'{}',?6,?5,?7,?7)",
            params![id, meeting, kind.as_str(), state.as_str(), "a".repeat(64), parameters.to_string(), created],
        )
        .unwrap();
    }
}

#[test]
fn every_kind_is_listed_and_ended_jobs_leave_the_lists() {
    let directory = tempfile::tempdir().unwrap();
    let storage = Storage::open(directory.path().into()).unwrap();
    let meeting = storage.create_meeting("種類と状態").unwrap().id;
    let history = |cutoff| -> Vec<job_history::Entry> {
        storage
            .history_source_records(cutoff)
            .unwrap()
            .into_iter()
            .filter(|entry| entry.id.ends_with(":older"))
            .collect()
    };
    for kind in JobKind::ALL.iter().copied() {
        for state in JobState::ALL.iter().copied() {
            seed(&storage, &meeting, kind, state);

            // A job that has not ended is notified even when a newer one exists.
            let unfinished = matches!(
                state,
                JobState::Queued
                    | JobState::Running
                    | JobState::Pausing
                    | JobState::Paused
                    | JobState::Interrupted
            );
            let shown: Vec<_> = storage
                .notification_jobs(&[])
                .unwrap()
                .into_iter()
                .map(|job| job.job.id)
                .collect();
            assert!(shown.iter().any(|id| id == "newer"), "{kind} {state}");
            assert_eq!(
                shown.iter().any(|id| id == "older"),
                unfinished,
                "{kind} {state}"
            );

            let [entry] = &history(0)[..] else {
                panic!("{kind} {state} is not in the history");
            };
            assert_eq!(
                (entry.kind.as_str(), entry.state.as_str()),
                (kind.as_str(), state.as_str())
            );
            // The history keeps jobs from before its cutoff only while they are
            // still going.
            let going = matches!(
                state,
                JobState::Queued | JobState::Running | JobState::Pausing | JobState::Paused
            );
            assert_eq!(!history(i64::MAX).is_empty(), going, "{kind} {state}");
        }
    }
}
