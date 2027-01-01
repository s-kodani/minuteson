//! Serialized contracts shared by the desktop, UI generator and native helpers.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

mod command_table;
pub use command_table::command_policy;

/// command_registry.json の分類。画面ごとの受付と失敗の分類は、ここだけを見る。
#[derive(Clone, Copy, Debug)]
pub struct CommandPolicy {
    pub roles: &'static [&'static str],
    /// 保存データを変えない呼び出し。失敗は画面がそのまま再試行できる。
    pub read: bool,
    /// 保存先の確認が必要で、閲覧だけを許している間も受け付ける。
    pub while_read_only: bool,
    pub during_reset: bool,
    pub during_salvage: bool,
}
impl CommandPolicy {
    pub fn permits(&self, role: &str) -> bool {
        self.roles.contains(&role)
    }
}

macro_rules! wire_enum {
    ($name:ident { $($variant:ident => $wire:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
        pub enum $name { $(#[serde(rename=$wire)] $variant),+ }
        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];
            pub const fn as_str(self) -> &'static str { match self { $(Self::$variant => $wire),+ } }
        }
        impl std::str::FromStr for $name {
            type Err = String;
            fn from_str(value: &str) -> Result<Self, String> {
                match value { $($wire => Ok(Self::$variant)),+, _ => Err(format!("unknown {}: {value}", stringify!($name))) }
            }
        }
        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(self.as_str()) }
        }
        impl std::ops::Deref for $name { type Target = str; fn deref(&self) -> &str { self.as_str() } }
        impl PartialEq<&str> for $name { fn eq(&self, rhs: &&str) -> bool { self.as_str() == *rhs } }
        impl PartialEq<$name> for &str { fn eq(&self, rhs: &$name) -> bool { *self == rhs.as_str() } }
        impl From<$name> for String { fn from(value: $name) -> Self { value.as_str().to_owned() } }
    };
}

