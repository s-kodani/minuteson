use super::*;
use crate::local_engine::{resident, Fingerprint};
use mon_models::compatibility::{artifacts, check_cancelled, verify_package, CHECK_THREADS};
use mon_models::placement::files::fs::Directory;
use std::io::Write;
use std::time::{Duration, Instant};

fn fingerprints(record: &PlacementRecord, directory: &Path, role: Role) -> Vec<Fingerprint> {
    record
        .files
        .iter()
        .filter(|file| file.role == role)
        .map(|file| Fingerprint {
            path: directory.join(&file.relative_path),
            size: file.actual_size,
            sha256: file.actual_hash.clone(),
        })
        .collect()
}
fn one(record: &PlacementRecord, directory: &Path, role: Role) -> Result<Fingerprint, String> {
    let files = fingerprints(record, directory, role);
    if files.len() != 1 {
        return Err("互換性確認に必要なモデル構成がありません".into());
    }
    Ok(files.into_iter().next().unwrap())
}
fn wave(directory: &Directory) -> Result<(), String> {
    let (mut file, parent) = directory.create("input.wav")?;
    let frames = 160_000_u32;
    let mut bytes = Vec::with_capacity(44 + frames as usize * 2);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + frames * 2).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16_u32.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&16000_u32.to_le_bytes());
    bytes.extend_from_slice(&32000_u32.to_le_bytes());
    bytes.extend_from_slice(&2_u16.to_le_bytes());
    bytes.extend_from_slice(&16_u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&(frames * 2).to_le_bytes());
    bytes.resize(44 + frames as usize * 2, 0);
    file.write_all(&bytes).map_err(|e| e.to_string())?;
    file.sync_all().map_err(|e| e.to_string())?;
    parent.sync()
}
fn run(
    record: &PlacementRecord,
    package: &Path,
    directory: &Directory,
    timeout: Duration,
    cancelled: &impl Fn() -> bool,
) -> Result<(), String> {
    check_cancelled(cancelled)?;
    // Absent unless the package has a program of its own.
    let executable = fingerprints(record, package, Role::Executable)
        .into_iter()
        .next();
    match record.manifest.engine {
        Engine::Whisper => {
            wave(directory)?;
            let config = crate::transcription::asr::AsrConfig {
                backend: None,
                executable,
                model: one(record, package, Role::Asr)?,
                vad_model: fingerprints(record, package, Role::Vad).into_iter().next(),
                vad_options: record
                    .files
                    .iter()
                    .any(|f| f.role == Role::Vad)
                    .then(Default::default),
                threads: CHECK_THREADS,
                use_gpu: false,
            };
            config.verify(cancelled)?;
            crate::transcription::whisper::run_unit(
                &config,
                directory.path(),
                10_000_000,
                timeout,
                cancelled,
            )?
            .ok_or("モデル互換性確認を取り消しました")?;
        }
        Engine::Asr => {
            wave(directory)?;
            let backend = record
                .manifest
                .backend
                .as_ref()
                .ok_or("ASRバックエンドがありません")?;
            let capture = |relative: &String| -> Result<_, String> {
                Fingerprint::capture_retained(&package.join(relative), cancelled)
            };
            let mut config = crate::transcription::asr::AsrConfig {
                executable,
                model: one(record, package, Role::Asr)?,
                vad_model: fingerprints(record, package, Role::Vad).into_iter().next(),
                vad_options: Some(Default::default()),
                threads: CHECK_THREADS,
                use_gpu: false,
                backend: Some(crate::transcription::asr::BackendBinding {
                    id: backend.id.clone(),
                    files: backend
                        .files
                        .iter()
                        .map(|(k, p)| Ok((k.clone(), capture(p)?)))
                        .collect::<Result<_, String>>()?,
                }),
            };
            let adapter = crate::transcription::asr::adapter(&config)?;
            config.vad_options = Some(adapter.descriptor().default_vad);
            config.verify(cancelled)?;
            adapter
                .recognize(&config, directory.path(), 10_000_000, cancelled)?
                .ok_or("ASR動作確認を取り消しました")?;
        }
        Engine::Sherpa => {
            wave(directory)?;
            let config = crate::diarization::sherpa::SherpaConfig::from_fingerprints(
                executable,
                one(record, package, Role::Segmentation)?,
                one(record, package, Role::SpeakerEmbedding)?,
                fingerprints(record, package, Role::RuntimeLibrary),
                crate::diarization::sherpa::SherpaSettings {
                    threads: CHECK_THREADS,
                    cluster_threshold_milli: 500,
                    window_shift_milli: 500,
                    min_duration_on_ms: 300,
                    min_duration_off_ms: 500,
                },
            )
            .with_backend(record.manifest.backend.as_ref().map(|b| b.id.clone()))?;
            crate::diarization::backend::run_installation_check(
                &config,
                directory.path(),
                10_000_000,
                timeout,
                cancelled,
            )?
            .ok_or("モデル互換性確認を取り消しました")?;
        }
        Engine::Llama => {
            let config = crate::generation::llama::LlamaConfig {
                executable,
                model: one(record, package, Role::Llm)?,
                threads: CHECK_THREADS,
                context_tokens: 2048,
                prediction_tokens: 64,
                gpu_layers: 0,
                seed: 42,
            };
            let schema = serde_json::json!({"type":"object","properties":{"ok":{"type":"boolean","const":true}},"required":["ok"],"additionalProperties":false});
            let result = crate::generation::llama::run_compatibility_check(
                &config,
                directory.path(),
                "Return the exact JSON object required by the schema. This is a local compatibility test.",
                "Return {\"ok\":true}.",
                &schema,
                timeout,
                cancelled,
            )?
            .ok_or("モデル互換性確認を取り消しました")?;
            if result != serde_json::json!({"ok":true}) {
                return Err("議事録エンジンが固定schemaの確認結果を返しませんでした".into());
            }
        }
    }
    check_cancelled(cancelled)
}
/// A check runs on the same resident worker as a meeting job, so that its
/// success means the job can run this package.
fn resident_session(
    manifest: &mon_models::package::PackageManifest,
    runtime_root: &Path,
) -> Result<Option<resident::Scope>, String> {
    let worker = match manifest.engine {
        Engine::Whisper => "whisper",
        Engine::Asr => {
            let backend = manifest
                .backend
                .as_ref()
                .ok_or("ASRバックエンドがありません")?;
            mon_models::engine::asr::descriptor(&backend.id)?.worker
        }
        Engine::Llama => "llama",
        // Nemotron runs both jobs and checks through its own bundled helper.
        Engine::Sherpa if manifest.backend.is_some() => return Ok(None),
        Engine::Sherpa => "sherpa",
    };
    let runtime = resident::prepare(runtime_root, worker)?;
    resident::Scope::enter(runtime_root, runtime.as_ref()).map(Some)
}
/// The longest a check of this engine may take. The minutes check bounds the
/// time without output, and on a CPU without AVX2 a large model takes tens of
/// seconds or more before its first output.
pub(super) fn limit(engine: Engine) -> Duration {
    match engine {
        Engine::Llama => Duration::from_secs(300),
        Engine::Whisper | Engine::Asr | Engine::Sherpa => Duration::from_secs(120),
    }
}
pub(super) fn check(
    storage: &Storage,
    models_root: &Path,
    operation: &str,
    package: &str,
    expected_review: &str,
    timeout: Duration,
    cancelled: &impl Fn() -> bool,
) -> Result<CheckSummary, String> {
    if !canonical_id(operation) || timeout.is_zero() || timeout > limit(Engine::Llama) {
        return Err("互換性確認の操作ID・制限時間が不正です".into());
    }
    check_cancelled(cancelled)?;
    let record = storage.model_package_for_check(package, expected_review)?;
    if let Some((summary, _)) = storage.model_check_record(operation)? {
        if summary.package_id != record.package_id
            || summary.review_hash != record.review_hash
            || summary.state != CheckState::Succeeded
        {
            return Err(
                "この操作は再利用できません。新しい操作として互換性を確認してください".into(),
            );
        }
        storage.verify_model_check_success(
            models_root,
            operation,
            package,
            expected_review,
            cancelled,
        )?;
        return Ok(summary);
    }
    storage.begin_model_check(operation, &record)?;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
        || -> Result<ProbeReport, String> {
            let started = Instant::now();
            let package = verify_package(models_root, &record, cancelled)?;
            let root = Directory::root(
                &package
                    .parent()
                    .and_then(|p| p.parent())
                    .ok_or("モデル管理領域の親がありません")?
                    .join("model-checks"),
            )?;
            if root.available()? < 64 * 1024 * 1024 {
                return Err("互換性の試行・ログ領域の空き容量が不足しています".into());
            }
            let directory = root.child(operation, true)?;
            {
                let _session = resident_session(&record.manifest, storage.root())?;
                let timeout = timeout.min(limit(record.manifest.engine));
                run(&record, &package, &directory, timeout, cancelled)?;
            }
            root.verify()?;
            directory.verify()?;
            directory.sync()?;
            verify_package(models_root, &record, cancelled)?;
            let report = ProbeReport {
                schema_version: 1,
                operation_id: operation.into(),
                package_id: record.package_id.clone(),
                review_hash: record.review_hash.clone(),
                engine: record.manifest.engine,
                declared_engine_version: record.manifest.engine_version.clone(),
                adapter_revision: 1,
                settings: package_settings(&record.manifest),
                artifacts: artifacts(directory.path(), &record, cancelled)?,
                elapsed_ms: u64::try_from(started.elapsed().as_millis())
                    .map_err(|e| e.to_string())?,
            };
            report.validate(&record)?;
            check_cancelled(cancelled)?;
            root.verify()?;
            directory.verify()?;
            Ok(report)
        },
    ))
    .unwrap_or_else(|_| Err("モデル互換性の確認処理が予期せず停止しました".into()));
    match result {
        Ok(report) if !cancelled() => storage.finish_model_check(
            operation,
            &record,
            Some(&report),
            CheckState::Succeeded,
            None,
        ),
        Ok(_) => storage.finish_model_check(
            operation,
            &record,
            None,
            CheckState::Cancelled,
            Some("モデル互換性確認を取り消しました"),
        ),
        Err(error) => storage.finish_model_check(
            operation,
            &record,
            None,
            if cancelled() {
                CheckState::Cancelled
            } else {
                CheckState::Failed
            },
            Some(&error),
        ),
    }
}
