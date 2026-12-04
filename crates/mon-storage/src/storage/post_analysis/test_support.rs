use super::*;
pub use crate::storage::imports::tests::pending_wav;
use crate::storage::speaker_completion::Plan;

pub const INPUT_CHANGED: &str = super::INPUT_CHANGED;

pub fn seed_completion_intent(
    storage: &Storage,
    meeting: &str,
    source_meeting: &str,
    spec: JobSpec,
    plan: Plan,
) -> Intent {
    let intent = {
        let mut db = storage.connection.lock().unwrap();
        let tx = db.transaction().unwrap();
        let person = Uuid::new_v4().to_string();
        let sample = Uuid::new_v4().to_string();
        tx.execute("INSERT INTO voice_people VALUES(?1,'田中',1,0)", [&person])
            .unwrap();
        tx.execute(
            "INSERT INTO voice_samples(id,person_id,model_hash,extractor_version,dimension,vector,source_meeting_id,start_us,end_us,created_at)
             VALUES(?1,?2,?3,?4,2,?5,?6,0,3000000,0)",
            params![sample, person, plan.engine.embedding_model.sha256, mon_core::media::voice_identity::EXTRACTOR,
                mon_core::media::voice_identity::encode(&[1., 0.]).unwrap(), source_meeting],
        ).unwrap();
        tx.execute(
            "INSERT INTO voice_sample_audio(id,state) VALUES(?1,'unavailable')",
            [&sample],
        )
        .unwrap();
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
    intent
}

pub fn prepare_consolidation_intent() -> (
    tempfile::TempDir,
    Storage,
    transcript_consolidation::Request,
    Intent,
) {
    let (root, storage, request) = crate::storage::transcript_consolidation::tests::fixture();
    crate::storage::voice::test_support::seed_person(&storage, &request.meeting_id);
    let intent = {
        let mut db = storage.connection.lock().unwrap();
        let tx = db.transaction().unwrap();
        record_fixed(
            &tx,
            &request.meeting_id,
            &request.analysis_id,
            false,
            Err("テスト用".into()),
        )
        .unwrap();
        let id: String = tx
            .query_row(
                "SELECT id FROM post_analysis_intents WHERE meeting_id=?1",
                [&request.meeting_id],
                |r| r.get(0),
            )
            .unwrap();
        let state = read(&tx, &id).unwrap();
        tx.commit().unwrap();
        state
    };
    (root, storage, request, intent)
}

pub fn duplicate_sample(storage: &Storage, sample: &str) {
    let mut db = storage.connection.lock().unwrap();
    let tx = db.transaction().unwrap();
    let new_sample = Uuid::new_v4().to_string();
    tx.execute(
            "INSERT INTO voice_samples SELECT ?1,person_id,model_hash,extractor_version,dimension,vector,source_meeting_id,source_analysis_id,source_track_id,start_us,end_us,created_at FROM voice_samples WHERE id=?2",
            params![new_sample, sample],
        ).unwrap();
    tx.execute(
        "INSERT INTO voice_sample_audio(id,state) VALUES(?1,'unavailable')",
        [&new_sample],
    )
    .unwrap();
    tx.commit().unwrap();
}

pub fn pause_source_cleanup(storage: &Storage) {
    storage
        .connection
        .lock()
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER pause_source_cleanup BEFORE UPDATE OF phase ON meeting_audio_commits
         WHEN NEW.phase='cleaned' BEGIN SELECT RAISE(ABORT,'synthetic cleanup pause'); END;",
        )
        .unwrap();
}

pub fn resume_source_cleanup(storage: &Storage) {
    storage
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER pause_source_cleanup")
        .unwrap();
}

pub fn read_intent(storage: &Storage, id: &str) -> Result<Intent, String> {
    read(&storage.connection.lock().unwrap(), id)
}

pub fn book_hash(storage: &Storage) -> Result<String, String> {
    voice::book_hash(&storage.connection.lock().unwrap())
}

pub fn matches_book_hash(storage: &Storage, hash: &str) -> Result<bool, String> {
    voice::matching_book_hash_matches(&storage.connection.lock().unwrap(), hash)
}

pub fn intent_error(storage: &Storage, id: &str) -> String {
    storage
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT error_message FROM post_analysis_intents WHERE id=?1",
            [id],
            |row| row.get(0),
        )
        .unwrap()
}

pub fn followup_phase(
    storage: &Storage,
    intent: &Intent,
    phase: &str,
    error: Option<&str>,
) -> Result<bool, String> {
    storage.followup_phase(intent, phase, error)
}

pub struct IntentTransaction<'a, 'db>(&'a rusqlite::Transaction<'db>);

impl IntentTransaction<'_, '_> {
    pub fn working(
        &self,
        meeting: &str,
    ) -> Result<(AnalysisView, Option<TranscriptDraft>, String), String> {
        voice::working(self.0, meeting)
    }

    pub fn matching_book_hash(&self) -> Result<String, String> {
        voice::matching_book_hash(self.0)
    }

    pub fn read(&self, id: &str) -> Result<Intent, String> {
        read(self.0, id)
    }

    pub fn check(&self, intent: &Intent, analysis: &str, working: &str) -> Result<(), String> {
        intent.check(self.0, analysis, working)
    }
}

pub fn with_intents<T>(
    storage: &Storage,
    inspect: impl FnOnce(IntentTransaction<'_, '_>) -> T,
) -> T {
    let mut db = storage.connection.lock().unwrap();
    let tx = db.transaction().unwrap();
    inspect(IntentTransaction(&tx))
}
