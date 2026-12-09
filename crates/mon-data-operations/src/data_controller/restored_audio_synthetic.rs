//! Test-only access to the real controller and shared lease; no product API.
//! The startup tests in `mon-startup` use it on a really moved workspace.
use super::*;
use mon_admission::data_maintenance::DataMaintenanceLease;
use mon_admission::Admission as AnalysisController;

pub struct Synthetic {
    controller: DataController,
    analysis: AnalysisController,
}
impl Synthetic {
    pub fn new(storage: &Storage) -> Self {
        let analysis = AnalysisController::default();
        if storage.deletion_resume_restart_required() {
            analysis.require_storage_restart();
        }
        Self {
            controller: DataController::default(),
            analysis,
        }
    }
    pub fn pending(&self, storage: &Storage, operation: &str) -> Result<Snapshot, String> {
        let lease = self.analysis.begin_audio_deletion_maintenance(
            storage,
            operation,
            false,
            false,
            &crate::test_support::never_cancelled,
        )?;
        let (s, _, previous) = self.controller.begin(Kind::AudioDeletion)?;
        Ok(self.finish(
            storage,
            Work::AudioDeletion(AudioTarget::Pending(operation.into()), previous),
            &s,
            &lease,
            &crate::test_support::never_cancelled,
            &|_| {},
        ))
    }
    pub fn fresh(&self, storage: &Storage, meeting: &str) -> Snapshot {
        let lease = self
            .analysis
            .begin_data_maintenance(false, false, &crate::test_support::never_cancelled)
            .unwrap();
        let (s, _, previous) = self.controller.begin(Kind::AudioDeletion).unwrap();
        self.finish(
            storage,
            Work::AudioDeletion(AudioTarget::Fresh(meeting.into()), previous),
            &s,
            &lease,
            &crate::test_support::never_cancelled,
            &|_| {},
        )
    }
    fn finish(
        &self,
        storage: &Storage,
        work: Work,
        s: &Snapshot,
        lease: &DataMaintenanceLease,
        check: &impl Fn() -> bool,
        progress: &impl Fn(&str),
    ) -> Snapshot {
        self.controller
            .finish(
                s.token.as_ref().unwrap(),
                work.run_admitted(storage, check, progress, Some(lease)),
            )
            .unwrap()
    }
    pub fn request(s: &Snapshot, action: Action) -> Request {
        Request {
            token: s.token.clone().unwrap(),
            confirmation_id: s
                .audio_deletion_preview
                .as_ref()
                .unwrap()
                .confirmation_id
                .clone(),
            action,
        }
    }
    pub fn denied(&self, s: &Snapshot, action: Action) -> bool {
        self.controller
            .begin_request(Self::request(s, action))
            .is_err()
    }
    pub fn replay(&self, request: Request) -> bool {
        self.controller.begin_request(request).unwrap().is_none()
    }
    pub fn admission(&self) -> String {
        let state = self.controller.state.lock().unwrap();
        let Some(Selection::AudioDeletion(p)) = &state.selection else {
            panic!("no audio selection");
        };
        p.admission_operation().unwrap().to_owned()
    }
    pub fn run(&self, storage: &Storage, s: &Snapshot, action: Action) -> Snapshot {
        self.stop_at(storage, s, action, "NEVER")
    }
    pub fn stop_at(
        &self,
        storage: &Storage,
        s: &Snapshot,
        action: Action,
        phase: &str,
    ) -> Snapshot {
        let cancelled = AtomicBool::new(false);
        self.run_observed(
            storage,
            s,
            action,
            &|| cancelled.load(Ordering::Acquire),
            &|p| {
                if p == phase {
                    cancelled.store(true, Ordering::Release);
                }
            },
        )
    }
    pub fn run_observed(
        &self,
        storage: &Storage,
        s: &Snapshot,
        action: Action,
        check: &impl Fn() -> bool,
        progress: &impl Fn(&str),
    ) -> Snapshot {
        let lease = self
            .analysis
            .begin_audio_deletion_maintenance(
                storage,
                &self.admission(),
                false,
                false,
                &crate::test_support::never_cancelled,
            )
            .unwrap();
        let (work, _, started) = self
            .controller
            .begin_request(Self::request(s, action))
            .unwrap()
            .unwrap();
        self.finish(storage, work, &started, &lease, check, progress)
    }
    pub fn page(&self, s: &Snapshot, offset: usize) -> audio_deletion::PathPage {
        self.controller
            .audio_deletion_page(
                &s.audio_deletion_preview.as_ref().unwrap().confirmation_id,
                offset,
            )
            .unwrap()
    }
}
