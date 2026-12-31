//! Whether a running job must stop, as long work asks it: before every 64 KB of
//! a file it hashes and on every poll of a worker.
use std::cell::Cell;
use std::time::{Duration, Instant};

const INTERVAL: Duration = Duration::from_millis(50);

pub struct Cancellation<'a, R: Fn() -> bool> {
    stopping: &'a dyn Fn() -> bool,
    running: R,
    checked: Cell<Option<Instant>>,
    stopped: Cell<bool>,
}
impl<'a, R: Fn() -> bool> Cancellation<'a, R> {
    pub(super) fn new(stopping: &'a dyn Fn() -> bool, running: R) -> Self {
        Self {
            stopping,
            running,
            checked: Cell::new(None),
            stopped: Cell::new(false),
        }
    }
    /// For callbacks handed to long work. The job state is read at most once in
    /// 50 ms, and a stopped job stays stopped.
    pub fn requested(&self) -> bool {
        self.check(false)
    }
    /// For a decision between units of work: reads the job state now.
    pub fn requested_now(&self) -> bool {
        self.check(true)
    }
    fn check(&self, now: bool) -> bool {
        if (self.stopping)() || self.stopped.get() {
            return true;
        }
        if now
            || self
                .checked
                .get()
                .is_none_or(|checked| checked.elapsed() >= INTERVAL)
        {
            self.stopped.set(!(self.running)());
            self.checked.set(Some(Instant::now()));
        }
        self.stopped.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asking_for_every_block_reads_the_job_state_at_most_once_in_50_ms() {
        let reads = Cell::new(0_u128);
        let cancellation = Cancellation::new(&|| false, || {
            reads.set(reads.get() + 1);
            true
        });
        let started = Instant::now();
        // The number of 64 KB blocks of a 5.7 GB model.
        for _ in 0..87_000 {
            assert!(!cancellation.requested());
        }
        assert!(
            reads.get() <= 1 + started.elapsed().as_millis() / 50,
            "{} reads",
            reads.get()
        );
    }
    #[test]
    fn a_change_is_seen_after_the_interval_at_once_on_demand_and_stays() {
        let running = Cell::new(true);
        let cancellation = Cancellation::new(&|| false, || running.get());
        assert!(!cancellation.requested());
        running.set(false);
        std::thread::sleep(INTERVAL);
        assert!(cancellation.requested());
        running.set(true);
        assert!(cancellation.requested() && cancellation.requested_now());

        let cancellation = Cancellation::new(&|| false, || running.get());
        assert!(!cancellation.requested());
        running.set(false);
        assert!(cancellation.requested_now());
    }
    #[test]
    fn the_application_stopping_is_seen_without_a_read() {
        let stopping = Cell::new(false);
        let stop = || stopping.get();
        let cancellation = Cancellation::new(&stop, || true);
        assert!(!cancellation.requested());
        stopping.set(true);
        assert!(cancellation.requested());
    }
}
