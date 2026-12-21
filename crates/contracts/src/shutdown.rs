use serde::Serialize;
use std::{
    collections::{HashMap, hash_map::Entry},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ShutdownStatus {
    Open,
    ConfirmRequired {
        confirmation_id: u64,
        active_tasks: usize,
    },
    Stopping {
        active_tasks: usize,
    },
    TimedOut {
        active_tasks: usize,
    },
    Ready,
}

enum Phase {
    Open,
    Confirming(u64),
    Stopping(Instant),
    Closing,
}

/// The host serializes calls to the coordinator. A task registers before work
/// starts and calls finish after it has stopped, flushed and released resources.
pub struct ShutdownCoordinator {
    active: HashMap<String, Arc<AtomicBool>>,
    phase: Phase,
    confirmation_id: u64,
    timeout: Duration,
}

impl ShutdownCoordinator {
    pub fn new(timeout: Duration) -> Self {
        Self {
            active: HashMap::new(),
            phase: Phase::Open,
            confirmation_id: 0,
            timeout,
        }
    }

    /// Poll the returned token with Acquire ordering. Registration fails for
    /// duplicate job IDs or once the close flow has started.
    pub fn register(&mut self, job_id: String) -> Option<Arc<AtomicBool>> {
        if !matches!(self.phase, Phase::Open) {
            return None;
        }
        let Entry::Vacant(slot) = self.active.entry(job_id) else {
            return None;
        };
        Some(slot.insert(Arc::new(AtomicBool::new(false))).clone())
    }

    pub fn finish(&mut self, job_id: &str) {
        self.active.remove(job_id);
    }

    pub fn request_close(&mut self, now: Instant) -> ShutdownStatus {
        if self.active.is_empty() {
            self.phase = Phase::Closing;
        } else if matches!(self.phase, Phase::Open) {
            self.confirmation_id += 1;
            self.phase = Phase::Confirming(self.confirmation_id);
        }
        self.status(now)
    }

    /// Only the current confirmation can initiate cancellation. A decline
    /// reopens admission. Timeout keeps the window open and denies new jobs.
    pub fn confirm(&mut self, id: u64, accepted: bool, now: Instant) -> ShutdownStatus {
        if matches!(self.phase, Phase::Confirming(current) if current == id) {
            self.phase = if accepted {
                for cancelled in self.active.values() {
                    cancelled.store(true, Ordering::Release);
                }
                Phase::Stopping(now + self.timeout)
            } else {
                Phase::Open
            };
        }
        self.status(now)
    }

    pub fn status(&self, now: Instant) -> ShutdownStatus {
        let active_tasks = self.active.len();
        match self.phase {
            Phase::Open => ShutdownStatus::Open,
            Phase::Closing => ShutdownStatus::Ready,
            Phase::Confirming(confirmation_id) => ShutdownStatus::ConfirmRequired {
                confirmation_id,
                active_tasks,
            },
            Phase::Stopping(_) if active_tasks == 0 => ShutdownStatus::Ready,
            Phase::Stopping(deadline) if now >= deadline => {
                ShutdownStatus::TimedOut { active_tasks }
            }
            Phase::Stopping(_) => ShutdownStatus::Stopping { active_tasks },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closes_immediately_when_idle_and_blocks_late_starts() {
        let mut shutdown = ShutdownCoordinator::new(Duration::from_secs(5));
        assert_eq!(
            shutdown.request_close(Instant::now()),
            ShutdownStatus::Ready
        );
        assert!(shutdown.register("late".into()).is_none());
    }

    #[test]
    fn only_current_confirmation_cancels_and_close_waits_for_drain() {
        let now = Instant::now();
        let mut shutdown = ShutdownCoordinator::new(Duration::from_secs(5));
        let cancelled = shutdown.register("export".into()).unwrap();
        assert!(shutdown.register("export".into()).is_none());
        assert_eq!(
            shutdown.request_close(now),
            ShutdownStatus::ConfirmRequired {
                confirmation_id: 1,
                active_tasks: 1
            }
        );
        assert!(!cancelled.load(Ordering::Acquire));
        assert!(shutdown.register("late".into()).is_none());
        assert_eq!(shutdown.confirm(1, false, now), ShutdownStatus::Open);
        let other = shutdown.register("other".into()).unwrap();
        assert_eq!(
            shutdown.request_close(now),
            ShutdownStatus::ConfirmRequired {
                confirmation_id: 2,
                active_tasks: 2
            }
        );
        assert_eq!(
            shutdown.confirm(1, true, now),
            ShutdownStatus::ConfirmRequired {
                confirmation_id: 2,
                active_tasks: 2
            }
        );
        assert_eq!(
            shutdown.confirm(2, true, now),
            ShutdownStatus::Stopping { active_tasks: 2 }
        );
        assert!(cancelled.load(Ordering::Acquire));
        assert!(other.load(Ordering::Acquire));
        shutdown.finish("export");
        assert_eq!(
            shutdown.status(now),
            ShutdownStatus::Stopping { active_tasks: 1 }
        );
        shutdown.finish("other");
        assert_eq!(shutdown.status(now), ShutdownStatus::Ready);
    }

    #[test]
    fn timeout_does_not_allow_a_close_with_running_tasks() {
        let now = Instant::now();
        let timeout = Duration::from_secs(5);
        let mut shutdown = ShutdownCoordinator::new(timeout);
        shutdown.register("export".into()).unwrap();
        shutdown.request_close(now);
        shutdown.confirm(1, true, now);
        assert_eq!(
            shutdown.request_close(now + timeout),
            ShutdownStatus::TimedOut { active_tasks: 1 }
        );
        assert!(shutdown.register("late".into()).is_none());
        shutdown.finish("export");
        assert_eq!(shutdown.request_close(now + timeout), ShutdownStatus::Ready);
    }
}
