use crate::storage::Storage;
use mon_native::file_verification::Fingerprint;
use mon_test_worker::Step;
use rusqlite::{params, OptionalExtension};
use std::path::Path;

pub use super::transcription::pending_fixture;
pub use crate::storage::revisions::CommittedAnalysis;

pub fn extraction_fixture(root: &Path) -> Fingerprint {
    // The product looks for this exact name next to the engine during tests.
    mon_test_worker::install_at(
        &root.join("test-embedding-helper"),
        &[Step::Stdout {
            text: concat!(
                r#"{"schemaVersion": 1, "engine": "sherpa-onnx", "engineVersion": "1.13.8", "sampleRate": 16000, "#,
                r#""firstFrame": {arg:--first-frame}, "endFrame": {arg:--end-frame}, "dimension": 2, "#,
                r#""status": "ready", "reason": null, "vectorBits": ["3f800000", "00000000"]}"#,
                "\n"
            )
            .into(),
        }],
    );
    let library = root.join("libsherpa-onnx-c-api.dylib");
    std::fs::write(&library, b"test-only extraction library identity").unwrap();
    Fingerprint::capture(&library, &|| false).unwrap()
}

pub fn copy_system_track(storage: &Storage, asset: &str) {
    let db = storage.connection.lock().unwrap();
    db.execute("INSERT INTO audio_tracks (id,meeting_id,session_id,kind,format,sample_rate,channels,state,created_at,updated_at) SELECT 'system-track',meeting_id,session_id,'system',format,sample_rate,channels,state,created_at,updated_at FROM audio_tracks WHERE id='track'",[]).unwrap();
    db.execute("INSERT INTO audio_chunks (id,meeting_id,track_id,file_asset_id,sequence,start_us,end_us,frame_count,sample_rate,channels,state,created_at) SELECT 'system-chunk',meeting_id,'system-track',?1,sequence,start_us,end_us,frame_count,sample_rate,channels,state,created_at FROM audio_chunks WHERE id='chunk'",[asset]).unwrap();
}

pub fn publish_single_wav(storage: &Storage, meeting: &str) -> Result<(), String> {
    storage.publish_single_wav(meeting, &|| false, &|_, _| {})
}

pub fn preserved_confidence_count(storage: &Storage, analysis: &str, original: &str) -> i64 {
    storage.connection.lock().unwrap().query_row(
        "SELECT COUNT(*) FROM utterances u JOIN utterances old ON old.lineage_id=u.lineage_id WHERE u.analysis_revision_id=?1 AND old.analysis_revision_id=?2 AND u.confidence IS old.confidence",
        params![analysis, original], |row| row.get(0),
    ).unwrap()
}

pub fn segment_count(storage: &Storage, analysis: &str) -> i64 {
    storage
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM speaker_segments WHERE analysis_revision_id=?1",
            [analysis],
            |row| row.get(0),
        )
        .unwrap()
}

pub fn parent_revision(storage: &Storage, analysis: &str) -> Result<Option<String>, String> {
    storage
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT parent_revision_id FROM analysis_revisions WHERE id=?1",
            [analysis],
            |row| row.get(0),
        )
        .map_err(|error| error.to_string())
}

pub fn foreign_key_error(storage: &Storage) -> Option<String> {
    storage
        .connection
        .lock()
        .unwrap()
        .query_row("PRAGMA foreign_key_check", [], |row| row.get(0))
        .optional()
        .unwrap()
}

pub fn redirect_job_result(
    storage: &Storage,
    analysis: &str,
    job: &str,
) -> rusqlite::Result<usize> {
    storage.connection.lock().unwrap().execute(
        "UPDATE processing_jobs SET state='succeeded',output_analysis_id=?1 WHERE id=?2",
        params![analysis, job],
    )
}

pub fn insert_manual_assignment(
    storage: &Storage,
    analysis: &str,
    utterance: &str,
) -> rusqlite::Result<usize> {
    storage.connection.lock().unwrap().execute(
        "INSERT INTO diarization_manual_assignments (analysis_id,utterance_id) VALUES (?1,?2)",
        params![analysis, utterance],
    )
}

pub fn clear_manual_assignments(storage: &Storage, analysis: &str) -> rusqlite::Result<usize> {
    storage.connection.lock().unwrap().execute(
        "DELETE FROM diarization_manual_assignments WHERE analysis_id=?1",
        [analysis],
    )
}

pub fn change_segment_end(storage: &Storage, analysis: &str) {
    storage
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE speaker_segments SET end_us=end_us+1 WHERE analysis_revision_id=?1",
            [analysis],
        )
        .unwrap();
}

pub fn bind_fixture_track(
    storage: &Storage,
    asset: &str,
    duration: i64,
    frames: i64,
    sample_rate: u32,
    channels: u32,
) {
    let db = storage.connection.lock().unwrap();
    db.execute(
        "UPDATE audio_tracks SET sample_rate=?1,channels=?2 WHERE id='track'",
        params![sample_rate, channels],
    )
    .unwrap();
    db.execute("UPDATE audio_chunks SET file_asset_id=?1,end_us=?2,frame_count=?3,sample_rate=?4,channels=?5 WHERE id='chunk'",params![asset,duration,frames,sample_rate,channels]).unwrap();
}

pub fn block_enqueue(storage: &Storage) {
    storage.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_diarization_enqueue BEFORE INSERT ON processing_jobs WHEN NEW.kind='diarization' BEGIN SELECT RAISE(ABORT,'enqueue failed');END;").unwrap();
}

pub fn block_finish(storage: &Storage) {
    storage.connection.lock().unwrap().execute_batch("DROP TRIGGER fail_diarization_enqueue; CREATE TRIGGER fail_diarization_finish BEFORE UPDATE ON processing_jobs WHEN NEW.kind='diarization' AND NEW.state='succeeded' BEGIN SELECT RAISE(ABORT,'finish failed');END;").unwrap();
}

pub fn allow_finish(storage: &Storage) {
    storage
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_diarization_finish;")
        .unwrap();
}

pub fn disable_segment_edit_guard(storage: &Storage) {
    storage
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER segments_frozen_update;")
        .unwrap();
}

pub fn block_checkpoint(storage: &Storage) {
    storage.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_diarization_checkpoint BEFORE INSERT ON job_checkpoints WHEN NEW.completed_units>0 BEGIN SELECT RAISE(ABORT,'checkpoint failed');END;").unwrap();
}

pub fn allow_checkpoint(storage: &Storage) {
    storage
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_diarization_checkpoint;")
        .unwrap();
}

pub fn snapshot_count(storage: &Storage) -> i64 {
    storage
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM analysis_input_snapshots", [], |row| {
            row.get(0)
        })
        .unwrap()
}

pub fn job_count(storage: &Storage) -> i64 {
    storage
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM processing_jobs", [], |row| row.get(0))
        .unwrap()
}

pub fn candidate_count(storage: &Storage) -> i64 {
    storage
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM analysis_revisions WHERE publication_state='candidate'",
            [],
            |row| row.get(0),
        )
        .unwrap()
}
