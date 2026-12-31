//! The saved states that mean work is going on, and the SQL lists of job kinds
//! and states.
use mon_contracts::JobState;
use rusqlite::Connection;

pub(in crate::storage) const RECORDING_ACTIVE: &str = "'preparing','recording','stopping'";
pub(in crate::storage) const IMPORT_ACTIVE: &str = "'copying','converting'";

/// The values of an SQL `IN (...)` list: those of `all` that `keep` accepts.
pub(in crate::storage) fn sql_list<T: Copy + std::fmt::Display>(
    all: &[T],
    keep: impl Fn(T) -> bool,
) -> String {
    all.iter()
        .copied()
        .filter(|value| keep(*value))
        .map(|value| format!("'{value}'"))
        .collect::<Vec<_>>()
        .join(",")
}

/// Jobs that a worker runs or has yet to stop.
pub(in crate::storage) fn executing_jobs() -> String {
    sql_list(JobState::ALL, JobState::executing)
}

/// Jobs that are queued, running or can resume.
pub(in crate::storage) fn unfinished_jobs() -> String {
    sql_list(JobState::ALL, |state| !state.ended())
}

/// Whether any saved state says that work is going on. `model_work` names the
/// table whose `preparing` rows are model work.
pub(in crate::storage) fn work_in_progress(
    db: &Connection,
    model_work: &str,
) -> Result<bool, String> {
    let jobs = executing_jobs();
    db.query_row(
        &format!(
            "SELECT EXISTS(SELECT 1 FROM processing_jobs WHERE state IN ({jobs}))
             OR EXISTS(SELECT 1 FROM recording_sessions WHERE state IN ({RECORDING_ACTIVE}))
             OR EXISTS(SELECT 1 FROM audio_imports WHERE state IN ({IMPORT_ACTIVE}))
             OR EXISTS(SELECT 1 FROM export_records WHERE state='writing')
             OR EXISTS(SELECT 1 FROM audio_tracks WHERE state='writing')
             OR EXISTS(SELECT 1 FROM analysis_revisions WHERE publication_state='building')
             OR EXISTS(SELECT 1 FROM {model_work} WHERE state='preparing')"
        ),
        [],
        |r| r.get(0),
    )
    .map_err(|e| e.to_string())
}
