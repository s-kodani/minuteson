use super::*;
use crate::local_engine::resident::tests::{fixture as worker_fixture, Admission};
use mon_test_worker::{Condition, Rule, Step};
use serde_json::json;

/// A resident whisper runtime. It records each window's first frame in the data root (two
/// levels above the runtime's folder) and fails the second window when
/// `fail-second-window` exists there.
fn worker() -> Vec<Step> {
    let reply = |op: &str| Step::Reply {
        json: json!({"protocol": 1, "id": "{request:id}", "op": op}),
    };
    vec![Step::JsonLines {
        rules: vec![
            Rule {
                op: "shutdown".into(),
                steps: vec![Step::Exit { code: 0 }],
            },
            Rule {
                op: "init".into(),
                steps: vec![Step::Reply {
                    json: json!({"protocol": 1, "id": "{request:id}", "op": "ready", "message": "canonical_pcm_range_v1"}),
                }],
            },
            Rule {
                op: "*".into(),
                steps: vec![
                    Step::AppendFile {
                        path: "{exe_dir}/../../window-starts".into(),
                        text: "{request_arg:--mon-first-frame}\n".into(),
                    },
                    Step::If {
                        condition: Condition::All(vec![
                            Condition::Not(Box::new(Condition::RequestArgEquals {
                                option: "--mon-first-frame".into(),
                                value: "0".into(),
                            })),
                            Condition::Exists {
                                path: "{exe_dir}/../../fail-second-window".into(),
                            },
                        ]),
                        then: vec![
                            Step::Reply {
                                json: json!({"protocol": 1, "id": "{request:id}", "op": "error", "message": "fixture failure"}),
                            },
                            Step::Exit { code: 0 },
                        ],
                        otherwise: vec![],
                    },
                    Step::WriteFile {
                        path: "{request:directory}/result.json".into(),
                        text: super::RESIDENT_RESULT.into(),
                    },
                    reply("done"),
                ],
            },
        ],
    }]
}

pub fn new_jobs_freeze_v4_for_reazon_speech_and_sense_voice() {
    use mon_models::manifest::SENSE_VOICE;

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let (storage, meeting, mut config) = fixture(&root, 124);
    let reazon = enqueue(
        &storage,
        &meeting,
        "whole-test-reazon",
        config.clone(),
        "standard",
    )
    .unwrap();
    assert_eq!(reazon.total_units, Some(2));
    let (spec, checkpoint) = storage.fixed_job_input(&reazon.id).unwrap();
    assert_eq!(spec.parameters["schemaVersion"], 4);
    assert_eq!(
        spec.parameters["residentRuntime"]["engine"],
        "asr-transducer"
    );
    assert!(spec.parameters.get("vocabulary").is_none());
    assert!(spec.parameters["engine"].get("prompt").is_none());
    assert!(spec.parameters.get("executionMode").is_none() && checkpoint.is_none());
    storage
        .finish_job(&reazon.id, 0, "cancelled", None)
        .unwrap();

    // SenseVoice keeps the library and tokens only, on the same worker.
    let backend = config.backend.as_mut().unwrap();
    backend.id = SENSE_VOICE.into();
    backend
        .files
        .retain(|slot, _| ["library", "tokens"].contains(&slot.as_str()));
    let sense_voice = enqueue(
        &storage,
        &meeting,
        "whole-test-sense-voice",
        config,
        "standard",
    )
    .unwrap();
    assert_eq!(sense_voice.total_units, Some(2));
    let (spec, checkpoint) = storage.fixed_job_input(&sense_voice.id).unwrap();
    assert_eq!(spec.parameters["schemaVersion"], 4);
    assert_eq!(
        spec.parameters["residentRuntime"]["engine"],
        "asr-transducer"
    );
    assert_eq!(spec.parameters["engine"]["backend"]["id"], SENSE_VOICE);
    assert!(spec.parameters.get("executionMode").is_none() && checkpoint.is_none());
}

