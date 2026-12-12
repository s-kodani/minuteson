//! Hooks for retained tests that need both private storage rows and the crates above
//! storage. `mon-integration-tests` installs one `Suite` before calling the test
//! functions. Product builds leave this module out because they do not enable
//! `test-support`.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use mon_contracts::ProcessingError;
use mon_core::job::TrackSettings;
use mon_models::compatibility::CheckSummary;
use mon_models::engine::asr::{AsrConfig, Descriptor};
use mon_models::engine::llama::LlamaConfig;
use mon_models::engine::resident::Snapshot as ResidentSnapshot;
use mon_models::engine::sherpa::SherpaConfig;
use mon_models::engine::vad::VadOptions;

use crate::storage::analysis_flows::plan::Plan;
use crate::storage::analysis_flows::regeneration::SeparationRequest;
use crate::storage::analysis_flows::AnalysisFlow;
use crate::storage::model_profiles::jobs::Snapshot as ManagedSnapshot;
use crate::storage::model_profiles::{ApplyPreview, ProfileName, ProfileView};
use crate::storage::{JobSnapshot, MinutesJobRequest, Storage};

const MISSING: &str = "統合テストから実行してください";

static SUITE: OnceLock<&'static dyn Suite> = OnceLock::new();

pub fn install(suite: &'static dyn Suite) {
    let _ = SUITE.set(suite);
}

fn suite() -> &'static dyn Suite {
    *SUITE.get().expect(MISSING)
}

#[cfg(target_os = "macos")]
pub trait BootstrapOps {
    fn open_storage(&self) -> Result<Storage, String>;
    fn view(&self) -> Result<(), String>;
}

