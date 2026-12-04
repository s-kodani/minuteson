//! Ephemeral observations. A unit only completes through its durable checkpoint.
use crate::storage::JobSnapshot;
use mon_contracts::{MinutesRuntimeBackend, MinutesRuntimePhase, MinutesRuntimeProgress};
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

static NEXT_INVOCATION: AtomicU64 = AtomicU64::new(1);

pub(crate) struct Sample {
    pub(super) phase: MinutesRuntimePhase,
    pub(super) output_bytes: Option<u64>,
}

impl Sample {
    pub(super) fn phase(phase: MinutesRuntimePhase) -> Self {
        Self {
            phase,
            output_bytes: None,
        }
    }

    pub(super) fn output(bytes: u64) -> Self {
        Self {
            phase: MinutesRuntimePhase::Generating,
            output_bytes: Some(bytes),
        }
    }
}
pub(super) struct Observer<'a> {
    job: &'a JobSnapshot,
    started: Instant,
    started_at: i64,
    invocation: String,
    invocation_order: u64,
    sequence: Cell<u64>,
    index: usize,
    merge: bool,
    backend: Option<MinutesRuntimeBackend>,
    publish: &'a dyn Fn(MinutesRuntimeProgress),
}
impl<'a> Observer<'a> {
    pub(super) fn new(
        job: &'a JobSnapshot,
        index: usize,
        merge: bool,
        publish: &'a dyn Fn(MinutesRuntimeProgress),
    ) -> Self {
        Self {
            job,
            started: Instant::now(),
            started_at: chrono::Utc::now().timestamp_millis(),
            invocation: uuid::Uuid::new_v4().to_string(),
            invocation_order: NEXT_INVOCATION.fetch_add(1, Ordering::Relaxed),
            sequence: Cell::new(0),
            index,
            merge,
            backend: None,
            publish,
        }
    }
    pub(super) fn with_backend(mut self, backend: Option<MinutesRuntimeBackend>) -> Self {
        self.backend = backend;
        self
    }
    pub(super) fn emit(&self, sample: Sample) {
        self.sequence.set(self.sequence.get() + 1);
        (self.publish)(MinutesRuntimeProgress {
            job_id: self.job.id.clone(),
            spec_hash: self.job.spec_hash.clone(),
            attempt: self.job.attempt,
            unit_index: self.index as u64,
            invocation: self.invocation.clone(),
            invocation_order: self.invocation_order,
            started_at_utc_ms: self.started_at,
            sequence: self.sequence.get(),
            phase: sample.phase,
            merge: self.merge,
            backend: self.backend,
            elapsed_ms: self.started.elapsed().as_millis() as u64,
            output_bytes: sample.output_bytes,
        });
    }
}
