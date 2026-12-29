use super::*;

pub use crate::storage::drafts::SpeakerNameEdit;
pub use crate::storage::voice_preferences::VoiceMatchingPreferences;
pub fn fixture() -> (tempfile::TempDir, Storage, String, String) {
    let root = tempfile::tempdir().unwrap();
    let s = Storage::open(root.path().into()).unwrap();
    let (m, _, _) = super::super::playback::tests::fixture(&s);
    let manifest_hash = s.canonical_audio_plan(&m).unwrap().manifest_hash;
    let input = AnalysisInput {
        audio_manifest_hash: manifest_hash,
        profile_snapshot: serde_json::json!({}),
        config: serde_json::json!({}),
        speakers: vec![SpeakerInput {
            key: "voice-a".into(),
            label: "話者A".into(),
        }],
        segments: vec![SpeakerSegmentInput {
            track_id: "track".into(),
            speaker_key: Some("voice-a".into()),
            start_us: 0,
            end_us: 1_000_000,
            overlap_group: None,
            confidence: None,
        }],
        utterances: vec![UtteranceInput {
            track_id: "track".into(),
            start_us: 0,
            end_us: 1_000_000,
            text: "登録用の発言".into(),
            speaker_keys: vec!["voice-a".into()],
            confidence: None,
            char_times: None,
        }],
    };
    let id = s.create_analysis_candidate(&m, input).unwrap();
    s.commit_analysis_candidate(
        &m,
        &id,
        s.get_meeting(&m).unwrap().unwrap().lock_version,
        false,
    )
    .unwrap();
    let speaker = s.load_current_analysis(&m).unwrap().unwrap().speakers[0]
        .id
        .clone();
    (root, s, m, speaker)
}
pub fn seed_person(s: &Storage, m: &str) -> String {
    let person = Uuid::new_v4().to_string();
    let sample = Uuid::new_v4().to_string();
    let db = s.connection.lock().unwrap();
    db.execute("INSERT INTO voice_people VALUES(?1,'田中',1,0)", [&person])
        .unwrap();
    db.execute(
        "INSERT INTO voice_samples VALUES(?1,?2,?3,?4,2,?5,?6,NULL,'track',0,1000000,0)",
        params![
            sample,
            person,
            "a".repeat(64),
            voice::EXTRACTOR,
            voice::encode(&[1., 0.]).unwrap(),
            m
        ],
    )
    .unwrap();
    db.execute(
        "INSERT INTO voice_sample_audio(id,state) VALUES(?1,'unavailable')",
        [&sample],
    )
    .unwrap();
    person
}

pub fn has_voice_matching(
    storage: &Storage,
    analysis: &str,
    book_hash: &str,
    model_hash: &str,
) -> Result<bool, String> {
    storage.has_voice_matching(analysis, book_hash, model_hash)
}

pub struct VoicePlanTransaction<'a, 'db>(&'a Transaction<'db>);

impl VoicePlanTransaction<'_, '_> {
    pub fn check_plan(&self, spec: &JobSpec, plan: &Plan) -> Result<(), String> {
        check_plan(self.0, spec, plan)
    }

    pub fn install_strict_policy(&self) {
        self.0
            .execute(
                "INSERT INTO voice_policies VALUES('strict',?1,?2,0.99,0.99,?3,0)",
                params!["a".repeat(64), voice::EXTRACTOR, "b".repeat(64)],
            )
            .unwrap();
    }

    pub fn publish_matches(
        &self,
        spec: &JobSpec,
        plan: &Plan,
        features: Vec<(Window, Vec<f32>)>,
    ) -> Result<(), String> {
        publish_matches(self.0, spec, plan, features)
    }

    pub fn matches(&self, analysis: &str) -> Result<Vec<Match>, String> {
        matches(self.0, analysis)
    }

    pub fn policy_version(&self) -> String {
        self.0
            .query_row("SELECT policy_version FROM voice_matches", [], |row| {
                row.get(0)
            })
            .unwrap()
    }

    pub fn draft(&self, meeting: &str) -> Result<Option<TranscriptDraft>, String> {
        drafts::load_draft(self.0, meeting)
    }
}

pub fn with_voice_plan<T>(
    storage: &Storage,
    inspect: impl FnOnce(VoicePlanTransaction<'_, '_>) -> T,
) -> T {
    let mut db = storage.connection.lock().unwrap();
    let tx = db.transaction().unwrap();
    inspect(VoicePlanTransaction(&tx))
}

pub fn delete_sample(storage: &Storage, sample: &str) {
    storage
        .connection
        .lock()
        .unwrap()
        .execute("DELETE FROM voice_samples WHERE id=?1", [sample])
        .unwrap();
}

pub fn change_sample_model(storage: &Storage, model: &str) {
    storage
        .connection
        .lock()
        .unwrap()
        .execute("UPDATE voice_samples SET model_hash=?1", [model])
        .unwrap();
}

pub fn clear_matches(storage: &Storage) {
    storage
        .connection
        .lock()
        .unwrap()
        .execute("DELETE FROM voice_matches", [])
        .unwrap();
}

pub fn validated_sample(storage: &Storage, sample: &str) -> (i64, Vec<u8>) {
    let db = storage.connection.lock().unwrap();
    validate_registry(&db).unwrap();
    db.query_row(
        "SELECT dimension,vector FROM voice_samples WHERE id=?1",
        [sample],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .unwrap()
}

pub fn mark_sources_missing(storage: &Storage) {
    storage
        .connection
        .lock()
        .unwrap()
        .execute("UPDATE file_assets SET state='missing'", [])
        .unwrap();
}

pub fn seed_evaluated_policy(storage: &Storage) {
    storage
        .connection
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO voice_policies VALUES(?1,?2,?3,0.9,0.1,?4,0)",
            params![
                Uuid::new_v4().to_string(),
                "a".repeat(64),
                voice::EXTRACTOR,
                "b".repeat(64)
            ],
        )
        .unwrap();
}
