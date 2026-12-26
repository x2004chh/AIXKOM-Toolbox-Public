//! One local inference at a time across clip, publish and local AI jobs.
//! Each window/request returns its slot; recording and stream selection never wait here.
use std::{
    collections::VecDeque,
    sync::{Condvar, LazyLock, Mutex},
    time::Duration,
};
#[derive(Default)]
struct State {
    next: u64,
    active: bool,
    pending: VecDeque<u64>,
}
#[derive(Default)]
struct Queue {
    state: Mutex<State>,
    wake: Condvar,
}
static LOCAL: LazyLock<Queue> = LazyLock::new(Queue::default);
pub(crate) fn acquire<E>(check: impl FnMut() -> Result<(), E>) -> Result<Permit<'static>, E> {
    LOCAL.acquire(check)
}
pub(crate) fn overview() -> (bool, usize) {
    let s = LOCAL.state.lock().unwrap_or_else(|e| e.into_inner());
    (s.active, s.pending.len())
}
pub(crate) struct Permit<'a> {
    queue: &'a Queue,
    id: u64,
    active: bool,
}
impl Queue {
    fn acquire<E>(&self, mut check: impl FnMut() -> Result<(), E>) -> Result<Permit<'_>, E> {
        let id = {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let id = s.next;
            s.next = s.next.wrapping_add(1);
            s.pending.push_back(id);
            id
        };
        let mut permit = Permit {
            queue: self,
            id,
            active: false,
        };
        loop {
            // Check cancellation/lease outside the queue lock, including when woken.
            check()?;
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if !s.active && s.pending.front() == Some(&id) {
                s.pending.pop_front();
                s.active = true;
                permit.active = true;
                return Ok(permit);
            }
            drop(
                self.wake
                    .wait_timeout(s, Duration::from_secs(2))
                    .unwrap_or_else(|e| e.into_inner()),
            );
        }
    }
}
impl Drop for Permit<'_> {
    fn drop(&mut self) {
        let mut s = self.queue.state.lock().unwrap_or_else(|e| e.into_inner());
        if self.active {
            s.active = false
        } else {
            s.pending.retain(|&x| x != self.id)
        }
        self.queue.wake.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cancellation_never_blocks_later_jobs_and_fifo_survives() {
        let q = Queue::default();
        let first = q.acquire(|| Ok::<_, ()>(())).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            for id in 1..=3 {
                let (registered, ready) = std::sync::mpsc::channel();
                let tx = tx.clone();
                let queue = &q;
                scope.spawn(move || {
                    let mut signal = Some(registered);
                    let permit = queue.acquire(|| {
                        if let Some(s) = signal.take() {
                            s.send(()).unwrap();
                        }
                        if id == 2 { Err(()) } else { Ok(()) }
                    });
                    if let Ok(_held) = permit {
                        tx.send(id).unwrap()
                    }
                });
                ready.recv_timeout(Duration::from_secs(3)).unwrap();
            }
            assert!(rx.try_recv().is_err());
            drop(first);
            assert_eq!(rx.recv_timeout(Duration::from_secs(3)).unwrap(), 1);
            assert_eq!(rx.recv_timeout(Duration::from_secs(3)).unwrap(), 3);
        });
        assert!(q.state.lock().unwrap().pending.is_empty());
    }
}
