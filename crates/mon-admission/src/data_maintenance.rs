//! Actual data work shares admission with inference, recording and model work.
//! Cancellation never releases admission before the worker finishes cleanup.
use super::*;
use mon_core::operation::{MaintenanceAdmission, NoticeAdmission, NoticeLease};
use mon_storage::storage::deletion;
use std::sync::Arc;

/// What a reservation of the whole store waits for before it refuses.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Wait {
    Nothing,
    /// Notification history that is being read or written.
    Notices,
    /// Also the end of the data operation before it, and of the short look for
    /// analysis jobs that every operation starts when it ends.
    AudioDeletion,
}
/// 直前の操作の後始末と、残っている解析の確認は、ふつう数十ミリ秒で終わる。
const SETTLE: Duration = Duration::from_secs(2);

pub struct DataMaintenanceLease {
    state: Arc<gate::Gate>,
    idle: Arc<Condvar>,
    shutdown: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    scope: MaintenanceScope,
}

enum MaintenanceScope {
    Global,
    Meeting(String),
    ModelDeletion,
}

pub struct ExportAdmissionLease {
    state: Arc<gate::Gate>,
    owner: Arc<AtomicBool>,
}
pub(super) struct NoticeWriter {
    pub(super) cancel: Arc<AtomicBool>,
    pub(super) meeting: Option<String>,
    /// File housekeeping stops by itself within one file, so a data operation
    /// does not report that it is waiting for notification history.
    housekeeping: bool,
}
pub struct NoticeStorageLease {
    state: Arc<gate::Gate>,
    shutdown: Arc<AtomicBool>,
    idle: Arc<Condvar>,
    cancel: Arc<AtomicBool>,
}

struct MeetingReservation<'a> {
    storage: &'a Storage,
    meeting: &'a str,
    keep: bool,
}
impl Drop for MeetingReservation<'_> {
    fn drop(&mut self) {
        if !self.keep {
            let _ = self.storage.release_meeting_deletion(self.meeting);
        }
    }
}