fn stored_spec(storage: &Storage, id: &str) -> (String, String, String) {
    storage.connection.lock().unwrap().query_row(
        "SELECT profile_snapshot_json, parameters_json, spec_hash FROM processing_jobs WHERE id = ?1",
        [id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).unwrap()
}

fn fingerprint_bytes(fingerprint: &Fingerprint) -> serde_json::Value {
    json!({"path": fingerprint.path, "size": fingerprint.size, "sha256": fingerprint.sha256})
}

// 現行の v4 固定条件を組み立て、保存されたバイト列と照合する。
// 音声のIDやパスは、このテストで払い出された値を使う。
fn assert_original_spec(storage: &Storage, meeting: &str, config: &AsrConfig, job: &JobSnapshot) {
    let (source, known) = storage.recorded_analysis_input(meeting).unwrap();
    let worker_file = mon_test_worker::executable_bytes();
    let worker = json!({
        "protocol": 1,
        "engine": "asr-transducer",
        "name": format!("mon-transducer-worker{}", std::env::consts::EXE_SUFFIX),
        "bytes": worker_file.len(),
        "sha256": mon_core::hash::sha256_hex(&worker_file),
    });
    let backend = config.backend.as_ref().unwrap();
    let parameters = json!({
        "optimizationVersion": 1,
        "residentRuntime": worker,
        "schemaVersion": 4,
        "source": source,
        "engine": {
            "backend": {
                "id": backend.id,
                "files": backend
                    .files
                    .iter()
                    .map(|(slot, file)| (slot.clone(), fingerprint_bytes(file)))
                    .collect::<serde_json::Map<_, _>>(),
            },
            "executable": fingerprint_bytes(config.executable.as_ref().unwrap()),
            "model": fingerprint_bytes(&config.model),
            "vadModel": fingerprint_bytes(config.vad_model.as_ref().unwrap()),
            "threads": 1,
            "useGpu": false,
        },
        "units": [
            {"trackIndex": 0, "coreFirst": 0, "coreEnd": 1_920_000,
             "windowFirst": 0, "windowEnd": 1_952_000, "runIndex": 0},
            {"trackIndex": 0, "coreFirst": 1_920_000, "coreEnd": 1_984_000,
             "windowFirst": 1_888_000, "windowEnd": 1_984_000, "runIndex": 0},
        ],
        "knownInput": known.unwrap(),
        "recognitionPolicy": "adapterV1",
    });
    let profile = json!({
        "profile": "standard",
        "engine": "asr",
        "backendId": backend.id,
        "adapterRevision": 1,
        "modelSha256": config.model.sha256,
        "qualityStatus": "unverified",
    });
    let profile_json = profile.to_string();
    let parameters_json = parameters.to_string();
    let spec_bytes = format!(
        concat!(
            r#"{{"meeting_id":{},"kind":"transcription","operation_id":"v4-resume","#,
            r#""input_analysis_id":null,"input_hash":{},"profile_snapshot":{},"#,
            r#""parameters":{},"total_units":2}}"#,
        ),
        json!(meeting),
        json!(source.manifest_hash),
        profile_json,
        parameters_json,
    );
    let spec_hash =
        mon_core::hash::sha256_hex([b"mon-job-spec-v1".as_slice(), spec_bytes.as_bytes()].concat());

    assert_eq!(
        stored_spec(storage, &job.id),
        (profile_json, parameters_json, spec_hash.clone())
    );
    assert_eq!(job.spec_hash, spec_hash);
    assert_eq!(job.total_units, Some(2));
}

pub fn v4_fixed_bytes_cold_resume_and_retry_preserve_edited_results() {
    let (_tmp, root, runtime) = worker_fixture(&worker());
    let (storage, meeting, config) = fixture(&root, 124);
    let admission = Admission::enter(runtime.clone());
    let job = enqueue(&storage, &meeting, "v4-resume", config.clone(), "standard").unwrap();
    drop(admission);
    assert_original_spec(&storage, &meeting, &config, &job);
    let original_spec = stored_spec(&storage, &job.id);
    let starts = || std::fs::read_to_string(root.join("window-starts")).unwrap();
    assert_eq!(storage.acquire_next_job().unwrap().unwrap().id, job.id);
    assert!(process(&storage, &job.id, &|| false, &|snapshot| {
        if snapshot.completed_units == 1 && snapshot.state == "running" {
            storage.request_job_pause(&job.id, "user").unwrap();
        }
    })
    .unwrap()
    .is_none());
    let paused = storage.fixed_job_input(&job.id).unwrap();
    assert_eq!(starts(), "0\n");
    drop(storage);

    let storage = Storage::open(root.clone()).unwrap();
    assert_eq!(stored_spec(&storage, &job.id), original_spec);
    assert_eq!(storage.fixed_job_input(&job.id).unwrap(), paused);
    storage.resume_job(&job.id).unwrap();
    assert_eq!(storage.acquire_next_job().unwrap().unwrap().id, job.id);
    let analysis = process(&storage, &job.id, &|| false, &|_| {})
        .unwrap()
        .unwrap();
    assert_eq!(starts(), "0\n1888000\n");
    assert_eq!(stored_spec(&storage, &job.id), original_spec);
    assert_eq!(
        storage.fixed_job_input(&job.id).unwrap().1.unwrap()["outputs"][0],
        paused.1.unwrap()["outputs"][0]
    );
    let lock = storage.get_meeting(&meeting).unwrap().unwrap().lock_version;
    storage
        .commit_analysis_candidate(&meeting, &analysis, lock, false)
        .unwrap();
    let current = storage.load_current_analysis(&meeting).unwrap().unwrap();
    let draft = storage
        .create_transcript_draft(&meeting, &analysis)
        .unwrap();
    let mut payload = draft.payload;
    payload
        .utterances
        .push(crate::storage::drafts::UtteranceEdit {
            utterance_id: current.utterances[0].id.clone(),
            effective_text: "保持する手動編集".into(),
            speaker_ids: vec![],
        });
    let edited = storage
        .save_transcript_draft(&draft.id, draft.lock_version, payload)
        .unwrap();

    let admission = Admission::enter(runtime);
    let cancelled = enqueue(&storage, &meeting, "v4-cancel", config.clone(), "standard").unwrap();
    assert_eq!(
        storage.acquire_next_job().unwrap().unwrap().id,
        cancelled.id
    );
    assert!(process(&storage, &cancelled.id, &|| false, &|snapshot| {
        if snapshot.completed_units == 1 && snapshot.state == "running" {
            storage.request_job_pause(&cancelled.id, "user").unwrap();
        }
    })
    .unwrap()
    .is_none());
    let cancelled = storage
        .finish_job(&cancelled.id, 1, "cancelled", None)
        .unwrap();
    assert_eq!(cancelled.state, "cancelled");
    assert!(cancelled.output_analysis_id.is_none());
    assert_eq!(
        storage.load_current_analysis(&meeting).unwrap(),
        Some(current.clone())
    );
    assert_eq!(
        storage.load_transcript_draft(&meeting).unwrap(),
        Some(edited.clone())
    );

    let gate = root.join("fail-second-window");
    std::fs::write(&gate, b"fixture failure").unwrap();
    let failed = enqueue(&storage, &meeting, "v4-failure", config, "standard").unwrap();
    drop(admission);
    assert_eq!(storage.acquire_next_job().unwrap().unwrap().id, failed.id);
    assert!(process(&storage, &failed.id, &|| false, &|_| {}).is_err());
    let failed = storage
        .finish_job(&failed.id, 1, "failed", Some("engine_failed"))
        .unwrap();
    assert!(failed.output_analysis_id.is_none());
    let saved = storage.fixed_job_input(&failed.id).unwrap();
    assert_eq!(
        storage.load_current_analysis(&meeting).unwrap(),
        Some(current.clone())
    );
    assert_eq!(
        storage.load_transcript_draft(&meeting).unwrap(),
        Some(edited.clone())
    );

    std::fs::remove_file(gate).unwrap();
    let retry = RetryRequest {
        meeting_id: meeting.clone(),
        job_id: failed.id.clone(),
        operation_id: "v4-retry".into(),
        expected_spec_hash: failed.spec_hash,
    }
    .enqueue(&storage)
    .unwrap();
    assert_eq!(retry.completed_units, 1);
    assert_eq!(storage.fixed_job_input(&retry.id).unwrap().1, saved.1);
    assert_eq!(storage.acquire_next_job().unwrap().unwrap().id, retry.id);
    assert!(process(&storage, &retry.id, &|| false, &|_| {})
        .unwrap()
        .is_some());
    assert_eq!(starts(), "0\n1888000\n0\n0\n1888000\n1888000\n");
    assert_eq!(storage.fixed_job_input(&failed.id).unwrap(), saved);
    assert_eq!(
        storage.load_current_analysis(&meeting).unwrap(),
        Some(current)
    );
    assert_eq!(
        storage.load_transcript_draft(&meeting).unwrap(),
        Some(edited)
    );
}
