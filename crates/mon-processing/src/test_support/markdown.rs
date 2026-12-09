//! Synthetic Markdown minutes requests, and the managed-model round trip that
//! the integration harness and the Desktop real-asset test both use.
use crate::generation;
use mon_storage::storage::{
    minutes_markdown::{self, MarkdownStamp, SaveMarkdownRequest},
    model_profiles, JobSnapshot, MinutesJobRequest, Storage,
};
use mon_storage::test_support::{self, database};
use std::path::PathBuf;
use uuid::Uuid;

pub fn request(storage: &Storage, long: bool) -> MinutesJobRequest {
    request_text_units(
        storage,
        if long {
            "点検日・異なる作業を確認します。".repeat(500)
        } else {
            "点検日を確認します".into()
        },
        if long { 5 } else { 1 },
    )
}
pub fn request_text(storage: &Storage, text: String) -> MinutesJobRequest {
    request_text_units(storage, text, 1)
}
fn request_text_units(storage: &Storage, text: String, copies: usize) -> MinutesJobRequest {
    let meeting = test_support::saved_meeting(storage);
    std::fs::create_dir_all(storage.root().join("meetings").join(&meeting.id)).unwrap();
    let mut input = test_support::analysis_input();
    input.utterances[0].text = text;
    for _ in 1..copies {
        input.utterances.push(input.utterances[0].clone());
    }
    let id = storage
        .create_analysis_candidate(&meeting.id, input)
        .unwrap();
    let committed = storage
        .commit_analysis_candidate(&meeting.id, &id, 0, false)
        .unwrap();
    MinutesJobRequest {
        meeting_id: meeting.id,
        operation_id: Uuid::new_v4().to_string(),
        expected_analysis_id: id,
        expected_content_hash: committed.content_hash,
        expected_meeting_lock_version: committed.meeting_lock_version,
        expected_draft: None,
    }
}

pub fn save(
    storage: &Storage,
    meeting: &str,
    expected: Option<MarkdownStamp>,
    text: &str,
) -> minutes_markdown::MarkdownDocument {
    storage
        .save_minutes_markdown(SaveMarkdownRequest {
            meeting_id: meeting.into(),
            operation_id: Uuid::new_v4().to_string(),
            expected,
            markdown: text.into(),
        })
        .unwrap()
}
pub fn claim(storage: &Storage, job: &JobSnapshot) {
    assert_eq!(
        storage.acquire_local_inference_job().unwrap().unwrap().id,
        job.id
    );
}

