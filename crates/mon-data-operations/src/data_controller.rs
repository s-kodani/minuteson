//! Server-owned selection and confirmation of data operations. Revisioned
//! snapshots survive lost RPC/event responses; client paths and IDs never
//! substitute for the verified selection.
use crate::operation_observation;
use crate::storage::backup::{archive::BackupReceipt, operations::*};
#[cfg(any(unix, windows))]
use crate::storage::deletion::audio::operations as audio_deletion;
#[cfg(any(unix, windows))]
use crate::storage::deletion::models::operations as model_deletion;
#[cfg(any(unix, windows))]
use crate::storage::deletion::operations as deletion;
use crate::storage::Storage;
use mon_contracts::DataOperationPhase as Phase;
use mon_core::operation::require_target;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Condvar, Mutex,
};
use std::time::{Duration, Instant};
use uuid::Uuid;

#[cfg(any(unix, windows))]
pub mod automatic;
mod work;
#[cfg(any(unix, windows))]
pub use work::{AudioTarget, ModelTarget};
pub use work::{Completion, Work};

/// What the application must do before it accepts a request.
// 短命で数の少ない値のため、Box による間接参照は不要。変形の構築・照合の箇所を広く変えずに済ませる。
#[allow(clippy::large_enum_variant)]
pub enum StartPlan {
    /// The request was already accepted: answer with the current state.
    Replayed(Snapshot),
    /// Reserve this admission, then call `begin_request`.
    Reserve(Reservation),
}

