use super::*;
use crate::transcription::vad::VadOptions;
/// The transducer backends read speech ranges without overlap.
fn no_overlap() -> VadOptions {
    VadOptions {
        samples_overlap_ms: 0,
        ..Default::default()
    }
}
fn tuning(f: &Fixture, index: usize, options: VadOptions) -> Result<ApplyPreview, String> {
    let p = &f.packages[index];
    crate::model_application::preview_with_vad(
        &f.storage,
        &f.models(),
        ProfileName::Standard,
        &p.id,
        &p.record.review_hash,
        &p.check,
        None,
        None,
        Some(options),
        &|| false,
    )
}
pub fn vad_tuning_is_atomic_and_keeps_fixed_jobs_and_other_settings() {
    let mut f = Fixture::new();
    let i = f.add(Engine::Asr, true, false);
    let options = VadOptions {
        enabled: false,
        threshold_milli: 750,
        min_speech_duration_ms: 450,
        ..no_overlap()
    };
    assert!(tuning(&f, i, options).is_err());
    f.apply(i, ProfileName::Standard);
    let before = f.storage.analysis_preferences().unwrap();
    let fixed = f.storage.fixed_job_input(&f.baseline.id).unwrap();
    let calls = f.executed(i);
    let preview = tuning(&f, i, options).unwrap();
    let id = Uuid::new_v4().to_string();
    let apply =
        || crate::model_application::apply(&f.storage, &f.models(), &id, &preview, &|| false);
    let first = apply().unwrap();
    assert_eq!(apply().unwrap(), first);
    let mut expected = before.payload;
    expected.standard.vad_options = Some(options);
    let after = f.storage.analysis_preferences().unwrap();
    assert_eq!(after.payload, expected);
    assert_eq!(after.lock_version, before.lock_version + 1);
    assert_eq!(f.storage.fixed_job_input(&f.baseline.id).unwrap(), fixed);
    assert_eq!(f.executed(i), calls);
    let next = f.add(Engine::Asr, true, false);
    f.apply(next, ProfileName::Standard);
    assert_eq!(
        f.storage
            .analysis_preferences()
            .unwrap()
            .payload
            .standard
            .vad_options,
        Some(options)
    );
    let exported = crate::storage::model_profiles::portable::export(
        &f.storage.connection.lock().unwrap(),
        &|| false,
    )
    .unwrap();
    let json = serde_json::to_value(&exported).unwrap();
    assert!(json.to_string().contains("\"enabled\":false"));
    let decoded: crate::storage::model_profiles::portable::Catalog =
        serde_json::from_value(json.clone()).unwrap();
    decoded.validate().unwrap();
    assert_eq!(serde_json::to_value(decoded).unwrap(), json);
    // New jobs seal both the disabled state and all numbers. A real archive
    // restore keeps that state in portable history without selecting models.
    let p = f.storage.analysis_preferences().unwrap().payload.standard;
    let job = crate::transcription::StartRequest {
        meeting_id: f.meeting.clone(),
        operation_id: Uuid::new_v4().to_string(),
        executable_path: p.executable_path.into(),
        model_path: p.model_path.into(),
        vad_model_path: p.vad_model_path.map(Into::into),
        vad_options: p.vad_options,
        backend: p.backend,
        threads: p.threads,
        use_gpu: p.use_gpu,
        profile: "standard".into(),
    }
    .enqueue(&f.storage)
    .unwrap();
    f.storage.finish_job(&job.id, 0, "cancelled", None).unwrap();
    let frozen = f.storage.fixed_job_input(&job.id).unwrap();
    assert_eq!(
        frozen.0.parameters["engine"]["vadOptions"]["enabled"],
        false
    );
    let on = tuning(
        &f,
        next,
        VadOptions {
            enabled: true,
            ..options
        },
    )
    .unwrap();
    crate::model_application::apply(
        &f.storage,
        &f.models(),
        &Uuid::new_v4().to_string(),
        &on,
        &|| false,
    )
    .unwrap();
    assert_eq!(f.storage.fixed_job_input(&job.id).unwrap(), frozen);
    let mut changed = preview.clone();
    changed
        .whisper_vad_options
        .as_mut()
        .unwrap()
        .threshold_milli = 800;
    changed.review_digest.clear();
    changed.review_digest = digest(&changed).unwrap();
    assert!(crate::model_application::apply(
        &f.storage,
        &f.models(),
        &Uuid::new_v4().to_string(),
        &changed,
        &|| false
    )
    .is_err());
}
pub fn vad_tuning_reads_no_weights_of_an_installed_model_and_rejects_changed_ones() {
    use mon_native::file_verification::verification::{physical_hash_bytes, Scope};
    let mut f = Fixture::new();
    f.weights_in_models = true;
    let i = f.add(Engine::Asr, true, false);
    f.apply(i, ProfileName::Standard);
    let record = f.packages[i].record.clone();
    let size = |weight: bool| -> u64 {
        record
            .files
            .iter()
            .filter(|file| file.relative_path.starts_with("models/") == weight)
            .map(|file| file.actual_size)
            .sum()
    };
    assert!(size(true) > 0);
    {
        let _scope = Scope::enter(true).unwrap();
        let preview = tuning(&f, i, no_overlap()).unwrap();
        crate::model_application::apply(
            &f.storage,
            &f.models(),
            &Uuid::new_v4().to_string(),
            &preview,
            &|| false,
        )
        .unwrap();
        // Programs and libraries only.
        assert_eq!(physical_hash_bytes(), size(false));
    }
    let weights = f
        .models()
        .join(&f.packages[i].id)
        .join("models")
        .join("model.bin");
    let mut changed = std::fs::read(&weights).unwrap();
    changed[0] ^= 1;
    // The same size; the new modification time makes it be read again.
    std::thread::sleep(std::time::Duration::from_millis(50));
    std::fs::write(&weights, changed).unwrap();
    assert!(tuning(&f, i, no_overlap()).is_err());
}
pub fn vad_tuning_rejects_foreign_engine_invalid_ranges_and_cancellation() {
    let mut f = Fixture::new();
    let i = f.add(Engine::Sherpa, true, false);
    f.apply(i, ProfileName::Standard);
    assert!(tuning(&f, i, no_overlap()).is_err());
    let i = f.add(Engine::Asr, true, false);
    f.apply(i, ProfileName::Standard);
    assert!(tuning(
        &f,
        i,
        VadOptions {
            min_speech_duration_ms: 2000,
            max_speech_duration_s: 1,
            ..no_overlap()
        }
    )
    .is_err());
    let preview = tuning(&f, i, no_overlap()).unwrap();
    let before = f.storage.analysis_preferences().unwrap();
    assert!(crate::model_application::apply(
        &f.storage,
        &f.models(),
        &Uuid::new_v4().to_string(),
        &preview,
        &|| true
    )
    .is_err());
    assert_eq!(
        f.storage.analysis_preferences().unwrap().payload,
        before.payload
    );
}