wire_enum!(JobKind {
    Transcription => "transcription", Diarization => "diarization", MinutesGeneration => "minutes_generation",
    VoiceRegistration => "voice_registration", VoiceMatching => "voice_matching", SpeakerCompletion => "speaker_completion"
});
// Each property matches every kind, so that a kind that is added does not
// compile until it answers all of them. SQL builds its lists from these.
impl JobKind {
    pub const fn needs_audio(self) -> bool {
        match self {
            Self::MinutesGeneration => false,
            Self::Transcription
            | Self::Diarization
            | Self::VoiceRegistration
            | Self::VoiceMatching
            | Self::SpeakerCompletion => true,
        }
    }
    pub const fn needs_analysis(self) -> bool {
        match self {
            Self::Transcription => false,
            Self::Diarization
            | Self::MinutesGeneration
            | Self::VoiceRegistration
            | Self::VoiceMatching
            | Self::SpeakerCompletion => true,
        }
    }
    /// Its result is a new revision of the transcript.
    pub const fn revises_transcript(self) -> bool {
        match self {
            Self::Transcription | Self::Diarization => true,
            Self::MinutesGeneration
            | Self::VoiceRegistration
            | Self::VoiceMatching
            | Self::SpeakerCompletion => false,
        }
    }
    /// It reads or applies voice features.
    pub const fn uses_voices(self) -> bool {
        match self {
            Self::VoiceRegistration | Self::VoiceMatching | Self::SpeakerCompletion => true,
            Self::Transcription | Self::Diarization | Self::MinutesGeneration => false,
        }
    }
    /// The files that it worked with are removed once it has ended.
    pub const fn cleans_up_work_files(self) -> bool {
        match self {
            Self::Transcription | Self::Diarization | Self::MinutesGeneration => true,
            Self::VoiceRegistration | Self::VoiceMatching | Self::SpeakerCompletion => false,
        }
    }
    /// The app queues it by itself after a speaker separation.
    pub const fn follows_diarization(self) -> bool {
        match self {
            Self::VoiceMatching | Self::SpeakerCompletion => true,
            Self::Transcription
            | Self::Diarization
            | Self::MinutesGeneration
            | Self::VoiceRegistration => false,
        }
    }
    /// While it runs, it reports finer progress than its completed units.
    pub const fn reports_execution_progress(self) -> bool {
        match self {
            // Text generation reports through its own runtime events.
            Self::MinutesGeneration => false,
            Self::Transcription
            | Self::Diarization
            | Self::VoiceRegistration
            | Self::VoiceMatching
            | Self::SpeakerCompletion => true,
        }
    }
    pub const fn parameter_path(self) -> &'static [&'static str] {
        match self {
            Self::Transcription | Self::Diarization => &["schemaVersion"],
            Self::MinutesGeneration => &["generation", "schemaVersion"],
            Self::VoiceRegistration | Self::VoiceMatching => &["voice", "schemaVersion"],
            Self::SpeakerCompletion => &["completion", "schemaVersion"],
        }
    }
    pub const fn format(self) -> u32 {
        match self {
            Self::Transcription => 4,
            Self::Diarization => 3,
            Self::MinutesGeneration => 9,
            Self::VoiceRegistration | Self::VoiceMatching => 4,
            Self::SpeakerCompletion => 2,
        }
    }
    pub const fn failure_code(self) -> &'static str {
        match self {
            Self::Transcription => "transcription_failed",
            Self::Diarization => "diarization_failed",
            Self::MinutesGeneration => "minutes_generation_failed",
            Self::VoiceRegistration | Self::VoiceMatching => "voice_processing_failed",
            Self::SpeakerCompletion => "speaker_completion_failed",
        }
    }
}
wire_enum!(JobState { Queued => "queued", Running => "running", Pausing => "pausing", Paused => "paused", Succeeded => "succeeded", Failed => "failed", Cancelled => "cancelled", Interrupted => "interrupted" });
// A job that has not `ended` is unfinished: it is queued, running or can resume.
impl JobState {
    /// A worker runs it, or has yet to stop.
    pub const fn executing(self) -> bool {
        match self {
            Self::Running | Self::Pausing => true,
            Self::Queued
            | Self::Paused
            | Self::Succeeded
            | Self::Failed
            | Self::Cancelled
            | Self::Interrupted => false,
        }
    }
    /// It is waiting for a worker, running or paused.
    pub const fn going(self) -> bool {
        match self {
            Self::Queued | Self::Running | Self::Pausing | Self::Paused => true,
            Self::Succeeded | Self::Failed | Self::Cancelled | Self::Interrupted => false,
        }
    }
    /// It will not run again. A retry is a new job.
    pub const fn ended(self) -> bool {
        match self {
            Self::Succeeded | Self::Failed | Self::Cancelled => true,
            Self::Queued | Self::Running | Self::Pausing | Self::Paused | Self::Interrupted => {
                false
            }
        }
    }
}
wire_enum!(PauseReason { User => "user", Recording => "recording", Exit => "exit" });
wire_enum!(WindowRole { Main => "main", Recorder => "recorder", RecordingConfirmation => "recording-confirmation", StartupAttention => "startup-attention" });
wire_enum!(Platform { Macos => "macos", Windows => "windows", Other => "other" });
wire_enum!(MeetingBodyPart { Transcript => "transcript", Minutes => "minutes" });
wire_enum!(MinutesRuntimePhase {
    Verifying => "verifying", Starting => "starting", Input => "input", Generating => "generating", Saving => "saving"
});
wire_enum!(MinutesRuntimeBackend { Cpu => "cpu", Metal => "metal", Vulkan => "vulkan" });
// データ操作の状態のうち、受付と後処理の判断に使うもの。画面へ渡す状態には、
// 保存側が知らせる進み具合の名前（`deleting_files` など）もそのまま入る。
wire_enum!(DataOperationPhase {
    Idle => "idle", Choosing => "choosing", Verifying => "verifying", Publishing => "publishing",
    Ready => "ready", Completed => "completed", Failed => "failed", Cancelling => "cancelling",
    Cancelled => "cancelled", Discarding => "discarding", Attention => "attention"
});

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct MinutesRuntimeProgress {
    pub job_id: String,
    pub spec_hash: String,
    #[schemars(range(min = 0))]
    pub attempt: i64,
    pub unit_index: u64,
    pub invocation: String,
    pub invocation_order: u64,
    #[schemars(range(min = 0))]
    pub started_at_utc_ms: i64,
    pub sequence: u64,
    pub phase: MinutesRuntimePhase,
    pub merge: bool,
    pub backend: Option<MinutesRuntimeBackend>,
    pub elapsed_ms: u64,
    /// 現在の実行回の標準出力に書かれた生バイト数。JSON の構文も含む。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_bytes: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct MeetingBodyReview {
    pub text: String,
    pub complete: bool,
}
wire_enum!(SalvageSourceCleanupState {
    Available => "available",
    Interrupted => "interrupted",
    Completed => "completed"
});

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SalvageSourceCleanup {
    pub source_root: String,
    pub database_files: u32,
    pub audio_files: u32,
    /// Audio targets left in place because their original identity could no longer be verified.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retained_audio_files: Option<u32>,
    pub state: SalvageSourceCleanupState,
}

