//! Which saved states say that work is going on.
use super::{stopped, stopped_for_model_consent};
use rusqlite::Connection;

const TABLES: &[(&str, &str, &[&str])] = &[
    ("processing_jobs", "state", &["running", "pausing"]),
    (
        "recording_sessions",
        "state",
        &["preparing", "recording", "stopping"],
    ),
    ("audio_imports", "state", &["copying", "converting"]),
    ("export_records", "state", &["writing"]),
    ("audio_tracks", "state", &["writing"]),
    ("analysis_revisions", "publication_state", &["building"]),
    ("model_packages", "state", &["preparing"]),
    ("model_compatibility_checks", "state", &["preparing"]),
];
const IDLE: &[&str] = &[
    "queued",
    "paused",
    "interrupted",
    "succeeded",
    "failed",
    "cancelled",
    "ready",
    "saved",
    "committed",
];

#[test]
fn only_the_working_states_of_each_table_stop_a_deletion() {
    let db = Connection::open_in_memory().unwrap();
    for (table, column, _) in TABLES {
        db.execute_batch(&format!("CREATE TABLE {table}({column} TEXT)"))
            .unwrap();
    }
    stopped(&db).unwrap();
    stopped_for_model_consent(&db).unwrap();
    for (table, column, working) in TABLES {
        for state in working.iter().chain(IDLE) {
            db.execute(
                &format!("INSERT INTO {table}({column}) VALUES(?1)"),
                [state],
            )
            .unwrap();
            let busy = working.contains(state);
            // A model deletion replaces the placements themselves, but no
            // other work may run while it checks them.
            assert_eq!(
                stopped(&db).is_err(),
                busy && *table != "model_compatibility_checks",
                "{table} {state}"
            );
            assert_eq!(
                stopped_for_model_consent(&db).is_err(),
                busy && *table != "model_packages",
                "{table} {state}"
            );
            db.execute(&format!("DELETE FROM {table}"), []).unwrap();
        }
    }
}