#[allow(clippy::too_many_arguments)]
pub trait Suite: Send + Sync {
    fn transcription_enqueue(
        &self,
        storage: &Storage,
        meeting_id: &str,
        operation_id: &str,
        engine: AsrConfig,
        profile: &str,
    ) -> Result<JobSnapshot, String>;
    fn transcription_process(
        &self,
        storage: &Storage,
        job_id: &str,
        stopping: &dyn Fn() -> bool,
        progress: &dyn Fn(JobSnapshot),
    ) -> Result<Option<String>, ProcessingError>;
    fn transcription_start(
        &self,
        storage: &Storage,
        request: transcription::StartRequest,
    ) -> Result<JobSnapshot, String>;
    fn transcription_retry(
        &self,
        storage: &Storage,
        request: transcription::RetryRequest,
    ) -> Result<JobSnapshot, String>;
    fn asr_descriptor(&self, config: &AsrConfig) -> Result<Descriptor, String>;
    fn preview(
        &self,
        storage: &Storage,
        models_root: &Path,
        name: ProfileName,
        package: &str,
        review: &str,
        check: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<ApplyPreview, String>;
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
    ) -> Result<ApplyPreview, String>;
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
    ) -> Result<ApplyPreview, String>;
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
    ) -> Result<ApplyPreview, String>;
    fn apply_profile(
        &self,
        storage: &Storage,
        models_root: &Path,
        operation: &str,
        preview: &ApplyPreview,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<ProfileView, String>;
    fn compatibility_check(
        &self,
        storage: &Storage,
        models_root: &Path,
        operation: &str,
        package: &str,
        expected_review: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<CheckSummary, String>;
    fn diarization_enqueue(
        &self,
        storage: &Storage,
        request: MinutesJobRequest,
        engine: SherpaConfig,
        profile: &str,
        tracks: Vec<TrackSettings>,
    ) -> Result<JobSnapshot, String>;
    fn diarization_process(
        &self,
        storage: &Storage,
        job_id: &str,
        stopping: &dyn Fn() -> bool,
        progress: &dyn Fn(JobSnapshot),
    ) -> Result<Option<String>, String>;
    fn diarization_retry(
        &self,
        storage: &Storage,
        request: diarization::RetryRequest,
    ) -> Result<JobSnapshot, String>;
    fn generation_process(
        &self,
        storage: &Storage,
        job_id: &str,
        stopping: &dyn Fn() -> bool,
        progress: &dyn Fn(JobSnapshot),
    ) -> Result<Option<String>, String>;
    fn generation_retry(
        &self,
        storage: &Storage,
        request: generation::RetryRequest,
    ) -> Result<JobSnapshot, String>;
    fn minutes_enqueue_prepared(
        &self,
        storage: &Storage,
        request: MinutesJobRequest,
        engine: LlamaConfig,
        prompt_budget: usize,
        selection: ManagedSnapshot,
    ) -> Result<JobSnapshot, String>;
    fn minutes_enqueue_synthetic(
        &self,
        storage: &Storage,
        request: MinutesJobRequest,
        engine: LlamaConfig,
        name: &str,
        prompt_budget: usize,
        expected: Option<crate::storage::minutes_markdown::MarkdownStamp>,
    ) -> Result<JobSnapshot, String>;
    fn minutes_process(
        &self,
        storage: &Storage,
        job_id: &str,
        stopping: &dyn Fn() -> bool,
        progress: &dyn Fn(JobSnapshot),
    ) -> Result<Option<String>, String>;
    fn prepare_flow(
        &self,
        storage: &Storage,
        profile: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Plan, String>;
    fn advance_flow(
        &self,
        storage: &Storage,
        cancelled: &dyn Fn() -> bool,
        changed: &dyn Fn(AnalysisFlow),
    ) -> Result<(), String>;
    fn prepare_separation(
        &self,
        storage: &Storage,
        profile: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Plan, String>;
    fn separate_flow(
        &self,
        storage: &Storage,
        request: &SeparationRequest,
    ) -> Result<AnalysisFlow, String>;
    #[cfg(target_os = "macos")]
    fn open_bootstrap(&self, config: &Path, legacy: &Path)
        -> Result<Box<dyn BootstrapOps>, String>;
    fn resident_fixture(
        &self,
        steps: &[mon_test_worker::Step],
    ) -> (tempfile::TempDir, PathBuf, ResidentSnapshot);
    fn enter_resident(&self, snapshot: ResidentSnapshot) -> Box<dyn std::any::Any>;
}

pub mod transcription {
    use super::suite;
    use super::*;

    pub mod whisper {
        pub use mon_models::engine::asr::{AsrConfig, Descriptor};
        pub use mon_native::file_verification::Fingerprint;
    }
    pub mod vad {
        pub use mon_models::engine::vad::VadOptions;
    }
    pub fn asr_descriptor(config: &AsrConfig) -> Result<Descriptor, String> {
        suite().asr_descriptor(config)
    }

    pub fn enqueue(
        storage: &crate::storage::Storage,
        meeting_id: &str,
        operation_id: &str,
        engine: whisper::AsrConfig,
        profile: &str,
    ) -> Result<crate::storage::JobSnapshot, String> {
        suite().transcription_enqueue(storage, meeting_id, operation_id, engine, profile)
    }

    pub fn process(
        storage: &crate::storage::Storage,
        job_id: &str,
        stopping: &impl Fn() -> bool,
        progress: &impl Fn(crate::storage::JobSnapshot),
    ) -> Result<Option<String>, ProcessingError> {
        suite().transcription_process(storage, job_id, stopping, progress)
    }

    pub struct StartRequest {
        pub meeting_id: String,
        pub operation_id: String,
        pub executable_path: PathBuf,
        pub model_path: PathBuf,
        pub vad_model_path: Option<PathBuf>,
        pub vad_options: Option<VadOptions>,
        pub backend: Option<mon_models::engine::asr::BackendPreferences>,
        pub threads: u32,
        pub use_gpu: bool,
        pub profile: String,
    }
    impl StartRequest {
        pub fn enqueue(self, storage: &crate::storage::Storage) -> Result<JobSnapshot, String> {
            suite().transcription_start(storage, self)
        }
    }

    pub struct RetryRequest {
        pub meeting_id: String,
        pub job_id: String,
        pub operation_id: String,
        pub expected_spec_hash: String,
    }
    impl RetryRequest {
        pub fn enqueue(self, storage: &crate::storage::Storage) -> Result<JobSnapshot, String> {
            suite().transcription_retry(storage, self)
        }
    }
}

pub mod model_application {
    use super::suite;
    use super::*;

    pub fn preview(
        storage: &Storage,
        models_root: &Path,
        name: ProfileName,
        package: &str,
        review: &str,
        check: &str,
        cancelled: &impl Fn() -> bool,
    ) -> Result<ApplyPreview, String> {
        suite().preview(
            storage,
            models_root,
            name,
            package,
            review,
            check,
            cancelled,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn preview_with_threads(
        storage: &Storage,
        models_root: &Path,
        name: ProfileName,
        package: &str,
        review: &str,
        check: &str,
        diarization_threads: Option<u32>,
        cancelled: &impl Fn() -> bool,
    ) -> Result<ApplyPreview, String> {
        suite().preview_with_threads(
            storage,
            models_root,
            name,
            package,
            review,
            check,
            diarization_threads,
            cancelled,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn preview_with_tuning(
        storage: &Storage,
        models_root: &Path,
        name: ProfileName,
        package: &str,
        review: &str,
        check: &str,
        diarization_threads: Option<u32>,
        diarization_cluster_threshold_milli: Option<u32>,
        cancelled: &impl Fn() -> bool,
    ) -> Result<ApplyPreview, String> {
        suite().preview_with_tuning(
            storage,
            models_root,
            name,
            package,
            review,
            check,
            diarization_threads,
            diarization_cluster_threshold_milli,
            cancelled,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn preview_with_vad(
        storage: &Storage,
        models_root: &Path,
        name: ProfileName,
        package: &str,
        review: &str,
        check: &str,
        diarization_threads: Option<u32>,
        diarization_cluster_threshold_milli: Option<u32>,
        whisper_vad_options: Option<VadOptions>,
        cancelled: &impl Fn() -> bool,
    ) -> Result<ApplyPreview, String> {
        suite().preview_with_vad(
            storage,
            models_root,
            name,
            package,
            review,
            check,
            diarization_threads,
            diarization_cluster_threshold_milli,
            whisper_vad_options,
            cancelled,
        )
    }

    pub fn apply(
        storage: &Storage,
        models_root: &Path,
        operation: &str,
        preview: &ApplyPreview,
        cancelled: &impl Fn() -> bool,
    ) -> Result<ProfileView, String> {
        suite().apply_profile(storage, models_root, operation, preview, cancelled)
    }
}

pub mod model_compatibility {
    use super::suite;
    use super::*;

    pub fn check(
        storage: &Storage,
        models_root: &Path,
        operation: &str,
        package: &str,
        expected_review: &str,
        cancelled: &impl Fn() -> bool,
    ) -> Result<CheckSummary, String> {
        suite().compatibility_check(
            storage,
            models_root,
            operation,
            package,
            expected_review,
            cancelled,
        )
    }
}

pub mod diarization {
    use super::suite;
    use super::*;

    pub use mon_core::job::TrackSettings;

    pub fn enqueue(
        storage: &Storage,
        request: MinutesJobRequest,
        engine: SherpaConfig,
        profile: &str,
        tracks: Vec<TrackSettings>,
    ) -> Result<JobSnapshot, String> {
        suite().diarization_enqueue(storage, request, engine, profile, tracks)
    }

    pub fn process(
        storage: &Storage,
        job_id: &str,
        stopping: &impl Fn() -> bool,
        progress: &impl Fn(JobSnapshot),
    ) -> Result<Option<String>, String> {
        suite().diarization_process(storage, job_id, stopping, progress)
    }

    pub struct RetryRequest {
        pub meeting_id: String,
        pub job_id: String,
        pub operation_id: String,
        pub expected_spec_hash: String,
    }
    impl RetryRequest {
        pub fn enqueue(self, storage: &Storage) -> Result<JobSnapshot, String> {
            suite().diarization_retry(storage, self)
        }
    }
}

pub mod generation {
    use super::suite;
    use super::*;

    pub use crate::storage::minutes_input::MinutesStartRequest as StartRequest;

    pub struct RetryRequest {
        pub meeting_id: String,
        pub job_id: String,
        pub operation_id: String,
        pub expected_spec_hash: String,
    }
    impl RetryRequest {
        pub fn enqueue(self, storage: &Storage) -> Result<JobSnapshot, String> {
            suite().generation_retry(storage, self)
        }
    }

    pub fn process(
        storage: &Storage,
        job_id: &str,
        stopping: &impl Fn() -> bool,
        progress: &impl Fn(JobSnapshot),
    ) -> Result<Option<String>, String> {
        suite().generation_process(storage, job_id, stopping, progress)
    }

    pub mod markdown_job {
        use super::suite;
        use super::*;

        pub fn enqueue_prepared_synthetic(
            storage: &Storage,
            request: MinutesJobRequest,
            engine: LlamaConfig,
            prompt_budget: usize,
            selection: ManagedSnapshot,
        ) -> Result<JobSnapshot, String> {
            suite().minutes_enqueue_prepared(storage, request, engine, prompt_budget, selection)
        }

        pub fn enqueue_synthetic(
            storage: &Storage,
            request: MinutesJobRequest,
            engine: LlamaConfig,
            name: &str,
            prompt_budget: usize,
            expected: Option<crate::storage::minutes_markdown::MarkdownStamp>,
        ) -> Result<JobSnapshot, String> {
            suite().minutes_enqueue_synthetic(
                storage,
                request,
                engine,
                name,
                prompt_budget,
                expected,
            )
        }

        pub fn process(
            storage: &Storage,
            job_id: &str,
            stopping: &impl Fn() -> bool,
            progress: &impl Fn(JobSnapshot),
        ) -> Result<Option<String>, String> {
            suite().minutes_process(storage, job_id, stopping, progress)
        }
    }
}

pub mod analysis_flow {
    use super::suite;
    use super::*;

    pub fn prepare(
        storage: &Storage,
        profile: &str,
        cancelled: &impl Fn() -> bool,
    ) -> Result<Plan, String> {
        suite().prepare_flow(storage, profile, cancelled)
    }

    pub fn prepare_separation(
        storage: &Storage,
        profile: &str,
        cancelled: &impl Fn() -> bool,
    ) -> Result<Plan, String> {
        suite().prepare_separation(storage, profile, cancelled)
    }

    pub fn separate(
        storage: &Storage,
        request: &SeparationRequest,
    ) -> Result<AnalysisFlow, String> {
        suite().separate_flow(storage, request)
    }

    pub fn advance(
        storage: &Storage,
        cancelled: &impl Fn() -> bool,
        changed: &impl Fn(AnalysisFlow),
    ) -> Result<(), String> {
        suite().advance_flow(storage, cancelled, changed)
    }
}

#[cfg(target_os = "macos")]
pub mod bootstrap {
    use super::suite;
    use super::*;

    pub struct Bootstrap {
        inner: Box<dyn BootstrapOps>,
    }
    impl Bootstrap {
        pub fn open(config: &Path, legacy: &Path) -> Result<Self, String> {
            Ok(Self {
                inner: suite().open_bootstrap(config, legacy)?,
            })
        }
        pub fn open_storage(&self) -> Result<Storage, String> {
            self.inner.open_storage()
        }
        pub fn view(&self) -> Result<(), String> {
            self.inner.view()
        }
    }
}

pub mod local_engine {
    pub mod resident {
        pub mod tests {
            use super::super::super::{suite, ResidentSnapshot};
            use std::path::PathBuf;

            pub fn fixture(
                steps: &[mon_test_worker::Step],
            ) -> (tempfile::TempDir, PathBuf, ResidentSnapshot) {
                suite().resident_fixture(steps)
            }

            pub struct Admission {
                _guard: Box<dyn std::any::Any>,
            }
            impl Admission {
                pub fn enter(snapshot: ResidentSnapshot) -> Self {
                    Self {
                        _guard: suite().enter_resident(snapshot),
                    }
                }
            }
        }
    }
}
