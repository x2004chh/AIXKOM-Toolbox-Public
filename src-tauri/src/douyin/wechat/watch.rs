//! Read-only edge detection on the alert worker. Never query a room, stop a
//! writer, or send paths, recorder errors, URLs or raw stream notes to WeChat.
use super::super::{matching, stream_info, text};
use super::{Recorder, commands::label};
use media_process::DirectoryGuard;
use serde_json::Value;
use std::{collections::BTreeMap, time::Instant};

const GIB: u64 = 1 << 30;
const STALE_SECONDS: u64 = 90;
const CONNECT_SECONDS: u64 = 90;
const STALL_SECONDS: u64 = 75;
const QUALITY_SECONDS: u64 = 42;
const SETTLE_SECONDS: u64 = 12;

#[derive(Default)]
pub(super) struct Watch {
    // Room key alone does not establish identity after a deletion or retarget.
    rooms: BTreeMap<(String, u64, String), Room>,
    since: Option<Instant>,
    last: Option<Instant>,
    stale: bool,
    disk: Edge<bool>,
}

// Only report a change after the same evidence has been present across polls.
struct Edge<T> {
    active: T,
    pending: Option<(T, Instant)>,
}

impl<T: Default> Default for Edge<T> {
    fn default() -> Self {
        Self {
            active: T::default(),
            pending: None,
        }
    }
}

