use super::super::relocation::NativeSnapshot;
use crate::storage::Storage;
use rusqlite::{params, Connection};
use std::path::Path;

pub fn relocation_image<'a>(snapshot: &'a NativeSnapshot<'_>) -> &'a Path {
    snapshot.image()
}

pub fn clear_working_draft(storage: &Storage, meeting: &str) {
    storage
        .connection
        .lock()
        .unwrap()
        .execute("DELETE FROM working_drafts WHERE meeting_id=?1", [meeting])
        .unwrap();
}

pub fn seed_voice_match(
    storage: &Storage,
    meeting: &str,
    analysis: &str,
    speaker: &str,
    person: &str,
    state: &str,
) {
    storage.connection.lock().unwrap().execute("INSERT INTO voice_matches(id,meeting_id,analysis_revision_id,speaker_id,person_id,name_snapshot,state,similarity,model_hash,policy_version,created_at) VALUES(?1,?2,?3,?4,?5,'田中',?6,0.9,?7,'test',0)",params![uuid::Uuid::new_v4().to_string(),meeting,analysis,speaker,person,state,"a".repeat(64)]).unwrap();
}

pub fn seed_existing_person(storage: &Storage, id: &str) {
    storage
        .connection
        .lock()
        .unwrap()
        .execute("INSERT INTO voice_people VALUES(?1,'田中',1,0)", [id])
        .unwrap();
}

pub struct VoiceBackup<'a>(&'a Connection);

impl VoiceBackup<'_> {
    pub fn new_person(&self, existing: &str) -> String {
        self.0
            .query_row(
                "SELECT id FROM voice_people WHERE id!=?1",
                [existing],
                |row| row.get(0),
            )
            .unwrap()
    }

    pub fn restored_match(
        &self,
        batch: &str,
        meeting: &str,
        speaker: &str,
    ) -> (String, String, String, String) {
        self.0.query_row("SELECT v.meeting_id,v.speaker_id,v.person_id,v.state FROM voice_matches v JOIN restore_identity_maps m ON m.target_key=v.meeting_id JOIN restore_identity_maps s ON s.target_key=v.speaker_id WHERE m.batch_id=?1 AND m.domain='meetings' AND m.source_key=?2 AND s.batch_id=?1 AND s.domain='speakers' AND s.source_key=?3",params![batch,meeting,speaker],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).unwrap()
    }

    pub fn segment_count(&self, meeting: &str) -> i64 {
        self.0
            .query_row(
                "SELECT COUNT(*) FROM speaker_segments WHERE meeting_id=?1",
                [meeting],
                |row| row.get(0),
            )
            .unwrap()
    }

    pub fn display_name(&self, speaker: &str) -> String {
        self.0
            .query_row(
                "SELECT display_name FROM speakers WHERE id=?1",
                [speaker],
                |row| row.get(0),
            )
            .unwrap()
    }

    pub fn job_count(&self) -> i64 {
        self.0
            .query_row("SELECT COUNT(*) FROM processing_jobs", [], |row| row.get(0))
            .unwrap()
    }
}

pub fn with_voice_backup(storage: &Storage, inspect: impl FnOnce(VoiceBackup<'_>)) {
    let db = storage.connection.lock().unwrap();
    inspect(VoiceBackup(&db));
}