wire_enum!(AppUpdateChannel { WindowsStore => "windows_store", MacosRelease => "macos_release", Unsupported => "unsupported" });
wire_enum!(AppUpdateState { NotChecked => "not_checked", Checking => "checking", Available => "available", Downloading => "downloading", Ready => "ready", Installing => "installing", Failed => "failed", NoUpdate => "no_update", Unavailable => "unavailable", Unsupported => "unsupported" });

/// Availability is distinct from downloading, registration and installation.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct AppUpdateStatus {
    pub revision: u64,
    pub channel: AppUpdateChannel,
    pub state: AppUpdateState,
    pub current_version: String,
    pub update_available: bool,
    pub available_version: Option<String>,
    pub checked_at_ms: Option<u64>,
    pub error_message: Option<String>,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
}
wire_enum!(RetryDisposition { NotStarted => "not_started", Reconcile => "reconcile", Retry => "retry", Never => "never" });

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct AppError {
    pub code: String,
    pub message: String,
    pub operation_id: Option<String>,
    pub retry_disposition: RetryDisposition,
}
impl std::fmt::Display for AppError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for AppError {}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeletionKind {
    Meeting,
    Model,
    Audio,
}
impl AppError {
    pub fn not_started(
        kind: DeletionKind,
        message: impl Into<String>,
        operation_id: Option<String>,
    ) -> Self {
        Self {
            code: match kind {
                DeletionKind::Meeting => "meeting_deletion_not_started",
                DeletionKind::Model => "model_deletion_not_started",
                DeletionKind::Audio => "audio_deletion_not_started",
            }
            .into(),
            message: message.into(),
            operation_id,
            retry_disposition: RetryDisposition::NotStarted,
        }
    }
    pub fn from_command(command: &str, message: String) -> Self {
        let read = command_policy(command).is_some_and(|policy| policy.read);
        Self {
            code: if read {
                "read_failed"
            } else {
                "operation_result_unknown"
            }
            .into(),
            message,
            operation_id: None,
            retry_disposition: if read {
                RetryDisposition::Retry
            } else {
                RetryDisposition::Reconcile
            },
        }
    }
}
// Unclassified domain failures are always conservative. Only a typed admission
// branch can prove NotStarted; display text is never interpreted as control.
impl From<String> for AppError {
    fn from(message: String) -> Self {
        Self::from_command("", message)
    }
}
impl From<&str> for AppError {
    fn from(message: &str) -> Self {
        Self::from(message.to_owned())
    }
}
impl From<AppError> for String {
    fn from(error: AppError) -> String {
        error.message
    }
}