/// The admission that the confirmed selection needs. `operation` names the
/// saved operation that the reservation may resume.
pub enum Reservation {
    Global,
    #[cfg(any(unix, windows))]
    MeetingDeletion {
        meeting: String,
        operation: Option<String>,
    },
    #[cfg(any(unix, windows))]
    AudioDeletion {
        operation: Option<String>,
    },
    #[cfg(any(unix, windows))]
    ModelDeletion {
        operation: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Backup,
    Restore,
    Deletion,
    AudioDeletion,
    ModelDeletion,
}

impl Kind {
    /// 何かを削除する操作か。
    fn deletes(self) -> bool {
        match self {
            Kind::Backup | Kind::Restore => false,
            Kind::Deletion | Kind::AudioDeletion | Kind::ModelDeletion => true,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Refresh,
    Publish,
    Keep,
    DeleteIncludingUnregistered,
    ReviewRemaining,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Request {
    pub token: String,
    pub confirmation_id: String,
    pub action: Action,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub revision: u64,
    pub token: Option<String>,
    pub kind: Option<Kind>,
    pub phase: String,
    pub busy: bool,
    pub progress: Option<crate::operation_observation::Progress>,
    pub backup_preview: Option<BackupPreview>,
    pub restore_preview: Option<RestorePreview>,
    pub backup_receipt: Option<BackupReceipt>,
    pub restore_receipt: Option<RestoreReceipt>,
    #[cfg(any(unix, windows))]
    pub deletion_preview: Option<deletion::Preview>,
    #[cfg(any(unix, windows))]
    pub deletion_receipt: Option<deletion::Receipt>,
    #[cfg(any(unix, windows))]
    pub audio_deletion_preview: Option<audio_deletion::Preview>,
    #[cfg(any(unix, windows))]
    pub audio_deletion_receipt: Option<audio_deletion::Receipt>,
    #[cfg(any(unix, windows))]
    pub model_deletion_preview: Option<model_deletion::Preview>,
    #[cfg(any(unix, windows))]
    pub model_deletion_receipt: Option<model_deletion::Receipt>,
    pub restart_required: bool,
    pub error_message: Option<String>,
    pub attention_required: bool,
    pub retry_allowed: bool,
}

impl Snapshot {
    /// 受付と後処理の判断に使う状態。保存側の進み具合の名前を表示している間は None。
    fn control_phase(&self) -> Option<Phase> {
        self.phase.parse().ok()
    }
}

impl Default for Snapshot {
    fn default() -> Self {
        Self {
            revision: 0,
            token: None,
            kind: None,
            phase: Phase::Idle.into(),
            busy: false,
            progress: None,
            backup_preview: None,
            restore_preview: None,
            backup_receipt: None,
            restore_receipt: None,
            #[cfg(any(unix, windows))]
            deletion_preview: None,
            #[cfg(any(unix, windows))]
            deletion_receipt: None,
            #[cfg(any(unix, windows))]
            audio_deletion_preview: None,
            #[cfg(any(unix, windows))]
            audio_deletion_receipt: None,
            #[cfg(any(unix, windows))]
            model_deletion_preview: None,
            #[cfg(any(unix, windows))]
            model_deletion_receipt: None,
            restart_required: false,
            error_message: None,
            attention_required: false,
            retry_allowed: false,
        }
    }
}

// 短命で数の少ない値のため、Box による間接参照は不要。変形の構築・照合の箇所を広く変えずに済ませる。
#[allow(clippy::large_enum_variant)]
pub enum Selection {
    Backup(PreparedBackup),
    Restore(PreparedRestore),
    #[cfg(any(unix, windows))]
    Deletion(deletion::Prepared),
    #[cfg(any(unix, windows))]
    AudioDeletion(audio_deletion::Prepared),
    #[cfg(any(unix, windows))]
    ModelDeletion(model_deletion::Prepared),
}

impl Selection {
    fn confirmation_id(&self) -> String {
        match self {
            Self::Backup(p) => p.preview().confirmation_id,
            Self::Restore(p) => p.preview().confirmation_id,
            #[cfg(any(unix, windows))]
            Self::Deletion(p) => p.preview().confirmation_id,
            #[cfg(any(unix, windows))]
            Self::AudioDeletion(p) => p.preview().confirmation_id,
            #[cfg(any(unix, windows))]
            Self::ModelDeletion(p) => p.preview().confirmation_id,
        }
    }
}

#[derive(Default)]
struct State {
    snapshot: Snapshot,
    selection: Option<Selection>,
    request: Option<Request>,
    cancel: Arc<AtomicBool>,
    closing: bool,
    started_at_ms: i64,
    history_operation: Option<HistoryOperation>,
    jobs: std::collections::BTreeMap<String, DataJob>,
}

struct HistoryOperation {
    id: String,
    meeting_id: Option<String>,
    accepted_at: i64,
}

fn history_target(kind: Option<Kind>) -> Option<(&'static str, &'static str)> {
    Some(match kind? {
        Kind::Backup => ("backup", "すべての会議"),
        Kind::Restore => ("restore", "バックアップから復元"),
        Kind::Deletion => ("deletion", "会議 1件"),
        Kind::AudioDeletion => ("audio_deletion", "会議の音声 1件"),
        Kind::ModelDeletion => ("model_deletion", "モデル 1件"),
    })
}

/// 確認画面が持つ、操作のIDと対象の会議。バックアップは確認済みのtokenで見分ける。
fn previewed(snapshot: &Snapshot) -> (Option<&str>, Option<&str>) {
    match snapshot.kind {
        Some(Kind::Restore) => (
            snapshot
                .restore_preview
                .as_ref()
                .map(|p| p.batch_id.as_str()),
            None,
        ),
        #[cfg(any(unix, windows))]
        Some(Kind::Deletion) => (
            snapshot
                .deletion_preview
                .as_ref()
                .map(|p| p.operation_id.as_str()),
            None,
        ),
        #[cfg(any(unix, windows))]
        Some(Kind::AudioDeletion) => snapshot
            .audio_deletion_preview
            .as_ref()
            .map_or((None, None), |p| {
                (Some(&p.operation_id), Some(&p.meeting_id))
            }),
        #[cfg(any(unix, windows))]
        Some(Kind::ModelDeletion) => (
            snapshot
                .model_deletion_preview
                .as_ref()
                .map(|p| p.operation_id.as_str()),
            None,
        ),
        _ => (None, None),
    }
}

fn history_operation(snapshot: &Snapshot) -> Option<HistoryOperation> {
    history_target(snapshot.kind)?;
    let (id, meeting_id) = previewed(snapshot);
    Some(HistoryOperation {
        id: id.or(snapshot.token.as_deref())?.into(),
        meeting_id: meeting_id.map(str::to_owned),
        accepted_at: chrono::Utc::now().timestamp_millis(),
    })
}

fn history_entry(state: &State, snapshot: &Snapshot) -> Option<crate::storage::job_history::Entry> {
    if snapshot.token != state.snapshot.token {
        return None;
    }
    let operation = state.history_operation.as_ref()?;
    let (kind, target) = history_target(snapshot.kind)?;
    let outcome = match snapshot.control_phase() {
        Some(Phase::Idle | Phase::Ready | Phase::Choosing | Phase::Discarding) => return None,
        Some(Phase::Completed) => "succeeded",
        Some(Phase::Failed) => "failed",
        Some(Phase::Cancelled) => "cancelled",
        Some(Phase::Attention) => "attention",
        // None は、保存側の進み具合の名前。
        Some(Phase::Verifying | Phase::Publishing | Phase::Cancelling) | None => "running",
    };
    let mut entry = crate::storage::job_history::Entry::new(
        kind,
        &operation.id,
        target,
        operation.meeting_id.clone(),
        outcome,
    );
    entry.accepted_at = Some(operation.accepted_at);
    entry.detail = if snapshot.kind.is_some_and(Kind::deletes) {
        (outcome == "failed" || outcome == "attention")
            .then(|| "削除結果の確認が必要です。設定から現在の状態を確認してください。".into())
    } else {
        snapshot.error_message.clone()
    };
    let meetings = match snapshot.kind {
        Some(Kind::Backup) => snapshot.backup_receipt.as_ref().map(|r| r.meeting_count),
        Some(Kind::Restore) => snapshot
            .restore_receipt
            .as_ref()
            .map(|r| r.meeting_ids.len()),
        _ => None,
    };
    if let Some(count) = meetings {
        entry.target = format!("会議 {count}件");
    }
    Some(entry)
}

/// Session-local job results. Durable publication/recovery remains in Storage.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DataJob {
    snapshot: Snapshot,
    started_at_ms: i64,
    finished_at_ms: Option<i64>,
}

#[derive(Default)]
pub struct DataController {
    state: Mutex<State>,
    idle: Condvar,
}

impl DataController {
    pub fn list_jobs(&self) -> Result<Vec<DataJob>, String> {
        let s = self
            .state
            .lock()
            .map_err(|_| "データ操作の状態を取得できません")?;
        let mut jobs = s.jobs.clone();
        if matches!(s.snapshot.kind, Some(Kind::Backup | Kind::Restore))
            && !matches!(
                s.snapshot.control_phase(),
                Some(Phase::Idle | Phase::Choosing | Phase::Discarding)
            )
            && (s.snapshot.busy || s.snapshot.control_phase() == Some(Phase::Ready))
        {
            if let Some(token) = &s.snapshot.token {
                jobs.insert(
                    token.clone(),
                    DataJob {
                        snapshot: s.snapshot.clone(),
                        started_at_ms: s.started_at_ms,
                        finished_at_ms: None,
                    },
                );
            }
        }
        let mut jobs: Vec<_> = jobs.into_values().collect();
        jobs.sort_by_key(|j| j.started_at_ms);
        Ok(jobs)
    }

    pub fn dismiss_job(&self, token: &str) -> Result<(), String> {
        let mut s = self
            .state
            .lock()
            .map_err(|_| "データ操作の状態を取得できません")?;
        if s.snapshot.token.as_deref() == Some(token)
            && (s.snapshot.busy
                || matches!(
                    s.snapshot.control_phase(),
                    Some(Phase::Ready | Phase::Attention)
                ))
        {
            return Err("進行中・確認待ちのジョブは閉じられません".into());
        }
        s.jobs.remove(token);
        Ok(())
    }

    pub fn snapshot(&self) -> Result<Snapshot, String> {
        Ok(self
            .state
            .lock()
            .map_err(|_| "データ操作の状態を取得できません")?
            .snapshot
            .clone())
    }

    /// A running data operation, an open confirmation or exit: background
    /// housekeeping must not change files meanwhile. A completed operation may
    /// keep its selection only to replay a lost reply.
    pub fn holds_files(&self) -> bool {
        self.state.lock().map_or(true, |s| {
            s.closing
                || s.snapshot.busy
                || s.selection.is_some() && s.snapshot.control_phase() != Some(Phase::Completed)
        })
    }

    pub fn begin(
        &self,
        kind: Kind,
    ) -> Result<(Snapshot, Arc<AtomicBool>, Option<Selection>), String> {
        let mut s = self
            .state
            .lock()
            .map_err(|_| "データ操作ロックを取得できません")?;
        if s.closing
            || s.snapshot.busy
            || (s.snapshot.restart_required && kind != Kind::ModelDeletion)
        {
            return Err("バックアップ・復元・終了処理が進行中です".into());
        }
        if matches!(s.snapshot.kind, Some(Kind::Backup | Kind::Restore))
            && s.snapshot.control_phase() == Some(Phase::Ready)
        {
            if let Some(token) = s.snapshot.token.clone() {
                let mut snapshot = s.snapshot.clone();
                snapshot.phase = Phase::Cancelled.into();
                snapshot.retry_allowed = false;
                snapshot.progress = None;
                let job = DataJob {
                    snapshot,
                    started_at_ms: s.started_at_ms,
                    finished_at_ms: Some(chrono::Utc::now().timestamp_millis()),
                };
                s.jobs.insert(token, job);
            }
        }
        let previous = s.selection.take();
        s.started_at_ms = chrono::Utc::now().timestamp_millis();
        s.snapshot = Snapshot {
            revision: s.snapshot.revision + 1,
            token: Some(Uuid::new_v4().to_string()),
            kind: Some(kind),
            phase: Phase::Choosing.into(),
            busy: true,
            ..Snapshot::default()
        };
        s.cancel = Arc::new(AtomicBool::new(false));
        s.request = None;
        s.history_operation = None;
        Ok((s.snapshot.clone(), s.cancel.clone(), previous))
    }

    fn request_replay(s: &State, request: &Request) -> Result<bool, String> {
        if s.snapshot.token.as_deref() != Some(&request.token) {
            return Err(
                "データ操作の選択が変更されています。現在の状態を再確認してください".into(),
            );
        }
        // Check an accepted request BEFORE its old confirmation: refreshing
        // mints a new ID, and a lost refresh response still has to be replayable.
        #[cfg(any(unix, windows))]
        let deletion_completed = s.snapshot.deletion_receipt.is_some()
            || s.snapshot.audio_deletion_receipt.is_some()
            || s.snapshot.model_deletion_receipt.is_some();
        #[cfg(not(any(unix, windows)))]
        let deletion_completed = false;
        if s.request.as_ref() == Some(request)
            && (s.snapshot.busy
                || s.snapshot.backup_receipt.is_some()
                || s.snapshot.restore_receipt.is_some()
                || deletion_completed
                || s.snapshot.attention_required
                || (matches!(request.action, Action::Refresh | Action::ReviewRemaining)
                    && s.snapshot.control_phase() == Some(Phase::Ready)))
        {
            return Ok(true);
        }
        #[cfg(any(unix, windows))]
        let deletion_resolution = matches!(
            (&s.selection, request.action),
            (Some(Selection::Deletion(_)), Action::Refresh)
        ) || matches!((&s.selection,request.action),(Some(Selection::Deletion(p)),Action::Keep) if p.preview().keep_allowed)
            || matches!((&s.selection,request.action),(Some(Selection::Deletion(p)),Action::ReviewRemaining) if p.preview().reconfirmation_allowed);
        #[cfg(any(unix, windows))]
        let deletion_resolution = deletion_resolution
            || matches!(
                (&s.selection, request.action),
                (Some(Selection::AudioDeletion(_)), Action::Refresh)
            )
            || matches!((&s.selection, request.action), (Some(Selection::AudioDeletion(p)), Action::Keep) if p.preview().keep_allowed)
            || matches!((&s.selection, request.action), (Some(Selection::AudioDeletion(p)), Action::ReviewRemaining) if p.preview().reconfirmation_allowed);
        #[cfg(any(unix, windows))]
        let deletion_resolution = deletion_resolution
            || matches!(
                (&s.selection, request.action),
                (Some(Selection::ModelDeletion(_)), Action::Refresh)
            )
            || matches!((&s.selection, request.action), (Some(Selection::ModelDeletion(p)), Action::Keep) if p.preview().keep_allowed)
            || matches!((&s.selection, request.action), (Some(Selection::ModelDeletion(p)), Action::ReviewRemaining) if p.preview().reconfirmation_allowed);
        #[cfg(not(any(unix, windows)))]
        let deletion_resolution = false;
        #[cfg(any(unix, windows))]
        let deletion_resume = (matches!(&s.selection, Some(Selection::Deletion(p)) if p.preview().pending)
            || matches!(&s.selection, Some(Selection::AudioDeletion(p)) if p.preview().pending)
            || matches!(&s.selection, Some(Selection::ModelDeletion(p)) if p.preview().pending))
            && !deletion_completed;
        #[cfg(not(any(unix, windows)))]
        let deletion_resume = false;
        if s.closing
            || s.snapshot.busy
            || (s.snapshot.attention_required && !deletion_resolution)
            || (s.snapshot.restart_required && !deletion_resume)
        {
            return Err("別のデータ操作または終了処理が進行中です。結果を確認してください".into());
        }
        let selection = s
            .selection
            .as_ref()
            .ok_or("確認できるバックアップがありません。選び直してください")?;
        if selection.confirmation_id() != request.confirmation_id {
            return Err("確認内容が変更されています。現在の確認内容を使用してください".into());
        }
        let allowed = matches!(
            (selection, request.action),
            (Selection::Backup(_), Action::Publish)
                | (Selection::Restore(_), Action::Publish | Action::Refresh)
        );
        #[cfg(any(unix, windows))]
        let allowed = allowed
            || match (selection, request.action) {
                (Selection::Deletion(_), Action::Refresh) => true,
                (Selection::Deletion(p), Action::ReviewRemaining) => {
                    p.preview().reconfirmation_allowed
                }
                (Selection::Deletion(p), Action::Keep) => p.preview().keep_allowed,
                (Selection::Deletion(p), Action::Publish) => {
                    let v = p.preview();
                    // A newly observed scope needs its own explicit choice;
                    // fixed file plans already retain that recorded policy.
                    v.execute_allowed
                        && !(v.unregistered_count > 0
                            && matches!(
                                v.phase.as_str(),
                                "review"
                                    | "not_started"
                                    | "reconfirmation"
                                    | "database_reconfirmation"
                            ))
                }
                (Selection::Deletion(p), Action::DeleteIncludingUnregistered) => {
                    let v = p.preview();
                    v.execute_allowed
                        && matches!(
                            v.phase.as_str(),
                            "review" | "not_started" | "reconfirmation" | "database_reconfirmation"
                        )
                        && v.unregistered_count > 0
                }
                _ => false,
            };
        #[cfg(any(unix, windows))]
        let allowed = allowed
            || match (selection, request.action) {
                (Selection::AudioDeletion(_), Action::Refresh) => true,
                (Selection::AudioDeletion(p), Action::Keep) => p.preview().keep_allowed,
                (Selection::AudioDeletion(p), Action::ReviewRemaining) => {
                    p.preview().reconfirmation_allowed
                }
                (Selection::AudioDeletion(p), Action::Publish) => {
                    let v = p.preview();
                    v.execute_allowed
                        && !(v.unregistered_audio_files > 0
                            && matches!(v.phase.as_str(), "review" | "reconfirmation"))
                }
                (Selection::AudioDeletion(p), Action::DeleteIncludingUnregistered) => {
                    let v = p.preview();
                    v.execute_allowed
                        && v.unregistered_audio_files > 0
                        && matches!(v.phase.as_str(), "review" | "reconfirmation")
                }
                _ => false,
            };
        #[cfg(any(unix, windows))]
        let allowed = allowed
            || match (selection, request.action) {
                (Selection::ModelDeletion(_), Action::Refresh) => true,
                (Selection::ModelDeletion(p), Action::Keep) => p.preview().keep_allowed,
                (Selection::ModelDeletion(p), Action::ReviewRemaining) => {
                    p.preview().reconfirmation_allowed
                }
                (
                    Selection::ModelDeletion(p),
                    action @ (Action::Publish | Action::DeleteIncludingUnregistered),
                ) => {
                    let v = p.preview();
                    let new_scope = matches!(
                        v.phase.as_str(),
                        "review" | "not_started" | "reconfirmation"
                    );
                    v.execute_allowed
                        && if action == Action::Publish {
                            !(new_scope && v.unregistered_count > 0)
                        } else {
                            new_scope && v.unregistered_count > 0
                        }
                }
                _ => false,
            };
        if !allowed {
            return Err("確認した対象と実行する操作が一致しません".into());
        }
        if s.snapshot.kind.is_some_and(Kind::deletes)
            && matches!(
                request.action,
                Action::Publish | Action::DeleteIncludingUnregistered
            )
            && s.snapshot.control_phase() != Some(Phase::Ready)
        {
            return Err("削除確認が失効しています。残りの状態を再検査してください".into());
        }
        if s.snapshot.backup_receipt.is_some()
            || s.snapshot.restore_receipt.is_some()
            || deletion_completed
        {
            return Err("この操作は完了済みです。別の操作を明示して選択してください".into());
        }
        Ok(false)
    }

    pub fn begin_request(
        &self,
        request: Request,
    ) -> Result<Option<(Work, Arc<AtomicBool>, Snapshot)>, String> {
        let mut s = self
            .state
            .lock()
            .map_err(|_| "データ操作ロックを取得できません")?;
        if Self::request_replay(&s, &request)? {
            return Ok(None);
        }
        let selection = s.selection.take().ok_or("確認済みの選択がありません")?;
        s.snapshot.busy = true;
        s.snapshot.phase = if matches!(request.action, Action::Refresh | Action::ReviewRemaining) {
            Phase::Verifying
        } else {
            Phase::Publishing
        }
        .into();
        s.snapshot.error_message = None;
        s.snapshot.retry_allowed = false;
        s.snapshot.revision += 1;
        s.cancel = Arc::new(AtomicBool::new(false));
        s.request = Some(request.clone());
        s.history_operation = matches!(
            request.action,
            Action::Publish | Action::DeleteIncludingUnregistered
        )
        .then(|| history_operation(&s.snapshot))
        .flatten();
        Ok(Some((
            Work::Request(selection, request),
            s.cancel.clone(),
            s.snapshot.clone(),
        )))
    }

    pub fn progress(&self, token: &str, phase: &str) -> Option<Snapshot> {
        let mut s = self.state.lock().ok()?;
        if s.snapshot.token.as_deref() != Some(token)
            || !s.snapshot.busy
            || s.cancel.load(Ordering::Acquire)
        {
            return None;
        }
        if s.snapshot.phase == phase {
            return None;
        }
        s.snapshot.phase = phase.into();
        s.snapshot.revision += 1;
        Some(s.snapshot.clone())
    }

    pub fn finish(&self, token: &str, completion: Completion) -> Option<Snapshot> {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if s.snapshot.token.as_deref() != Some(token) || !s.snapshot.busy {
            return None;
        }
        s.selection = completion.selection;
        s.snapshot.backup_receipt = completion.backup;
        s.snapshot.restore_receipt = completion.restore;
        #[cfg(any(unix, windows))]
        {
            s.snapshot.deletion_receipt = completion.deletion;
            s.snapshot.audio_deletion_receipt = completion.audio_deletion;
            s.snapshot.model_deletion_receipt = completion.model_deletion;
        }
        s.snapshot.restart_required |= completion.restart_required;
        s.snapshot.attention_required = completion.attention;
        s.snapshot.error_message = completion.error;
        #[cfg(any(unix, windows))]
        let deletion_completed = s.snapshot.deletion_receipt.is_some()
            || s.snapshot.audio_deletion_receipt.is_some()
            || s.snapshot.model_deletion_receipt.is_some();
        #[cfg(not(any(unix, windows)))]
        let deletion_completed = false;
        let published = s.snapshot.backup_receipt.is_some()
            || s.snapshot.restore_receipt.is_some()
            || deletion_completed;
        // Publication wins over late cancellation. Never label a committed
        // restore cancelled or destroy its receipt after a successful commit.
        s.snapshot.phase = if published {
            Phase::Completed
        } else if completion.attention {
            Phase::Attention
        } else if completion.cancelled || s.cancel.load(Ordering::Acquire) {
            Phase::Cancelled
        } else if s.snapshot.error_message.is_some() {
            Phase::Failed
        } else if s.selection.is_some() {
            Phase::Ready
        } else {
            Phase::Idle
        }
        .into();
        s.snapshot.backup_preview = match &s.selection {
            Some(Selection::Backup(p)) => Some(p.preview()),
            _ => None,
        };
        s.snapshot.restore_preview = match &s.selection {
            Some(Selection::Restore(p)) => Some(p.preview()),
            _ => None,
        };
        #[cfg(any(unix, windows))]
        {
            s.snapshot.deletion_preview = match &s.selection {
                Some(Selection::Deletion(p)) => Some(p.preview()),
                _ => None,
            };
            s.snapshot.model_deletion_preview = match &s.selection {
                Some(Selection::ModelDeletion(p)) => Some(p.preview()),
                _ => None,
            };
            s.snapshot.audio_deletion_preview = match &s.selection {
                Some(Selection::AudioDeletion(p)) => Some(p.preview()),
                _ => None,
            };
        }
        s.snapshot.retry_allowed = s.selection.is_some() && !published && !completion.attention;
        s.snapshot.busy = false;
        s.snapshot.revision += 1;
        if matches!(s.snapshot.kind, Some(Kind::Backup | Kind::Restore))
            && s.snapshot.control_phase() != Some(Phase::Idle)
        {
            if let Some(token) = s.snapshot.token.clone() {
                let finished_at_ms = (!matches!(
                    s.snapshot.control_phase(),
                    Some(Phase::Ready | Phase::Attention)
                ))
                .then(|| chrono::Utc::now().timestamp_millis());
                let job = DataJob {
                    snapshot: s.snapshot.clone(),
                    started_at_ms: s.started_at_ms,
                    finished_at_ms,
                };
                s.jobs.insert(token, job);
            }
        }
        s.snapshot.progress = None;
        self.idle.notify_all();
        Some(s.snapshot.clone())
    }

    /// Reads what an incoming request needs before it can be accepted. The
    /// application reserves that admission and then calls `begin_request`.
    pub fn plan_start(&self, request: &Request, storage: &Storage) -> Result<StartPlan, String> {
        let s = self
            .state
            .lock()
            .map_err(|_| "データ操作ロックを取得できません")?;
        if Self::request_replay(&s, request)? {
            return Ok(StartPlan::Replayed(s.snapshot.clone()));
        }
        #[cfg(any(unix, windows))]
        if let Some(Selection::Deletion(p)) = &s.selection {
            let v = p.preview();
            return Ok(StartPlan::Reserve(Reservation::MeetingDeletion {
                meeting: v.meeting_id,
                operation: if v.pending || storage.data_write_blocked() {
                    Some(v.operation_id)
                } else {
                    None
                },
            }));
        }
        #[cfg(any(unix, windows))]
        if let Some(Selection::ModelDeletion(p)) = &s.selection {
            let v = p.preview();
            return Ok(StartPlan::Reserve(Reservation::ModelDeletion {
                operation: if v.pending || storage.data_write_blocked() {
                    Some(v.operation_id)
                } else {
                    None
                },
            }));
        }
        #[cfg(any(unix, windows))]
        if let Some(Selection::AudioDeletion(p)) = &s.selection {
            return Ok(StartPlan::Reserve(Reservation::AudioDeletion {
                operation: p.admission_operation().map(str::to_owned),
            }));
        }
        #[cfg(not(any(unix, windows)))]
        let _ = storage;
        Ok(StartPlan::Reserve(Reservation::Global))
    }

    /// Records measured progress of the running operation `token`.
    pub fn observe(&self, token: &str, value: operation_observation::Progress) -> Option<Snapshot> {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if s.snapshot.token.as_deref() != Some(token)
            || !s.snapshot.busy
            || s.cancel.load(Ordering::Acquire)
        {
            return None;
        }
        s.snapshot.progress = Some(value);
        s.snapshot.revision += 1;
        Some(s.snapshot.clone())
    }

    /// Passes the history entry of `snapshot`, if it belongs to the accepted
    /// operation, to `record`. The state stays locked while it runs.
    pub fn with_history_entry(
        &self,
        snapshot: &Snapshot,
        record: impl FnOnce(crate::storage::job_history::Entry),
    ) {
        if let Ok(state) = self.state.lock() {
            if let Some(entry) = history_entry(&state, snapshot) {
                record(entry);
            }
        }
    }

    #[cfg(any(unix, windows))]
    pub fn audio_deletion_page(
        &self,
        confirmation: &str,
        offset: usize,
    ) -> Result<audio_deletion::PathPage, String> {
        let s = self
            .state
            .lock()
            .map_err(|_| "音声削除一覧のロックを取得できません")?;
        if s.snapshot.busy {
            return Err("音声削除の検査・実行中です".into());
        }
        match &s.selection {
            Some(Selection::AudioDeletion(p)) => p.page(confirmation, offset),
            _ => Err("確認済みの音声削除対象がありません".into()),
        }
    }

    /// Cancels the running operation, or takes an unused selection for
    /// disposal. The caller publishes the snapshot, then drops a returned
    /// selection and finishes the operation.
    pub fn request_cancel(&self, token: &str) -> Result<(Snapshot, Option<Selection>), String> {
        let (snapshot, discarded) = {
            let mut s = self
                .state
                .lock()
                .map_err(|_| "データ操作ロックを取得できません")?;
            if s.snapshot.token.as_deref() != Some(token) {
                return Err("取消対象のデータ操作が変更されています".into());
            }
            if s.snapshot.busy {
                s.cancel.store(true, Ordering::Release);
                s.snapshot.phase = Phase::Cancelling.into();
                s.snapshot.revision += 1;
                (s.snapshot.clone(), None)
            } else if s.selection.is_some()
                && s.snapshot.backup_receipt.is_none()
                && s.snapshot.restore_receipt.is_none()
                && !s.snapshot.attention_required
                && {
                    #[cfg(any(unix, windows))]
                    {
                        s.snapshot.deletion_receipt.is_none()
                            && s.snapshot.model_deletion_receipt.is_none()
                            && !s
                                .snapshot
                                .model_deletion_preview
                                .as_ref()
                                .is_some_and(|p| p.pending)
                            && s.snapshot.audio_deletion_receipt.is_none()
                            && !s
                                .snapshot
                                .audio_deletion_preview
                                .as_ref()
                                .is_some_and(|p| p.pending)
                            && !s
                                .snapshot
                                .deletion_preview
                                .as_ref()
                                .is_some_and(|p| p.pending)
                    }
                    #[cfg(not(any(unix, windows)))]
                    {
                        true
                    }
                }
            {
                let discarded = s.selection.take();
                s.snapshot.busy = true;
                s.snapshot.phase = Phase::Discarding.into();
                s.snapshot.retry_allowed = false;
                s.snapshot.revision += 1;
                (s.snapshot.clone(), discarded)
            } else {
                (s.snapshot.clone(), None)
            }
        };
        Ok((snapshot, discarded))
    }

    pub fn stop(&self, timeout: Duration) -> Result<Option<Selection>, String> {
        self.stop_checked(timeout, None)
    }
    pub fn stop_checked(
        &self,
        timeout: Duration,
        expected: Option<&Option<String>>,
    ) -> Result<Option<Selection>, String> {
        let started = Instant::now();
        let mut s = self
            .state
            .lock()
            .map_err(|_| "データ操作ロックを取得できません")?;
        if let Some(expected) = expected {
            require_target(expected, &s.snapshot.token)?;
        }
        s.closing = true;
        s.cancel.store(true, Ordering::Release);
        while s.snapshot.busy {
            let Some(remaining) = timeout.checked_sub(started.elapsed()) else {
                s.closing = false;
                return Err(
                    "バックアップ／復元の安全な停止を待っています。完了後に終了してください".into(),
                );
            };
            s = self
                .idle
                .wait_timeout(s, remaining.min(Duration::from_millis(100)))
                .map_err(|_| "データ操作の停止待ちに失敗しました")?
                .0;
        }
        Ok(s.selection.take())
    }

    /// Closes data operations for a salvage restart, unless one is running or
    /// the close target changed.
    pub fn seal_exit(&self, expected: &Option<String>) -> Result<(), String> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "データ操作ロックを取得できません")?;
        require_target(expected, &state.snapshot.token)?;
        if state.snapshot.busy {
            return Err("データ処理が完了してからデータ復元を開始してください".into());
        }
        state.closing = true;
        Ok(())
    }

