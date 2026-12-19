use super::*;
use crate::storage::speaker_completion::Plan;

pub const COMPLETION: u32 = crate::current_formats::COMPLETION;

pub fn intent_for_meeting(storage: &Storage, meeting: &str) -> Intent {
    let db = storage.connection.lock().unwrap();
    read(&db, &intent_id(&db, meeting)).unwrap()
}

fn intent_id(db: &Connection, meeting: &str) -> String {
    db.query_row(
        "SELECT id FROM post_analysis_intents WHERE meeting_id=?1",
        [meeting],
        |row| row.get(0),
    )
    .unwrap()
}

pub fn replace_intent_spec(storage: &Storage, id: &str) -> rusqlite::Result<usize> {
    storage.connection.lock().unwrap().execute(
        "UPDATE post_analysis_intents SET spec_json='{}' WHERE id=?1",
        [id],
    )
}

pub fn update_intent_phase_by_id(storage: &Storage, id: &str, phase: &str) {
    storage
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE post_analysis_intents SET phase=?2 WHERE id=?1",
            params![id, phase],
        )
        .unwrap();
}

pub fn analysis_hash(storage: &Storage, analysis: &str) -> String {
    storage
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT content_hash FROM analysis_revisions WHERE id=?1",
            [analysis],
            |row| row.get(0),
        )
        .unwrap()
}

pub fn enqueue_and_ack(storage: &Storage, intent: &Intent, spec: &JobSpec, commit: bool) {
    let mut db = storage.connection.lock().unwrap();
    let tx = db.transaction().unwrap();
    let job = jobs::enqueue_in_transaction(&tx, spec).unwrap();
    intent.enqueued(&tx, &job.id, true).unwrap();
    if commit {
        tx.commit().unwrap();
    }
}

pub fn jobs_for_operation(storage: &Storage, operation: &str) -> u32 {
    storage
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT count(*) FROM processing_jobs WHERE operation_id=?1",
            [operation],
            |row| row.get(0),
        )
        .unwrap()
}

pub fn validate_intents(storage: &Storage) -> Result<(), String> {
    validate(&storage.connection.lock().unwrap())
}

pub fn intent_count(storage: &Storage) -> i64 {
    storage
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT count(*) FROM post_analysis_intents", [], |row| {
            row.get(0)
        })
        .unwrap()
}

pub fn job_count(storage: &Storage) -> i64 {
    storage
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT count(*) FROM processing_jobs", [], |row| row.get(0))
        .unwrap()
}

pub fn mark_matching_pending(storage: &Storage, meeting: &str) {
    storage
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE post_analysis_intents SET phase='matching_pending' WHERE meeting_id=?1",
            [meeting],
        )
        .unwrap();
}

pub fn intent_phase(storage: &Storage, meeting: &str) -> String {
    storage
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT phase FROM post_analysis_intents WHERE meeting_id=?1",
            [meeting],
            |row| row.get(0),
        )
        .unwrap()
}

pub fn meeting_intent_count(storage: &Storage, meeting: &str) -> u32 {
    storage
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT count(*) FROM post_analysis_intents WHERE meeting_id=?1",
            [meeting],
            |row| row.get(0),
        )
        .unwrap()
}

pub fn record_execution_intent(
    storage: &Storage,
    meeting: &str,
    analysis: Option<&str>,
    plan: &Plan,
    spec: Option<&mut JobSpec>,
) -> Intent {
    let mut db = storage.connection.lock().unwrap();
    let tx = db.transaction().unwrap();
    let current;
    let analysis = match analysis {
        Some(analysis) => analysis,
        None => {
            current = voice::working(&tx, meeting).unwrap().0.id;
            &current
        }
    };
    record_fixed(
        &tx,
        meeting,
        analysis,
        true,
        Ok(Execution {
            engine: plan.engine.clone(),
            extractor: plan.extractor.clone(),
            managed: None,
            runtime: plan.resident_runtime.clone(),
        }),
    )
    .unwrap();
    let intent = read(&tx, &intent_id(&tx, meeting)).unwrap();
    if let Some(spec) = spec {
        spec.operation_id = intent.completion_operation_id.clone();
        let job = jobs::enqueue_in_transaction(&tx, spec).unwrap();
        intent.enqueued(&tx, &job.id, true).unwrap();
    }
    tx.commit().unwrap();
    intent
}

pub fn enqueue_completion_intent(
    storage: &Storage,
    intent: &Intent,
) -> Result<Option<JobSnapshot>, String> {
    storage.enqueue_completion_intent(intent)
}

pub fn delete_intents(storage: &Storage, meeting: &str) {
    storage
        .connection
        .lock()
        .unwrap()
        .execute(
            "DELETE FROM post_analysis_intents WHERE meeting_id=?1",
            [meeting],
        )
        .unwrap();
}

pub fn advance_followup(storage: &Storage, intent: &Intent) -> Result<(), String> {
    storage.advance_followup(intent)
}

/// 実行中の補完のジョブを、公開の経路を通さずに成功にする。通知の読み取りだけを確かめるために使う。
pub fn mark_job_succeeded(storage: &Storage, job: &str) {
    storage
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE processing_jobs SET state='succeeded' WHERE id=?1 AND state='running'",
            [job],
        )
        .unwrap();
}