/// Algorithm control never depends on a translated or wrapped display string.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProcessingError {
    QualityRejected {
        message: String,
        reasons: Vec<String>,
    },
    Engine {
        message: String,
    },
}
impl ProcessingError {
    pub fn quality(message: impl Into<String>, reasons: Vec<String>) -> Self {
        Self::QualityRejected {
            message: message.into(),
            reasons,
        }
    }
    pub fn is_quality_rejection(&self) -> bool {
        matches!(self, Self::QualityRejected { .. })
    }
}
impl std::fmt::Display for ProcessingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::QualityRejected { message, .. } => write!(f, "文字起こしの反復検査: {message}"),
            Self::Engine { message } => f.write_str(message),
        }
    }
}
impl std::error::Error for ProcessingError {}
impl From<String> for ProcessingError {
    fn from(message: String) -> Self {
        Self::Engine { message }
    }
}
impl From<&str> for ProcessingError {
    fn from(message: &str) -> Self {
        Self::Engine {
            message: message.into(),
        }
    }
}
impl From<ProcessingError> for String {
    fn from(error: ProcessingError) -> Self {
        error.to_string()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Capabilities {
    pub voice_identity: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct WindowEnvironment {
    pub schema_version: u32,
    pub product_name: String,
    pub platform: Platform,
    pub role: WindowRole,
    pub capabilities: Capabilities,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn minutes_runtime_accepts_legacy_payloads_and_serializes_measured_bytes() {
        let legacy = serde_json::json!({
            "jobId": "job", "specHash": "hash", "attempt": 1, "unitIndex": 2,
            "invocation": "unit", "invocationOrder": 3, "startedAtUtcMs": 4, "sequence": 5,
            "phase": "generating", "merge": true, "backend": "cpu", "elapsedMs": 500,
        });
        let mut event: MinutesRuntimeProgress = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(event.output_bytes, None);
        assert_eq!(serde_json::to_value(&event).unwrap(), legacy);
        event.output_bytes = Some(12_345);
        assert_eq!(serde_json::to_value(event).unwrap()["outputBytes"], 12_345);
    }
    #[test]
    fn admission_evidence_survives_translation_and_display_text_cannot_forge_it() {
        for (kind, code) in [
            (DeletionKind::Meeting, "meeting_deletion_not_started"),
            (DeletionKind::Model, "model_deletion_not_started"),
            (DeletionKind::Audio, "audio_deletion_not_started"),
        ] {
            let mut error = AppError::not_started(kind, "最初の説明", Some("owned-request".into()));
            error.message = "説明を更新しても受付状態は変わらない".into();
            let decoded: AppError =
                serde_json::from_slice(&serde_json::to_vec(&error).unwrap()).unwrap();
            assert_eq!(decoded.code, code);
            assert_eq!(decoded.retry_disposition, RetryDisposition::NotStarted);
            assert_eq!(decoded.operation_id.as_deref(), Some("owned-request"));
            let engine = ProcessingError::Engine {
                message: format!("{code}:pretend admission evidence"),
            };
            let unknown = AppError::from_command("start_data_operation", engine.to_string());
            assert_eq!(unknown.retry_disposition, RetryDisposition::Reconcile);
            assert_eq!(unknown.code, "operation_result_unknown");
            assert_eq!(unknown.message, engine.to_string());
        }
    }
    #[test]
    fn a_failed_read_is_retryable_whatever_the_command_is_called() {
        for (command, disposition) in [
            ("read_playback_chunk", RetryDisposition::Retry),
            ("list_meetings", RetryDisposition::Retry),
            ("save_ui_preferences", RetryDisposition::Reconcile),
            ("get_something_unregistered", RetryDisposition::Reconcile),
        ] {
            let error = AppError::from_command(command, "失敗".into());
            assert_eq!(error.retry_disposition, disposition, "{command}");
        }
    }
    /// The lists that SQL and the screens are built from.
    #[test]
    fn each_property_of_a_job_holds_for_these_kinds_and_states() {
        use JobKind::*;
        let kinds = |keep: fn(JobKind) -> bool| -> Vec<JobKind> {
            JobKind::ALL
                .iter()
                .copied()
                .filter(|kind| keep(*kind))
                .collect()
        };
        let all_but_minutes = [
            Transcription,
            Diarization,
            VoiceRegistration,
            VoiceMatching,
            SpeakerCompletion,
        ];
        assert_eq!(kinds(JobKind::needs_audio), all_but_minutes);
        assert_eq!(kinds(JobKind::needs_analysis), JobKind::ALL[1..]);
        assert_eq!(
            kinds(JobKind::revises_transcript),
            [Transcription, Diarization]
        );
        assert_eq!(
            kinds(JobKind::uses_voices),
            [VoiceRegistration, VoiceMatching, SpeakerCompletion]
        );
        assert_eq!(
            kinds(JobKind::cleans_up_work_files),
            [Transcription, Diarization, MinutesGeneration]
        );
        assert_eq!(
            kinds(JobKind::follows_diarization),
            [VoiceMatching, SpeakerCompletion]
        );
        assert_eq!(kinds(JobKind::reports_execution_progress), all_but_minutes);

        let states = |keep: fn(JobState) -> bool| -> Vec<JobState> {
            JobState::ALL
                .iter()
                .copied()
                .filter(|state| keep(*state))
                .collect()
        };
        use JobState as S;
        assert_eq!(states(JobState::executing), [S::Running, S::Pausing]);
        assert_eq!(
            states(JobState::going),
            [S::Queued, S::Running, S::Pausing, S::Paused]
        );
        assert_eq!(
            states(JobState::ended),
            [S::Succeeded, S::Failed, S::Cancelled]
        );
    }
    #[test]
    fn wire_values_roundtrip_and_unknown_values_fail() {
        for kind in JobKind::ALL {
            assert_eq!(
                serde_json::from_value::<JobKind>(serde_json::to_value(kind).unwrap()).unwrap(),
                *kind
            );
            assert_eq!(kind.as_str().parse::<JobKind>().unwrap(), *kind);
        }
        assert!("future".parse::<JobKind>().is_err());
        assert!(serde_json::from_str::<JobState>("\"waiting\"").is_err());
        for kind in JobKind::ALL {
            assert!(!kind.failure_code().is_empty());
            assert!(kind.format() > 0);
        }
    }
}

pub mod model;
pub use model::{
    ArchiveMember, BackendManifest, DownloadSource, Engine, PackageFile, PackageManifest, Recipe,
    Role, Target,
};

#[cfg(test)]
mod model_tests;
