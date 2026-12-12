//! Connects retained mon-storage tests to the product implementations the Desktop
//! application calls. Every method here runs the real one.
use std::path::{Path, PathBuf};

use mon_contracts::ProcessingError;
use mon_core::job::TrackSettings;
use mon_models::compatibility::CheckSummary;
use mon_models::engine::asr::{AsrConfig, Descriptor};
use mon_models::engine::llama::LlamaConfig;
use mon_models::engine::resident::Snapshot as ResidentSnapshot;
use mon_models::engine::sherpa::SherpaConfig;
use mon_models::engine::vad::VadOptions;
#[cfg(target_os = "macos")]
use mon_storage::desktop_suite::BootstrapOps;
use mon_storage::desktop_suite::Suite;
use mon_storage::storage::analysis_flows::plan::Plan;
use mon_storage::storage::analysis_flows::AnalysisFlow;
use mon_storage::storage::model_profiles::jobs::Snapshot as ManagedSnapshot;
use mon_storage::storage::model_profiles::{ApplyPreview, ProfileName, ProfileView};
use mon_storage::storage::{JobSnapshot, MinutesJobRequest, Storage};

pub fn install() {
    mon_storage::desktop_suite::install(&Real);
}

struct Real;

#[cfg(target_os = "macos")]
struct Opened(mon_startup::bootstrap::Bootstrap);

#[cfg(target_os = "macos")]
impl BootstrapOps for Opened {
    fn open_storage(&self) -> Result<Storage, String> {
        self.0.open_storage()
    }
    fn view(&self) -> Result<(), String> {
        self.0.view().map(|_| ())
    }
}

#[allow(clippy::too_many_arguments)]
impl Suite for Real {
    fn transcription_enqueue(
        &self,
        storage: &Storage,
        meeting_id: &str,
        operation_id: &str,
        engine: AsrConfig,
        profile: &str,
    ) -> Result<JobSnapshot, String> {
        mon_processing::transcription::enqueue(storage, meeting_id, operation_id, engine, profile)
    }

    fn transcription_process(
        &self,
        storage: &Storage,
        job_id: &str,
        stopping: &dyn Fn() -> bool,
        progress: &dyn Fn(JobSnapshot),
    ) -> Result<Option<String>, ProcessingError> {
        mon_processing::transcription::process(storage, job_id, &|| stopping(), &|job| {
            progress(job)
        })
    }

    fn transcription_start(
        &self,
        storage: &Storage,
        request: mon_storage::desktop_suite::transcription::StartRequest,
    ) -> Result<JobSnapshot, String> {
        mon_processing::transcription::StartRequest {
            meeting_id: request.meeting_id,
            operation_id: request.operation_id,
            executable_path: request.executable_path,
            model_path: request.model_path,
            vad_model_path: request.vad_model_path,
            vad_options: request.vad_options,
            backend: request.backend,
            threads: request.threads,
            use_gpu: request.use_gpu,
            profile: request.profile,
        }
        .enqueue(storage)
    }

    fn transcription_retry(
        &self,
        storage: &Storage,
        request: mon_storage::desktop_suite::transcription::RetryRequest,
    ) -> Result<JobSnapshot, String> {
        mon_processing::transcription::RetryRequest {
            meeting_id: request.meeting_id,
            job_id: request.job_id,
            operation_id: request.operation_id,
            expected_spec_hash: request.expected_spec_hash,
        }
        .enqueue(storage)
    }

    fn asr_descriptor(&self, config: &AsrConfig) -> Result<Descriptor, String> {
        Ok(mon_processing::transcription::asr::adapter(config)?.descriptor())
    }

