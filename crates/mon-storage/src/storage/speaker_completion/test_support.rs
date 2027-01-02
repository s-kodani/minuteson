use super::*;
use mon_native::file_verification::Fingerprint;
use serde_json::json;

pub use super::super::draft_splits::{SplitPart, UtteranceSplit};
pub use super::super::drafts::{ManualSpeaker, SpeakerMerge, UtteranceEdit};

pub fn fixture(
    prepare_runtime: impl FnOnce(&Path) -> Result<Option<Snapshot>, String>,
) -> (tempfile::TempDir, Storage, String, JobSpec, Plan) {
    let root = tempfile::tempdir().unwrap();
    let s = Storage::open(root.path().into()).unwrap();
    let meeting = s.create_meeting("話者補完テスト").unwrap().id;
    {
        let db = s.connection.lock().unwrap();
        db.execute(
            "UPDATE meetings SET source_type='recording',lifecycle='recorded' WHERE id=?1",
            [&meeting],
        )
        .unwrap();
        db.execute("INSERT INTO recording_sessions(id,meeting_id,state,capture_mode,capture_config_json,start_operation_id,audio_manifest_hash,created_at,updated_at) VALUES('session',?1,'saved','system','{}','start',?2,0,0)",params![meeting,"a".repeat(64)]).unwrap();
        db.execute("INSERT INTO audio_tracks(id,meeting_id,session_id,kind,format,sample_rate,channels,state,created_at,updated_at) VALUES('track',?1,'session','processed','wav',16000,1,'ready',0,0)",[&meeting]).unwrap();
    }
    let dir = PathBuf::from("meetings").join(&meeting).join("audio");
    std::fs::create_dir_all(s.managed_path(&dir).unwrap()).unwrap();
    let manifest_path = dir.join("manifest.json");
    std::fs::write(
        s.managed_path(&manifest_path).unwrap(),
        b"{\"schemaVersion\":4,\"inputDiagnosticsState\":\"unavailable\",\"state\":\"saved\"}",
    )
    .unwrap();
    let manifest = s
        .register_ready_meeting_asset(&meeting, &manifest_path, "application/json")
        .unwrap();
    let audio = dir.join("meeting.wav");
    let mut bytes = crate::audio::wave::header(320000).unwrap();
    bytes.extend(vec![0; 640000]);
    std::fs::write(s.managed_path(&audio).unwrap(), bytes).unwrap();
    let asset = s
        .register_ready_meeting_asset(&meeting, &audio, "audio/wav")
        .unwrap();
    {
        let db = s.connection.lock().unwrap();
        db.execute(
            "UPDATE meetings SET duration_us=20000000 WHERE id=?1",
            [&meeting],
        )
        .unwrap();
        db.execute(
            "UPDATE recording_sessions SET audio_manifest_hash=?1 WHERE meeting_id=?2",
            params![manifest.content_hash, meeting],
        )
        .unwrap();
        db.execute("DELETE FROM audio_chunks WHERE meeting_id=?1", [&meeting])
            .unwrap();
        db.execute("INSERT INTO audio_chunks(id,meeting_id,track_id,file_asset_id,sequence,start_us,end_us,frame_count,sample_rate,channels,state,created_at) VALUES('long',?1,'track',?2,0,0,20000000,320000,16000,1,'ready',0)",params![meeting,asset.id]).unwrap();
        db.execute("INSERT INTO meeting_audio_commits VALUES(?1,'track',?2,?3,320000,'{}','[]','cleaned',0)",params![meeting,manifest.id,manifest.content_hash]).unwrap();
    }
    let id = s
        .create_analysis_candidate(
            &meeting,
            AnalysisInput {
                audio_manifest_hash: manifest.content_hash,
                profile_snapshot: json!({}),
                config: json!({}),
                speakers: vec![
                    SpeakerInput {
                        key: "a".into(),
                        label: "話者A".into(),
                    },
                    SpeakerInput {
                        key: "b".into(),
                        label: "話者B".into(),
                    },
                ],
                segments: vec![
                    SpeakerSegmentInput {
                        track_id: "track".into(),
                        speaker_key: Some("a".into()),
                        start_us: 0,
                        end_us: 5_000_000,
                        overlap_group: None,
                        confidence: None,
                    },
                    SpeakerSegmentInput {
                        track_id: "track".into(),
                        speaker_key: Some("b".into()),
                        start_us: 10_000_000,
                        end_us: 15_000_000,
                        overlap_group: None,
                        confidence: None,
                    },
                ],
                utterances: vec![
                    UtteranceInput {
                        track_id: "track".into(),
                        start_us: 1_000_000,
                        end_us: 4_000_000,
                        text: "参照A".into(),
                        speaker_keys: vec!["a".into()],
                        confidence: None,
                        char_times: None,
                    },
                    UtteranceInput {
                        track_id: "track".into(),
                        start_us: 6_000_000,
                        end_us: 8_000_000,
                        text: "未検出".into(),
                        speaker_keys: vec![],
                        confidence: None,
                        char_times: None,
                    },
                    UtteranceInput {
                        track_id: "track".into(),
                        start_us: 11_000_000,
                        end_us: 14_000_000,
                        text: "参照B".into(),
                        speaker_keys: vec!["b".into()],
                        confidence: None,
                        char_times: None,
                    },
                ],
            },
        )
        .unwrap();
    s.commit_analysis_candidate(
        &meeting,
        &id,
        s.get_meeting(&meeting).unwrap().unwrap().lock_version,
        false,
    )
    .unwrap();
    let (source, _) = s.recorded_analysis_input(&meeting).unwrap();
    let mut db = s.connection.lock().unwrap();
    let tx = db.transaction().unwrap();
    let (view, _, working_hash) = working(&tx, &meeting).unwrap();
    let known = transcription::known::read(&tx, &meeting, &source).unwrap();
    let options = super::super::completion_preferences::CompletionPreferences {
        ..Default::default()
    };
    let (references, targets, excluded) = evidence(&tx, &view, &known, &source).unwrap();
    assert_eq!(references.len(), 2);
    assert_eq!(targets.len(), 1);
    let fp = Fingerprint {
        path: PathBuf::from(crate::storage::test_support::absolute("/test-only")),
        size: 1,
        sha256: "a".repeat(64),
    };
    let engine = mon_models::engine::sherpa::SherpaConfig {
        executable: Some(fp.clone()),
        segmentation_model: fp.clone(),
        embedding_model: fp.clone(),
        runtime_libraries: vec![fp.clone()],
        threads: 1,
        cluster_threshold_milli: 500,
        window_shift_milli: 100,
        min_duration_on_ms: 0,
        min_duration_off_ms: 0,
        backend: None,
    };
    let plan = Plan {
        resident_runtime: prepare_runtime(s.root()).unwrap(),
        schema_version: 2,
        algorithm: ALGORITHM.into(),
        options,
        engine,
        extractor: mon_models::engine::embedding::ExtractorConfig {
            library_index: 0,
            helper: None,
            library: fp,
        },
        source,
        known,
        working_hash,
        references,
        targets,
        excluded,
    };
    let spec = JobSpec {
        meeting_id: meeting.clone(),
        kind: JobKind::SpeakerCompletion,
        operation_id: Uuid::new_v4().to_string(),
        input_analysis_id: Some(view.id),
        input_hash: view.content_hash,
        profile_snapshot: json!({"profile":"test"}),
        parameters: json!({"completion":plan}),
        total_units: Some(1),
    };
    drop(tx);
    drop(db);
    (root, s, meeting, spec, plan)
}