// Only the opt-in real-asset test calls this. Its entire Storage and package
// are test-owned; no user's meeting, setting or original model is changed.
pub fn real_managed_model_markdown_roundtrip(
    storage: Storage,
    models: PathBuf,
    expected_model_hash: &str,
    label: &str,
) {
    let root = storage.root().to_owned();
    let preferences = storage.minutes_preferences().unwrap();
    let profiles = storage.model_profiles().unwrap();
    let engine = &preferences.payload.standard;
    let input = request(&storage, false);
    let enqueue = |input: MinutesJobRequest, expected: Option<MarkdownStamp>| {
        generation::enqueue_markdown(
            generation::StartRequest {
                input,
                executable_path: engine.executable_path.clone().into(),
                model_path: engine.model_path.clone().into(),
                threads: engine.threads,
                context_tokens: engine.context_tokens,
                prediction_tokens: engine.prediction_tokens,
                gpu_layers: engine.gpu_layers,
                seed: engine.seed,
                profile: "standard".into(),
                prompt_budget: engine.prompt_budget,
            },
            &storage,
            expected,
        )
        .unwrap()
    };
    let first = enqueue(input.clone(), None);
    let (spec, _) = storage.fixed_job_input(&first.id).unwrap();
    assert!(
        model_profiles::jobs::read(&spec.profile_snapshot)
            .unwrap()
            .is_some(),
        "managed model proof must not be bypassed"
    );
    assert_eq!(
        spec.parameters["generation"]["capacity"]["modelSha256"],
        expected_model_hash
    );
    assert_eq!(
        spec.parameters["generation"]["capacity"]["maxOutputTokens"],
        8192
    );
    let started = std::time::Instant::now();
    claim(&storage, &first);
    assert_eq!(
        process(
            &storage,
            &first.id,
            &mon_storage::test_support::never_cancelled,
            &|_| {}
        )
        .unwrap(),
        Some(input.meeting_id.clone())
    );
    let generated = storage
        .get_minutes_markdown(&input.meeting_id)
        .unwrap()
        .unwrap();
    assert!(!generated.markdown.trim().is_empty());
    assert_eq!(
        generated.content_hash,
        minutes_markdown::content_hash(&generated.markdown)
    );
    assert_eq!(storage.get_job(&first.id).unwrap().state, "succeeded");
    println!(
        "{label} real managed Markdown generation: {:.3}s; {} bytes",
        started.elapsed().as_secs_f64(),
        generated.markdown.len()
    );
    let human = save(
        &storage,
        &input.meeting_id,
        Some(generated.stamp_for_test()),
        "# QA human edit\n人間が明示的に保存した点検日\n",
    );
    assert_eq!(
        storage
            .notification_output(&first.id)
            .unwrap()
            .publication_state,
        "superseded"
    );
    let mut again = input.clone();
    again.operation_id = Uuid::new_v4().to_string();
    again.expected_meeting_lock_version = storage
        .get_meeting(&input.meeting_id)
        .unwrap()
        .unwrap()
        .lock_version;
    let second = enqueue(again, Some(human.stamp_for_test()));
    assert_eq!(
        storage
            .get_minutes_markdown(&input.meeting_id)
            .unwrap()
            .unwrap(),
        human,
        "enqueue cannot overwrite human text"
    );
    claim(&storage, &second);
    let started = std::time::Instant::now();
    assert_eq!(
        process(
            &storage,
            &second.id,
            &mon_storage::test_support::never_cancelled,
            &|_| {}
        )
        .unwrap(),
        Some(input.meeting_id.clone())
    );
    let regenerated = storage
        .get_minutes_markdown(&input.meeting_id)
        .unwrap()
        .unwrap();
    assert!(regenerated.lock_version > human.lock_version);
    assert_eq!(storage.get_job(&second.id).unwrap().state, "succeeded");
    println!(
        "{label} real managed explicit regeneration: {:.3}s; {} bytes",
        started.elapsed().as_secs_f64(),
        regenerated.markdown.len()
    );
    for table in ["minutes_revisions", "minutes_items", "evidence_links"] {
        assert_eq!(database::table_count(&storage, table), 0);
    }
    assert_eq!(storage.minutes_preferences().unwrap(), preferences);
    assert_eq!(storage.model_profiles().unwrap(), profiles);
    drop(storage);
    let reopened = Storage::open_with_models(root, models).unwrap();
    assert_eq!(
        reopened
            .get_minutes_markdown(&input.meeting_id)
            .unwrap()
            .unwrap(),
        regenerated
    );
    assert_eq!(reopened.get_job(&first.id).unwrap().state, "succeeded");
    assert_eq!(reopened.get_job(&second.id).unwrap().state, "succeeded");
    assert_eq!(reopened.minutes_preferences().unwrap(), preferences);
    assert_eq!(reopened.model_profiles().unwrap(), profiles);
    println!("real managed generation, human edit, explicit overwrite and cold reopen retained; no structured revision or evidence rows");
}
// Share one dispatcher instantiation instead of compiling the full generation
// pipeline again for every synthetic callback type.
pub fn process(
    storage: &Storage,
    job: &str,
    stopping: &dyn Fn() -> bool,
    progress: &dyn Fn(JobSnapshot),
) -> Result<Option<String>, String> {
    generation::process(storage, job, &stopping, &progress)
}