impl Admission {
    pub fn notice_storage_busy(&self, meeting: Option<&str>) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .notice_writers
            .iter()
            .any(|w| !w.housekeeping && (meeting.is_none() || w.meeting.as_deref() == meeting))
    }
    pub fn notice_storage_paused(&self, meeting: Option<&str>) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        !state
            .admission(
                Request::new(
                    Kind::Notice,
                    meeting.map_or(Scope::Unscoped, Scope::Meeting),
                ),
                self.shutdown.load(Ordering::SeqCst),
            )
            .can_reserve()
    }
    pub fn require_storage_restart(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.storage_restart_required = true;
        state.cancel_notice_writers();
        state.wake = false;
    }
    // Informational only. Actual starts recheck all gates atomically.
    pub fn data_operation_blocker(&self) -> Result<Option<String>, String> {
        // Short notification reads/writes drain after maintenance reserves its
        // admission. Sampling them here makes idle backup buttons flicker.
        self.operation_blocker(true)
    }
    pub fn deletion_operation_blocker(&self) -> Result<Option<String>, String> {
        self.operation_blocker(true)
    }
    pub fn data_operation_blocker_kind(&self) -> Result<Option<Kind>, String> {
        let state = self
            .state
            .lock()
            .map_err(|_| "解析ロックを取得できません")?;
        let mut request = Request::new(Kind::GlobalMaintenance, Scope::Global);
        request.drain_notices = true;
        Ok(state
            .admission(request, self.shutdown.load(Ordering::SeqCst))
            .blocker())
    }
    pub fn blocker_message(kind: Kind) -> &'static str {
        match kind {
            Kind::Shutdown => "終了処理中",
            Kind::Restart => "保存先の切替後は終了して再起動が必要です",
            Kind::GlobalMaintenance => "バックアップ／復元中",
            Kind::ModelDeletion => "モデルの削除確認・処理中",
            Kind::MeetingDeletion => "会議の削除確認・処理中",
            Kind::Recording => "録音開始・録音処理中",
            Kind::Import => "音声取り込み中",
            Kind::ModelPreparation => "AIモデルの検査・準備中",
            Kind::Export => "Markdownの書き出し中",
            Kind::Notice => "録音通知履歴の確認・更新中",
            Kind::Worker => "AI処理中",
        }
    }
    /// Why a data operation waits. While a model cleanup holds the model
    /// deletion lane, the reason names that cleanup (`cleanup_retired` is
    /// `Some`); other blockers keep their fixed message.
    pub fn blocker_reason(kind: Kind, cleanup_retired: Option<bool>) -> String {
        match (kind, cleanup_retired) {
            (Kind::ModelDeletion, Some(retired)) => {
                super::model_cleanup::cleanup_activity(retired).to_owned()
            }
            _ => Self::blocker_message(kind).to_owned(),
        }
    }
    fn operation_blocker(&self, ignore_notice_writers: bool) -> Result<Option<String>, String> {
        let state = self
            .state
            .lock()
            .map_err(|_| "解析ロックを取得できません")?;
        let mut request = Request::new(Kind::GlobalMaintenance, Scope::Global);
        request.drain_notices = ignore_notice_writers;
        Ok(state
            .admission(request, self.shutdown.load(Ordering::SeqCst))
            .blocker()
            .map(|kind| Self::blocker_message(kind).to_owned()))
    }

    /// Startup reset can replace a refused/restart-fenced database, while
    /// retaining the same exclusion of active recording/import/model work.
    pub fn begin_startup_reset_maintenance(
        &self,
        recording_active: bool,
        import_blocked: bool,
    ) -> Result<DataMaintenanceLease, String> {
        self.begin_data_maintenance_inner(
            recording_active,
            import_blocked,
            &|| false,
            true,
            Wait::Notices,
        )
        .map_err(|_| {
            "録音・取り込み・モデル処理などが終了するまで、データを初期化できません".to_owned()
        })
    }

    pub fn begin_data_maintenance(
        &self,
        recording_active: bool,
        import_blocked: bool,
        cancelled: &impl Fn() -> bool,
    ) -> Result<DataMaintenanceLease, String> {
        self.begin_data_maintenance_inner(
            recording_active,
            import_blocked,
            cancelled,
            false,
            Wait::Nothing,
        )
    }

    pub fn begin_data_maintenance_wait(
        &self,
        recording_active: bool,
        import_blocked: bool,
        cancelled: &impl Fn() -> bool,
    ) -> Result<DataMaintenanceLease, String> {
        self.begin_data_maintenance_inner(
            recording_active,
            import_blocked,
            cancelled,
            false,
            Wait::Notices,
        )
    }

    pub fn begin_deletion_wait(
        &self,
        recording_active: bool,
        import_blocked: bool,
        cancelled: &impl Fn() -> bool,
    ) -> Result<DataMaintenanceLease, String> {
        self.begin_data_maintenance_inner(
            recording_active,
            import_blocked,
            cancelled,
            false,
            Wait::AudioDeletion,
        )
    }

    pub fn meeting_deletion_blocker(&self) -> Result<Option<String>, String> {
        let state = self
            .state
            .lock()
            .map_err(|_| "解析ロックを取得できません")?;
        Ok(state
            .admission(
                Request::new(Kind::MeetingDeletion, Scope::Global),
                self.shutdown.load(Ordering::SeqCst),
            )
            .blocker()
            .map(|kind| {
                match kind {
                    Kind::Shutdown => "終了処理中",
                    Kind::Restart => "保存先の切替後は終了して再起動が必要です",
                    Kind::ModelPreparation => "AIモデルの検査・準備中",
                    _ => "別のデータ操作が進行中です",
                }
                .to_owned()
            }))
    }

    pub fn begin_meeting_deletion(
        &self,
        storage: &Storage,
        meeting: &str,
    ) -> Result<DataMaintenanceLease, String> {
        self.begin_meeting_deletion_wait(storage, meeting, &|| false, Duration::from_secs(5))
    }

    pub(super) fn begin_meeting_deletion_wait(
        &self,
        storage: &Storage,
        meeting: &str,
        cancelled: &impl Fn() -> bool,
        timeout: Duration,
    ) -> Result<DataMaintenanceLease, String> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "解析ロックを取得できません")?;
        if !state
            .admission(
                Request::new(Kind::MeetingDeletion, Scope::Meeting(meeting)),
                self.shutdown.load(Ordering::SeqCst),
            )
            .can_reserve()
        {
            return Err("別のデータ操作・モデル準備・終了処理の完了後に削除してください".into());
        }
        let cancel = Arc::new(AtomicBool::new(false));
        state
            .meeting_deletions
            .insert(meeting.into(), cancel.clone());
        drop(state);
        let lease = DataMaintenanceLease {
            state: self.state.clone(),
            idle: self.idle.clone(),
            shutdown: self.shutdown.clone(),
            cancel,
            scope: MaintenanceScope::Meeting(meeting.into()),
        };
        let mut state = self.state.lock().map_err(|_| "削除予約を確認できません")?;
        let started = Instant::now();
        while state
            .notice_writers
            .iter()
            .any(|w| w.meeting.as_deref() == Some(meeting))
        {
            if cancelled() || lease.cancelled() || started.elapsed() >= timeout {
                drop(state);
                return Err(
                    "通知履歴の処理が終わらないため、データ操作を開始できませんでした".into(),
                );
            }
            state = state
                .wait_timeout(&self.idle, Duration::from_millis(25))
                .map_err(|_| "通知履歴の停止待ちを確認できません")?;
        }
        if cancelled() || lease.cancelled() {
            drop(state);
            return Err("削除の開始待ちを取り消しました".into());
        }
        // A different meeting's restored notice can hold SQLite and validate
        // its notice lease. Never wait for SQLite while holding this mutex.
        drop(state);
        storage.reserve_meeting_deletion(meeting)?;
        let mut reservation = MeetingReservation {
            storage,
            meeting,
            keep: false,
        };
        if cancelled() || lease.cancelled() {
            return Err("削除の開始待ちを取り消しました".into());
        }
        lease.validate_active()?;
        reservation.keep = true;
        Ok(lease)
    }

    #[cfg(any(unix, windows))]
    pub fn begin_deletion_maintenance(
        &self,
        storage: &Storage,
        operation: &str,
        recording_active: bool,
        import_blocked: bool,
        cancelled: &impl Fn() -> bool,
    ) -> Result<DataMaintenanceLease, String> {
        deletion::operations::authorize_review(storage, Some(operation))?;
        self.begin_data_maintenance_inner(
            recording_active,
            import_blocked,
            cancelled,
            storage.deletion_resume_restart_required(),
            Wait::Notices,
        )
    }

    fn begin_data_maintenance_inner(
        &self,
        recording_active: bool,
        import_blocked: bool,
        cancelled: &impl Fn() -> bool,
        deletion_resume: bool,
        wait: Wait,
    ) -> Result<DataMaintenanceLease, String> {
        self.begin_data_maintenance_with_elapsed(
            recording_active,
            import_blocked,
            cancelled,
            deletion_resume,
            wait,
            &|started: Instant| started.elapsed(),
        )
    }

    pub(super) fn begin_data_maintenance_with_elapsed(
        &self,
        recording_active: bool,
        import_blocked: bool,
        cancelled: &impl Fn() -> bool,
        deletion_resume: bool,
        wait: Wait,
        elapsed: &impl Fn(Instant) -> Duration,
    ) -> Result<DataMaintenanceLease, String> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "解析ロックを取得できません")?;
        let mut request = Request::new(Kind::GlobalMaintenance, Scope::Global);
        request.resume_after_restart = deletion_resume;
        request.drain_notices = wait != Wait::Nothing;
        let started = Instant::now();
        loop {
            let blocker = state
                .admission(request, self.shutdown.load(Ordering::SeqCst))
                .blocker();
            let refused = cancelled() || recording_active || import_blocked;
            if !refused && blocker.is_none() {
                break;
            }
            // 後始末と確認だけなら、終わるのを待つ。録音などが動いているときは待たない。
            let settling = matches!(
                blocker,
                Some(Kind::GlobalMaintenance | Kind::MeetingDeletion | Kind::Worker)
            );
            if refused || wait != Wait::AudioDeletion || !settling || elapsed(started) >= SETTLE {
                return Err(if wait == Wait::AudioDeletion {
                    "AI処理・録音・取り込みなどが動いているため、音声を削除できません。終わってから、もう一度削除してください"
                } else {
                    "AI処理・録音・取り込み・モデル準備・書き出し・終了処理が停止してからバックアップ／復元してください"
                }
                .into());
            }
            state = state
                .wait_timeout(&self.idle, Duration::from_millis(25))
                .map_err(|_| "解析ロックを取得できません")?;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        state.data_maintenance = Some(cancel.clone());
        drop(state);
        let lease = DataMaintenanceLease {
            state: self.state.clone(),
            idle: self.idle.clone(),
            shutdown: self.shutdown.clone(),
            cancel,
            scope: MaintenanceScope::Global,
        };
        let mut state = self.state.lock().map_err(|_| "削除予約を確認できません")?;
        let started = Instant::now();
        while !state.notice_writers.is_empty() {
            if cancelled() || lease.cancelled() || elapsed(started) >= Duration::from_secs(5) {
                drop(state);
                return Err("通知履歴の処理が終わらないため、削除を開始できませんでした".into());
            }
            state = state
                .wait_timeout(&self.idle, Duration::from_millis(25))
                .map_err(|_| "通知履歴の停止待ちを確認できません")?;
        }
        drop(state);
        if cancelled() || lease.cancelled() {
            return Err("削除の開始待ちを取り消しました".into());
        }
        Ok(lease)
    }

    #[cfg(any(unix, windows))]
    pub fn begin_audio_deletion_maintenance(
        &self,
        storage: &Storage,
        operation: &str,
        recording_active: bool,
        import_blocked: bool,
        cancelled: &impl Fn() -> bool,
    ) -> Result<DataMaintenanceLease, String> {
        deletion::audio::intent::authorize_review(storage, operation)?;
        self.begin_data_maintenance_inner(
            recording_active,
            import_blocked,
            cancelled,
            storage.deletion_resume_restart_required(),
            Wait::AudioDeletion,
        )
    }

    #[cfg(any(unix, windows))]
    pub fn begin_model_deletion_maintenance(
        &self,
        storage: &Storage,
        operation: &str,
        recording_active: bool,
        import_blocked: bool,
        cancelled: &impl Fn() -> bool,
    ) -> Result<DataMaintenanceLease, String> {
        deletion::models::intent::authorize_review(storage, operation)?;
        self.begin_model_deletion_inner(
            recording_active,
            import_blocked,
            cancelled,
            storage.deletion_resume_restart_required(),
        )
    }

    pub fn begin_model_deletion(
        &self,
        recording_active: bool,
        import_blocked: bool,
        cancelled: &impl Fn() -> bool,
    ) -> Result<DataMaintenanceLease, String> {
        self.begin_model_deletion_inner(recording_active, import_blocked, cancelled, false)
    }

    fn begin_model_deletion_inner(
        &self,
        recording_active: bool,
        import_blocked: bool,
        cancelled: &impl Fn() -> bool,
        deletion_resume: bool,
    ) -> Result<DataMaintenanceLease, String> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "モデル削除の所有を取得できません")?;
        let mut request = Request::new(Kind::ModelDeletion, Scope::ModelCatalog);
        request.resume_after_restart = deletion_resume;
        if cancelled()
            || recording_active
            || import_blocked
            || !state
                .admission(request, self.shutdown.load(Ordering::SeqCst))
                .can_reserve()
        {
            return Err("AI処理・録音・取り込み・モデル準備・データ操作・書き出し・終了処理が停止してからモデルを削除してください".into());
        }
        // Model files have no notification-history IO. Reserve the same start
        // gates as maintenance, but never pause or drain notification owners.
        Ok(self.reserve_model_deletion(&mut state, Arc::new(AtomicBool::new(false))))
    }

    pub(super) fn reserve_model_deletion(
        &self,
        state: &mut State,
        cancel: Arc<AtomicBool>,
    ) -> DataMaintenanceLease {
        state.model_deletion = Some(cancel.clone());
        DataMaintenanceLease {
            state: self.state.clone(),
            idle: self.idle.clone(),
            shutdown: self.shutdown.clone(),
            cancel,
            scope: MaintenanceScope::ModelDeletion,
        }
    }

    pub fn begin_export(&self) -> Result<ExportAdmissionLease, String> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "解析ロックを取得できません")?;
        if !state
            .admission(
                Request::new(Kind::Export, Scope::Global),
                self.shutdown.load(Ordering::SeqCst),
            )
            .can_reserve()
        {
            return Err("バックアップ・復元・書き出し・終了処理が進行中です".into());
        }
        let owner = Arc::new(AtomicBool::new(false));
        state.export_intent = true;
        state.export_owner = Some(owner.clone());
        Ok(ExportAdmissionLease {
            state: self.state.clone(),
            owner,
        })
    }
    // Companion-file writes may coexist with inference/recording, but not with
    // data copying, meeting/audio deletion or root cutover. Model deletion is
    // independent. Never reuse the Markdown lease or
    // make recording wait for a notification fsync.
    pub fn begin_notice_storage(&self) -> Result<NoticeStorageLease, String> {
        self.begin_scoped_notice_storage(None)
    }
    pub fn begin_scoped_notice_storage(
        &self,
        meeting: Option<&str>,
    ) -> Result<NoticeStorageLease, String> {
        self.try_begin_scoped_notice_storage(meeting)?
            .ok_or_else(|| "データ操作・保存先切替・終了処理中は通知履歴を保存できません".into())
    }
    pub fn try_begin_scoped_notice_storage(
        &self,
        meeting: Option<&str>,
    ) -> Result<Option<NoticeStorageLease>, String> {
        self.try_begin_meeting_files(meeting, false)
    }
    /// The same admission for background housekeeping of one meeting's files.
    /// The owner must watch `notice_storage_paused` and release when it is set.
    pub fn try_begin_housekeeping(
        &self,
        meeting: &str,
    ) -> Result<Option<NoticeStorageLease>, String> {
        self.try_begin_meeting_files(Some(meeting), true)
    }
    fn try_begin_meeting_files(
        &self,
        meeting: Option<&str>,
        housekeeping: bool,
    ) -> Result<Option<NoticeStorageLease>, String> {
        if meeting.is_some_and(|id| !mon_core::capture::request::valid_owner(id)) {
            return Err("通知履歴の会議IDが不正です".into());
        }
        let mut state = self
            .state
            .lock()
            .map_err(|_| "通知履歴の共有所有を取得できません")?;
        if !state
            .admission(
                Request::new(
                    Kind::Notice,
                    meeting.map_or(Scope::Unscoped, Scope::Meeting),
                ),
                self.shutdown.load(Ordering::SeqCst),
            )
            .can_reserve()
        {
            return Ok(None);
        }
        if state.notice_writers.len() >= 128 {
            return Err("通知履歴の共有所有が上限に達しました".into());
        }
        let cancel = Arc::new(AtomicBool::new(false));
        state.notice_writers.push(NoticeWriter {
            cancel: cancel.clone(),
            meeting: meeting.map(str::to_owned),
            housekeeping,
        });
        Ok(Some(NoticeStorageLease {
            state: self.state.clone(),
            shutdown: self.shutdown.clone(),
            idle: self.idle.clone(),
            cancel,
        }))
    }
}