pub fn publication_receipt(
    storage: &Storage,
    revision: &str,
    job: &str,
) -> (i64, JobSpec, Option<serde_json::Value>) {
    let db = storage.connection.lock().unwrap();
    let count = db
        .query_row(
            "SELECT count(*) FROM speaker_segments WHERE analysis_revision_id=?1",
            [revision],
            |row| row.get(0),
        )
        .unwrap();
    let (spec, checkpoint) = jobs::read_fixed_input(&db, job).unwrap();
    (count, spec, checkpoint)
}

pub fn edit_meeting_title(storage: &Storage, meeting: &str) {
    storage
        .connection
        .lock()
        .unwrap()
        .execute("UPDATE meetings SET title='edited' WHERE id=?1", [meeting])
        .unwrap();
}

pub struct Evidence<'a, 'db>(&'a Transaction<'db>);

impl Evidence<'_, '_> {
    pub fn working(
        &self,
        meeting: &str,
    ) -> Result<(AnalysisView, Option<TranscriptDraft>, String), String> {
        working(self.0, meeting)
    }

    pub fn evidence(
        &self,
        view: &AnalysisView,
        known: &KnownInput,
        source: &RecordedAudioPlan,
    ) -> Result<(Vec<Window>, Vec<Target>, BTreeMap<String, usize>), String> {
        evidence(self.0, view, known, source)
    }

