#![forbid(unsafe_code)]
use std::{collections::BTreeSet, io};
/// Must atomically persist the unique (room, broadcast) claim AND its queue row.
/// A false return means the durable queue already contains this broadcast.
pub trait QueueStore {
    fn claim_and_enqueue(&mut self, room: &str, broadcast: &str) -> io::Result<bool>;
}
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub struct MemoryQueue {
    pub jobs: BTreeSet<(String, String)>,
}
impl QueueStore for MemoryQueue {
    fn claim_and_enqueue(&mut self, room: &str, broadcast: &str) -> io::Result<bool> {
        Ok(self.jobs.insert((room.into(), broadcast.into())))
    }
}
pub fn observe(
    store: &mut impl QueueStore,
    room: &str,
    broadcast: Option<&str>,
) -> io::Result<bool> {
    match broadcast {
        Some(id) if !id.is_empty() && !room.is_empty() => store.claim_and_enqueue(room, id),
        _ => Ok(false),
    }
}
pub fn should_resume(
    saved_id: u64,
    saved_url: &str,
    id: u64,
    url: &str,
    armed: bool,
    state: &str,
    interrupted: bool,
) -> bool {
    armed
        && saved_id == id
        && saved_url == url
        && (state == "paused" || state == "stopped" && interrupted)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn durable_single_trigger() {
        let mut s = MemoryQueue::default();
        assert!(!observe(&mut s, "r", None).unwrap());
        assert!(observe(&mut s, "r", Some("b")).unwrap());
        let data = serde_json::to_vec(&s).unwrap();
        let mut s: MemoryQueue = serde_json::from_slice(&data).unwrap();
        assert!(!observe(&mut s, "r", Some("b")).unwrap());
        assert!(observe(&mut s, "r", Some("c")).unwrap());
    }
    #[test]
    fn manual_stop_and_changed_url_never_resume() {
        assert!(!should_resume(1, "a", 1, "a", true, "stopped", false));
        assert!(!should_resume(1, "a", 1, "b", true, "paused", true));
        assert!(should_resume(1, "a", 1, "a", true, "paused", false));
    }
}