impl NoticeStorageLease {
    pub fn validate_active(&self) -> Result<(), String> {
        let state = self
            .state
            .lock()
            .map_err(|_| "通知履歴の共有所有を確認できません")?;
        if self.cancel.load(Ordering::SeqCst)
            || self.shutdown.load(Ordering::SeqCst)
            || state.storage_restart_required
            || !state
                .notice_writers
                .iter()
                .any(|w| operation::same_owner(&w.cancel, &self.cancel))
        {
            return Err("通知履歴の共有所有は終了しました".into());
        }
        Ok(())
    }
}

impl NoticeLease for NoticeStorageLease {
    fn validate_active(&self) -> Result<(), String> {
        NoticeStorageLease::validate_active(self)
    }
}

impl NoticeAdmission for Admission {
    type Lease = NoticeStorageLease;
    fn try_begin_scoped_notice_storage(
        &self,
        meeting: Option<&str>,
    ) -> Result<Option<Self::Lease>, String> {
        Admission::try_begin_scoped_notice_storage(self, meeting)
    }
}

impl Drop for NoticeStorageLease {
    fn drop(&mut self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .notice_writers
            .retain(|w| !operation::same_owner(&w.cancel, &self.cancel));
        self.idle.notify_all();
    }
}

impl DataMaintenanceLease {
    pub fn meeting(&self) -> Option<&str> {
        match &self.scope {
            MaintenanceScope::Meeting(id) => Some(id),
            _ => None,
        }
    }
    pub fn is_model_deletion(&self) -> bool {
        matches!(self.scope, MaintenanceScope::ModelDeletion)
    }
    pub fn validate_meeting(&self, meeting: &str) -> Result<(), String> {
        self.validate_active()?;
        if self.meeting().is_some_and(|id| id != meeting) {
            return Err("削除予約の会議が一致しません".into());
        }
        Ok(())
    }
    pub fn validate_active(&self) -> Result<(), String> {
        if self.is_model_deletion() {
            return Err("モデル削除の所有では会議・音声・全体保守を実行できません".into());
        }
        self.validate_owned()
    }
    pub fn validate_model_deletion(&self) -> Result<(), String> {
        if !self.is_model_deletion() {
            return Err("モデル削除専用の実行排他を保持していません。対象を保持します".into());
        }
        self.validate_owned()
    }
    fn validate_owned(&self) -> Result<(), String> {
        let state = self
            .state
            .lock()
            .map_err(|_| "共有データ操作の所有を確認できません")?;
        let owner = match &self.scope {
            MaintenanceScope::Global => state.data_maintenance.as_ref(),
            MaintenanceScope::Meeting(id) => state.meeting_deletions.get(id),
            MaintenanceScope::ModelDeletion => state.model_deletion.as_ref(),
        };
        if self.cancelled()
            || !owner.is_some_and(|active| operation::same_owner(active, &self.cancel))
        {
            return Err("削除に必要な共有実行排他を保持していません。対象を保持します".into());
        }
        Ok(())
    }
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst) || self.shutdown.load(Ordering::SeqCst)
    }
}