    /// Reopens data operations after an abandoned exit. The caller publishes
    /// the returned snapshot.
    pub fn release_exit(&self) -> Snapshot {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.closing = false;
        if s.selection.is_none() {
            s.snapshot.backup_preview = None;
            s.snapshot.restore_preview = None;
            #[cfg(any(unix, windows))]
            if s.snapshot.deletion_receipt.is_none() {
                s.snapshot.deletion_preview = None;
            }
            #[cfg(any(unix, windows))]
            if s.snapshot.model_deletion_receipt.is_none() {
                s.snapshot.model_deletion_preview = None;
            }
            #[cfg(any(unix, windows))]
            if s.snapshot.audio_deletion_receipt.is_none() {
                s.snapshot.audio_deletion_preview = None;
            }
            s.snapshot.retry_allowed = false;
        }
        s.snapshot.revision += 1;
        s.snapshot.clone()
    }
}

#[cfg(test)]
mod tests;

#[cfg(all(test, any(unix, windows)))]
mod deletion_tests;

#[cfg(all(test, any(unix, windows)))]
mod audio_deletion_tests;

#[cfg(all(any(unix, windows), any(test, feature = "test-support")))]
pub mod restored_audio_synthetic;

#[cfg(all(test, any(unix, windows)))]
mod model_deletion_tests;

#[cfg(all(test, any(unix, windows)))]
mod wav_receipt_tests;