    pub fn known(&self, meeting: &str, source: &RecordedAudioPlan) -> Result<KnownInput, String> {
        transcription::known::read(self.0, meeting, source)
    }

    pub fn insert_gap(&self) {
        self.0.execute("INSERT INTO audio_gaps(id,track_id,start_us,end_us,reason_code,recovered) VALUES('missing','track',7000000,7500000,'unknown',0)",[]).unwrap();
    }
}

pub fn with_evidence<T>(storage: &Storage, inspect: impl FnOnce(Evidence<'_, '_>) -> T) -> T {
    let mut db = storage.connection.lock().unwrap();
    let tx = db.transaction().unwrap();
    inspect(Evidence(&tx))
}

pub fn reject_completion_update(storage: &Storage) {
    storage.connection.lock().unwrap().execute_batch("CREATE TEMP TRIGGER fail_completion BEFORE UPDATE OF current_analysis_id ON meetings BEGIN SELECT RAISE(ABORT,'fixture rejection'); END;").unwrap();
}

/// 話者の割り当てから始めた話者補完の、保存済みの仕事と現在の文字起こし。
pub struct Reply {
    pub analysis: AnalysisView,
    pub completion_job_id: Option<String>,
}

pub fn assignment_completion_reply(
    storage: &Storage,
    request: &transcript_consolidation::Request,
) -> Result<Option<Reply>, String> {
    let mut db = storage
        .connection
        .lock()
        .map_err(|_| "DBロックを取得できません")?;
    let tx = db.transaction().map_err(|e| e.to_string())?;
    let id: Option<String> = tx
        .query_row(
            "SELECT id FROM processing_jobs WHERE operation_id=?1",
            [&request.operation_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some(id) = id else {
        return Ok(None);
    };
    let (spec, _) = jobs::read_fixed_input(&tx, &id)?;
    if spec.kind != JobKind::SpeakerCompletion
        || spec.meeting_id != request.meeting_id
        || spec.input_analysis_id.as_ref() != Some(&request.analysis_id)
        || spec.parameters["assignmentRequest"]
            != serde_json::to_value(request).map_err(|e| e.to_string())?
    {
        return Err("同じ操作IDの話者補完の条件が異なります".into());
    }
    let (analysis, ..) = minutes_input::stored_working(&tx, &request.meeting_id)?;
    Ok(Some(Reply {
        analysis,
        completion_job_id: Some(id),
    }))
}

pub fn execution_progress_is_empty(storage: &Storage) -> bool {
    storage.job_store.execution_progress_is_empty()
}

pub fn apply_edits(view: &mut AnalysisView, payload: &TranscriptDraftPayload) {
    minutes_input::apply_edits(view, payload);
}

pub fn reread_copied_analysis(
    storage: &Storage,
    meeting: &str,
    projected: &AnalysisView,
    payload: &TranscriptDraftPayload,
) -> AnalysisView {
    let mut db = storage.connection.lock().unwrap();
    let tx = db.transaction().unwrap();
    let copied = minutes_input::copy_snapshot(
        &tx,
        projected,
        payload,
        "会議",
        0,
        None,
        &"c".repeat(64),
        None,
    )
    .unwrap();
    analysis::read_analysis_content(&tx, meeting, copied.id(), "hash").unwrap()
}

#[cfg(any(unix, windows))]
pub fn shorten_audio_chunk(storage: &Storage, meeting: &str) {
    storage
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE audio_chunks SET end_us=end_us-1000 WHERE meeting_id=?1",
            [meeting],
        )
        .unwrap();
}