impl MaintenanceAdmission for DataMaintenanceLease {
    fn validate_active(&self) -> Result<(), String> {
        DataMaintenanceLease::validate_active(self)
    }

    fn validate_meeting(&self, meeting: &str) -> Result<(), String> {
        DataMaintenanceLease::validate_meeting(self, meeting)
    }

    fn validate_model_deletion(&self) -> Result<(), String> {
        DataMaintenanceLease::validate_model_deletion(self)
    }

    fn cancelled(&self) -> bool {
        DataMaintenanceLease::cancelled(self)
    }
}

impl Drop for DataMaintenanceLease {
    fn drop(&mut self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(meeting) = self.meeting() {
            if state
                .meeting_deletions
                .get(meeting)
                .is_some_and(|active| operation::same_owner(active, &self.cancel))
            {
                state.meeting_deletions.remove(meeting);
                self.idle.notify_all();
            }
        }
        let owner = match self.scope {
            MaintenanceScope::Global => &mut state.data_maintenance,
            MaintenanceScope::ModelDeletion => &mut state.model_deletion,
            MaintenanceScope::Meeting(_) => return,
        };
        if operation::release_owned(owner, &self.cancel) {
            if self.is_model_deletion() && state.model_cleanup.active.take().is_some() {
                state.model_cleanup.revision += 1;
            }
            self.idle.notify_all();
        }
    }
}

impl Drop for ExportAdmissionLease {
    fn drop(&mut self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if operation::release_owned(&mut state.export_owner, &self.owner) {
            state.export_intent = false;
        }
    }
}