    fn preview(
        &self,
        storage: &Storage,
        models_root: &Path,
        name: ProfileName,
        package: &str,
        review: &str,
        check: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<ApplyPreview, String> {
        mon_storage::storage::model_application::preview(
            storage,
            models_root,
            name,
            package,
            review,
            check,
            &|| cancelled(),
        )
    }

    fn preview_with_threads(
        &self,
        storage: &Storage,
        models_root: &Path,
        name: ProfileName,
        package: &str,
        review: &str,
        check: &str,
        diarization_threads: Option<u32>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<ApplyPreview, String> {
        mon_storage::storage::model_application::preview_with_threads(
            storage,
            models_root,
            name,
            package,
            review,
            check,
            diarization_threads,
            &|| cancelled(),
        )
    }

    fn preview_with_tuning(
        &self,
        storage: &Storage,
        models_root: &Path,
        name: ProfileName,
        package: &str,
        review: &str,
        check: &str,
        diarization_threads: Option<u32>,
        diarization_cluster_threshold_milli: Option<u32>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<ApplyPreview, String> {
        mon_storage::storage::model_application::preview_with_tuning(
            storage,
            models_root,
            name,
            package,
            review,
            check,
            diarization_threads,
            diarization_cluster_threshold_milli,
            &|| cancelled(),
        )
    }

    fn preview_with_vad(
        &self,
        storage: &Storage,
        models_root: &Path,
        name: ProfileName,
        package: &str,
        review: &str,
        check: &str,
        diarization_threads: Option<u32>,
        diarization_cluster_threshold_milli: Option<u32>,
        whisper_vad_options: Option<VadOptions>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<ApplyPreview, String> {
        mon_storage::storage::model_application::preview_with_vad(
            storage,
            models_root,
            name,
            package,
            review,
            check,
            diarization_threads,
            diarization_cluster_threshold_milli,
            whisper_vad_options,
            &|| cancelled(),
        )
    }

    fn apply_profile(
        &self,
        storage: &Storage,
        models_root: &Path,
        operation: &str,
        preview: &ApplyPreview,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<ProfileView, String> {
        mon_storage::storage::model_application::apply(
            storage,
            models_root,
            operation,
            preview,
            &|| cancelled(),
        )
    }

    fn compatibility_check(
        &self,
        storage: &Storage,
        models_root: &Path,
        operation: &str,
        package: &str,
        expected_review: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<CheckSummary, String> {
        mon_processing::model_compatibility::check(
            storage,
            models_root,
            operation,
            package,
            expected_review,
            &|| cancelled(),
        )
    }

    fn diarization_enqueue(
        &self,
        storage: &Storage,
        request: MinutesJobRequest,
        engine: SherpaConfig,
        profile: &str,
        tracks: Vec<TrackSettings>,
    ) -> Result<JobSnapshot, String> {
        mon_processing::diarization::enqueue(storage, request, engine, profile, tracks)
    }

    fn diarization_process(
        &self,
        storage: &Storage,
        job_id: &str,
        stopping: &dyn Fn() -> bool,
        progress: &dyn Fn(JobSnapshot),
    ) -> Result<Option<String>, String> {
        mon_processing::diarization::process(storage, job_id, &|| stopping(), &|job| progress(job))
    }

    fn diarization_retry(
        &self,
        storage: &Storage,
        request: mon_storage::desktop_suite::diarization::RetryRequest,
    ) -> Result<JobSnapshot, String> {
        mon_processing::diarization::RetryRequest {
            meeting_id: request.meeting_id,
            job_id: request.job_id,
            operation_id: request.operation_id,
            expected_spec_hash: request.expected_spec_hash,
        }
        .enqueue(storage)
    }

    fn generation_process(
        &self,
        storage: &Storage,
        job_id: &str,
        stopping: &dyn Fn() -> bool,
        progress: &dyn Fn(JobSnapshot),
    ) -> Result<Option<String>, String> {
        mon_processing::generation::process(storage, job_id, &|| stopping(), &|job| progress(job))
    }

    fn generation_retry(
        &self,
        storage: &Storage,
        request: mon_storage::desktop_suite::generation::RetryRequest,
    ) -> Result<JobSnapshot, String> {
        mon_processing::generation::RetryRequest {
            meeting_id: request.meeting_id,
            job_id: request.job_id,
            operation_id: request.operation_id,
            expected_spec_hash: request.expected_spec_hash,
        }
        .enqueue(storage)
    }

    fn minutes_enqueue_prepared(
        &self,
        storage: &Storage,
        request: MinutesJobRequest,
        engine: LlamaConfig,
        prompt_budget: usize,
        selection: ManagedSnapshot,
    ) -> Result<JobSnapshot, String> {
        mon_processing::generation::markdown_job::enqueue_prepared_synthetic(
            storage,
            request,
            engine,
            prompt_budget,
            selection,
        )
    }

    fn minutes_enqueue_synthetic(
        &self,
        storage: &Storage,
        request: MinutesJobRequest,
        engine: LlamaConfig,
        name: &str,
        prompt_budget: usize,
        expected: Option<mon_storage::storage::minutes_markdown::MarkdownStamp>,
    ) -> Result<JobSnapshot, String> {
        mon_processing::generation::markdown_job::enqueue_synthetic(
            storage,
            request,
            engine,
            name,
            prompt_budget,
            expected,
        )
    }

    fn minutes_process(
        &self,
        storage: &Storage,
        job_id: &str,
        stopping: &dyn Fn() -> bool,
        progress: &dyn Fn(JobSnapshot),
    ) -> Result<Option<String>, String> {
        mon_processing::generation::markdown_job::process(storage, job_id, &|| stopping(), &|job| {
            progress(job)
        })
    }

    fn prepare_flow(
        &self,
        storage: &Storage,
        profile: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Plan, String> {
        mon_processing::analysis_flow::prepare(storage, profile, &|| cancelled())
    }

    fn prepare_separation(
        &self,
        storage: &Storage,
        profile: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Plan, String> {
        mon_processing::analysis_flow::prepare_separation(storage, profile, &|| cancelled())
    }

    fn separate_flow(
        &self,
        storage: &Storage,
        request: &mon_storage::storage::analysis_flows::regeneration::SeparationRequest,
    ) -> Result<AnalysisFlow, String> {
        mon_processing::analysis_flow::separate(storage, request, &|| false)
    }

    fn advance_flow(
        &self,
        storage: &Storage,
        cancelled: &dyn Fn() -> bool,
        changed: &dyn Fn(AnalysisFlow),
    ) -> Result<(), String> {
        mon_processing::analysis_flow::advance(storage, &|| cancelled(), &|flow| changed(flow))
    }

    #[cfg(target_os = "macos")]
    fn open_bootstrap(
        &self,
        config: &Path,
        legacy: &Path,
    ) -> Result<Box<dyn BootstrapOps>, String> {
        Ok(Box::new(Opened(mon_startup::bootstrap::Bootstrap::open(
            config, legacy,
        )?)))
    }

    fn resident_fixture(
        &self,
        steps: &[mon_test_worker::Step],
    ) -> (tempfile::TempDir, PathBuf, ResidentSnapshot) {
        mon_processing::local_engine::resident::test_support::fixture(steps)
    }

    fn enter_resident(&self, snapshot: ResidentSnapshot) -> Box<dyn std::any::Any> {
        Box::new(mon_processing::local_engine::resident::test_support::Admission::enter(snapshot))
    }
}