impl<T: Copy + Eq> Edge<T> {
    fn changed(&mut self, next: T, now: Instant, seconds: u64) -> bool {
        if next == self.active {
            self.pending = None;
            return false;
        }
        if let Some((candidate, since)) = self.pending
            && candidate == next
        {
            if now.saturating_duration_since(since).as_secs() < seconds {
                return false;
            }
        } else if seconds != 0 {
            self.pending = Some((next, now));
            return false;
        }
        self.active = next;
        self.pending = None;
        true
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Problem {
    Missing,
    DiskStop,
    Stopped,
    Connecting,
    Check,
    Stalled,
}

#[derive(Default)]
struct Room {
    fault: Edge<Option<Problem>>,
    last_failure: u64,
    failures: u8,
    bytes: Option<(u64, Instant)>,
    session: Option<(String, u64)>,
    quality: QualityWatch,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Format {
    width: u64,
    height: u64,
    fps: Option<u32>,
}

impl Format {
    fn read(row: &Value) -> Option<Self> {
        let probe = stream_info(text(row, "status"), &row["quality_note"])?;
        let fps = probe["fps"]
            .as_f64()
            .filter(|v| (1.0..=240.0).contains(v))
            .map(|v| v.round() as u32);
        Some(Self {
            width: probe["width"].as_u64()?,
            height: probe["height"].as_u64()?,
            fps,
        })
    }

    fn area(self) -> u64 {
        self.width * self.height
    }

    fn summary(self) -> String {
        let mut result = format!("{}×{}", self.width, self.height);
        if let Some(fps) = self.fps {
            result.push_str(&format!(" {fps}帧"));
        }
        result
    }
}

#[derive(Default)]
struct QualityWatch {
    reference: Option<Format>,
    stable: Edge<Option<Format>>,
    low: Edge<bool>,
}

impl QualityWatch {
    fn break_sample(&mut self) {
        self.stable.pending = None;
        self.low.pending = None;
    }

    fn observe(&mut self, current: Option<Format>, now: Instant) -> Option<String> {
        let Some(current) = current else {
            self.break_sample();
            return None;
        };
        // Ignore a fleeting advertised high rate before the recorder has had
        // time to measure packets. Never compare against a fixed "1080p" goal.
        if self.stable.changed(Some(current), now, QUALITY_SECONDS)
            && self.reference.is_none_or(|old| {
                current.area() > old.area()
                    || (current.area() == old.area() && current.fps > old.fps)
            })
        {
            self.reference = Some(current);
        }
        let old = self.reference?;
        let same_size = (old.width, old.height) == (current.width, current.height);
        let high_fps = old.fps.is_some_and(|v| v >= 30);
        let fewer_pixels = current.area() * 100 < old.area() * 80;
        if !fewer_pixels && same_size && high_fps && current.fps.is_none() {
            self.low.pending = None;
            return None;
        }
        let fps_limit = if self.low.active { 28 } else { 24 };
        let low =
            fewer_pixels || (same_size && high_fps && current.fps.is_some_and(|v| v <= fps_limit));
        if !self
            .low
            .changed(low, now, if low { QUALITY_SECONDS } else { SETTLE_SECONDS })
        {
            return None;
        }
        Some(if low {
            format!(
                "本场画质从 {} 降至 {}，仍在录制",
                old.summary(),
                current.summary()
            )
        } else {
            format!("录制画质已恢复至 {}", current.summary())
        })
    }
}

impl Room {
    fn resumed_after_gap(&mut self) {
        self.bytes = None;
        self.fault.pending = None;
        self.quality.break_sample();
        self.failures = 0;
        self.last_failure = 0;
    }

    fn record(&mut self, row: &Value, now: Instant, messages: &mut Vec<String>) {
        let status = text(row, "status");
        let code = text(row, "error_code");
        let recording = status == "recording";
        let waiting = matches!(status, "waiting" | "monitoring");
        let offline = waiting && matches!(code, "STREAM_OFFLINE" | "STREAM_ENDED");
        let resolve = waiting && code == "RESOLVE_FAILED";
        if resolve {
            let stamp = row["last_checked_at"].as_u64().unwrap_or(0);
            if stamp > self.last_failure {
                self.last_failure = stamp;
                self.failures = self.failures.saturating_add(1);
            }
        } else if !matches!(status, "resolving" | "running") {
            self.last_failure = 0;
            self.failures = 0;
        }
        if offline && self.fault.active.is_none() {
            *self = Self::default();
            return;
        }
        if !recording {
            self.bytes = None;
            self.quality.break_sample();
            if offline || status == "error" {
                self.session = None;
                self.quality = QualityWatch::default();
            }
        }
        let mut growing = false;
        let mut quality_message = None;
        let (problem, delay) = if status=="missing" {(Some(Problem::Missing),30)} else if status == "error" {
            (
                Some(if code == "DISK_LOW" {
                    Problem::DiskStop
                } else {
                    Problem::Stopped
                }),
                SETTLE_SECONDS,
            )
        } else if offline {
            (None, SETTLE_SECONDS)
        } else if recording {
            let started = row["recording_started_at"].as_u64().unwrap_or(0);
            let session = (text(row, "naming_session_id").to_owned(), started);
            if self.session.as_ref() != Some(&session) {
                self.quality = QualityWatch::default();
                self.bytes = None;
                self.session = Some(session);
            }
            let stalled = match row["file_size"].as_u64() {
                Some(size) => {
                    let (prev, since) = self.bytes.get_or_insert((size, now));
                    if *prev != size {
                        growing = size > *prev;
                        *prev = size;
                        *since = now;
                    }
                    now.saturating_duration_since(*since).as_secs() >= STALL_SECONDS
                }
                None => {
                    self.bytes = None;
                    false
                }
            };
            if !stalled && (started > 0 || !text(row, "naming_session_id").is_empty()) {
                quality_message = self.quality.observe(Format::read(row), now);
            }
            if stalled {
                (Some(Problem::Stalled), 0)
            } else if self.fault.active.is_some() && !growing {
                // Merely reporting "recording" is not proof the file grew.
                self.fault.pending = None;
                (self.fault.active, 0)
            } else {
                (None, SETTLE_SECONDS)
            }
        } else if resolve && row["recording_started_at"].as_u64().unwrap_or(0) == 0 {
            if self.failures < 3 {
                self.fault.pending = None;
                return;
            }
            (Some(Problem::Check), 0)
        } else if matches!(
            status,
            "connecting" | "resolving" | "running" | "reconnecting"
        ) || (waiting && matches!(code, "RESOLVE_FAILED" | "DEAD" | "STALLED"))
        {
            (Some(Problem::Connecting), CONNECT_SECONDS)
        } else {
            // A fresh start or a waiting row without a confirmed result
            // cannot prove either a failed check or recovery.
            self.fault.pending = None;
            return;
        };
        let changed = self.fault.changed(problem, now, delay);
        if !changed && quality_message.is_none() {
            return;
        }
        let mut name = label(text(row, "anchor"));
        if name.is_empty() {
            name = "抖音直播间".to_owned();
        }
        if changed {
            let reason = match problem {
                Some(Problem::Missing) => "监控任务连续 30 秒未返回，已保留设置并继续核对",
                Some(Problem::DiskStop) => "录制因磁盘不足停止，请释放空间后重新启用监控",
                Some(Problem::Stopped) => "录制服务报错，监控已中断，请检查后重新启用",
                Some(Problem::Connecting) => "持续 90 秒未能接通直播流，请查看监控状态",
                Some(Problem::Check) => "连续 3 次未能检查开播，请检查网络或抖音登录",
                Some(Problem::Stalled) => "录像文件已连续 75 秒未增长，请检查录制",
                None if recording => "录制已恢复，录像文件持续写入",
                None => "开播检查已恢复，当前未开播",
            };
            messages.push(format!("{name} · {reason}"));
        }
        if let Some(detail) = quality_message {
            messages.push(format!("{name} · {detail}"));
        }
    }
}

impl Watch {
    pub(super) fn poll(&mut self, owner: &Recorder) -> Vec<String> {
        let Ok(bindings) = owner.bindings() else {
            // The refresh loop also reads this file, so its heartbeat will fail.
            return self.heartbeat(self.last, owner.active(), Instant::now()).1;
        };
        let (stamp, rows) = {
            let snapshot = owner.snapshot();
            // Copy only bounded public fields. In particular, do not duplicate
            // per-recording history, headers, file paths or diagnostic text.
            let rows = bindings
                .iter()
                .filter_map(|(key, binding)| {
                    let Some(item)=matching(&snapshot.rows,binding) else{
                        return binding.armed.then(||((key.clone(),binding.id,binding.url.clone()),
                            serde_json::json!({"status":"missing","anchor":format!("监控任务 {}",binding.id)})))
                    };
                    let mut row = Value::Object(Default::default());
                    for k in [
                        "status",
                        "error_code",
                        "anchor",
                        "last_checked_at",
                        "recording_started_at",
                        "naming_session_id",
                        "quality_note",
                        "file_size",
                        "pending_stop",
                    ] {
                        if let Some(v) = item.get(k)
                            && (v.is_number() || v.as_str().is_some_and(|s| s.len() <= 512))
                        {
                            row[k] = v.clone();
                        }
                    }
                    Some(((key.clone(), binding.id, binding.url.clone()), row))
                })
                .collect::<BTreeMap<_, _>>();
            (snapshot.refreshed, rows)
        };
        let now = Instant::now();
        let armed = bindings.values().any(|b| b.armed);
        let (fresh, mut out) = self.heartbeat(stamp, armed, now);
        let mut needed = armed;
        if fresh && self.last != stamp {
            self.last = stamp;
            self.rooms.retain(|key, _| rows.contains_key(key));
            for (key, row) in rows {
                let status = text(&row, "status");
                let bound = bindings.get(&key.0).is_some_and(|b| b.armed);
                if (!bound && status != "error")
                    || !text(&row, "pending_stop").is_empty()
                    || matches!(status, "paused" | "stopped" | "stopping" | "done" | "idle")
                {
                    self.rooms.remove(&key);
                    continue;
                }
                needed |= text(&row, "error_code") == "DISK_LOW";
                self.rooms
                    .entry(key)
                    .or_default()
                    .record(&row, now, &mut out);
            }
        }
        if needed || self.disk.active {
            let space = DirectoryGuard::open(&owner.videos)
                .and_then(|dir| dir.disk_space())
                .ok()
                .map(|d| d.caller_available_bytes);
            self.disk_status(space, now, &mut out);
        }
        out
    }

    fn heartbeat(
        &mut self,
        stamp: Option<Instant>,
        armed: bool,
        now: Instant,
    ) -> (bool, Vec<String>) {
        let startup = *self.since.get_or_insert(now);
        let elapsed = now
            .saturating_duration_since(stamp.unwrap_or(startup))
            .as_secs();
        let mut out = Vec::new();
        let stale = armed && elapsed >= STALE_SECONDS;
        if stale != self.stale {
            self.stale = stale;
            if stale {
                out.push("录制服务已超过 90 秒未更新状态，请在电脑检查监控".into());
            } else if armed && stamp.is_some() {
                out.push("录制服务已恢复更新".into());
            }
        }
        let fresh = stamp.is_some() && elapsed < 18;
        if !fresh {
            for room in self.rooms.values_mut() {
                room.resumed_after_gap();
            }
        }
        (fresh, out)
    }

    fn disk_status(&mut self, free: Option<u64>, now: Instant, out: &mut Vec<String>) {
        let Some(bytes) = free else {
            self.disk.pending = None;
            return;
        };
        let low = bytes < if self.disk.active { 22 * GIB } else { 20 * GIB };
        if self.disk.changed(low, now, SETTLE_SECONDS) {
            let free = bytes as f64 / GIB as f64;
            out.push(if low {
                format!("录像盘剩余 {free:.1} GiB，低于 20 GiB，请及时释放空间")
            } else {
                format!("录像盘空间已恢复，剩余 {free:.1} GiB")
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::{Binding, Bindings};
    use super::*;
    use serde_json::json;
    use std::time::Duration;

    fn sample(width: u64, fps: f64, bytes: u64, started: u64) -> Value {
        let note = json!({"width":width, "height":width*16/9, "fps":fps,
                          "bitrate_kbps":2600, "partial":true});
        json!({"anchor":"测试男装","status":"recording", "file_size":bytes,
               "recording_started_at":started,"quality_note":format!("AIXQ1:{note}")})
    }

    #[test]
    fn native_low_quality_and_new_session_are_not_downgrades() {
        let t = Instant::now();
        let mut room = Room::default();
        let mut messages = vec![];
        for (time, w, rate, session) in [
            (0, 720, 22., 1),
            (60, 720, 22., 1),
            (90, 1080, 30., 1),
            (140, 1080, 30., 1),
            (150, 720, 22., 2),
            (210, 720, 22., 2),
        ] {
            room.record(
                &sample(w, rate, time + 1, session),
                t + Duration::from_secs(time),
                &mut messages,
            );
        }
        assert!(messages.is_empty());
    }

    #[test]
    fn reports_only_a_sustained_drop_and_stable_recovery_in_one_broadcast() {
        for (width, fps) in [(720, 30.), (1080, 22.)] {
            let t = Instant::now();
            let mut room = Room::default();
            let mut messages = vec![];
            for (time, w, rate) in [
                (0, 1080, 29.97),
                (45, 1080, 30.),
                (52, width, fps),
                (65, 1080, 30.),
                (80, width, fps),
                (125, width, fps),
                (180, width, fps),
                (190, 1080, 30.),
                (208, 1080, 30.),
            ] {
                room.record(
                    &sample(w, rate, time + 1, 1),
                    t + Duration::from_secs(time),
                    &mut messages,
                );
            }
            assert_eq!(messages.len(), 2);
            assert!(messages[0].contains("1080×1920 30帧") && messages[0].contains("降至"));
            assert!(messages[1].contains("已恢复"));
        }
    }

    #[test]
    fn check_failures_require_distinct_attempts_and_no_raw_diagnostics_escape() {
        let t = Instant::now();
        let mut room = Room::default();
        let mut out = vec![];
        for (s, attempt) in [
            (0, 1),
            (6, 1),
            (12, 1),
            (60, 2),
            (72, 2),
            (120, 3),
            (180, 4),
        ] {
            room.record(
                &json!({"status":"waiting","error_code":"RESOLVE_FAILED",
                "error_message":"secret","anchor":"https://example.invalid/path",
                "last_checked_at":attempt}),
                t + Duration::from_secs(s),
                &mut out,
            );
            assert_eq!(out.len(), usize::from(attempt >= 3));
        }
        assert!(
            out[0].contains("连续 3 次") && !out[0].contains("secret") && !out[0].contains("https")
        );
        for s in [185, 198, 250] {
            room.record(
                &json!({"status":"waiting","error_code":"STREAM_OFFLINE"}),
                t + Duration::from_secs(s),
                &mut out,
            );
        }
        assert_eq!(out.len(), 2);
        assert!(out[1].contains("开播检查已恢复"));
    }

    #[test]
    fn reconnect_grace_and_stall_require_real_evidence() {
        let t = Instant::now();
        let mut room = Room::default();
        let mut out = vec![];
        let reconnect = json!({"status":"reconnecting","error_code":"DEAD"});
        let ended = json!({"status":"waiting","error_code":"STREAM_ENDED"});
        room.record(&reconnect, t, &mut out);
        room.record(&ended, t + Duration::from_secs(60), &mut out);
        for s in [70, 160] {
            room.record(
                &json!({"status":"recording"}),
                t + Duration::from_secs(s),
                &mut out,
            );
        }
        assert!(out.is_empty());
        room.record(&reconnect, t + Duration::from_secs(170), &mut out);
        room.record(
            &json!({"status":"connecting"}),
            t + Duration::from_secs(265),
            &mut out,
        );
        assert_eq!(out.len(), 1);
        for (s, bytes) in [
            (270, 5),
            (276, 6),
            (290, 7),
            (366, 7),
            (380, 7),
            (390, 10),
            (402, 11),
        ] {
            room.record(
                &sample(720, 22., bytes, 1),
                t + Duration::from_secs(s),
                &mut out,
            );
        }
        assert_eq!(out.len(), 4);
        assert!(out[1].contains("录制已恢复"));
        assert!(out[2].contains("未增长"));
        assert!(out[3].contains("录制已恢复"));
    }

    #[test]
    fn disk_and_heartbeat_have_one_edge_in_each_direction() {
        let t = Instant::now();
        let mut w = Watch::default();
        let mut out = vec![];
        for (s, gib) in [
            (0, 19),
            (15, 18),
            (30, 21),
            (45, 19),
            (60, 22),
            (75, 22),
            (90, 25),
        ] {
            w.disk_status(Some(gib * GIB), t + Duration::from_secs(s), &mut out);
        }
        assert_eq!(out.len(), 2);
        assert!(out[0].contains("低于") && out[1].contains("已恢复"));
        assert!(w.heartbeat(None, true, t).1.is_empty());
        assert_eq!(
            w.heartbeat(Some(t), true, t + Duration::from_secs(95))
                .1
                .len(),
            1
        );
        assert!(
            w.heartbeat(Some(t), true, t + Duration::from_secs(100))
                .1
                .is_empty()
        );
        let now = t + Duration::from_secs(108);
        assert_eq!(w.heartbeat(Some(now), true, now).1.len(), 1);
        assert!(
            w.heartbeat(Some(now), false, now + Duration::from_secs(130))
                .1
                .is_empty()
        );
    }

    #[test]
    fn accepts_only_bound_id_and_url_on_automatic_disk_stop() {
        let temp = tempfile::tempdir().unwrap();
        let owner = Recorder::new(temp.path(), temp.path());
        let mut bindings = Bindings::new();
        bindings.insert(
            "my-room".into(),
            Binding {
                id: 8,
                url: "my-url".into(),
                armed: false,
            },
        );
        owner.write(&bindings).unwrap();
        let mut watch = Watch::default();
        for (id, url, status) in [
            (9, "my-url", "error"),
            (8, "other", "error"),
            (8, "my-url", "paused"),
            (8, "my-url", "stopping"),
            (8, "my-url", "stopped"),
            (8, "my-url", "recording"),
        ] {
            {
                let mut snap = owner.snapshot();
                snap.refreshed = Some(Instant::now());
                snap.rows =
                    vec![json!({"id":id,"url":url,"status":status,"error_code":"DISK_LOW"})];
            }
            assert!(watch.poll(&owner).is_empty());
            assert!(watch.rooms.is_empty());
        }
        {
            let mut snap = owner.snapshot();
            snap.refreshed = Some(Instant::now());
            snap.rows =
                vec![json!({"id":8,"url":"my-url","status":"error","error_code":"DISK_LOW"})];
        }
        assert!(watch.poll(&owner).is_empty());
        let state = watch.rooms.values_mut().next().unwrap();
        state.fault.pending.as_mut().unwrap().1 = Instant::now() - Duration::from_secs(15);
        owner.snapshot().refreshed = Some(Instant::now());
        let out = watch.poll(&owner);
        assert_eq!(out.len(), 1);
        assert!(out[0].contains("磁盘不足停止"));
        assert!(watch.poll(&owner).is_empty());
        assert!(!owner.engine.running());
    }
}
