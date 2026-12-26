//! Native policy shared by startup probes and verified local handoffs.
//! C ABI by value; never lend pointers, URLs or account data to this library.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Track {
    width: u32,
    height: u32,
    fps: f64,
    kbps: u32,
    audio: u32,
}
impl Track {
    fn cadence(self) -> u32 {
        if self.fps > 0. && self.fps <= 240. {
            self.fps.round() as u32
        } else {
            0
        }
    }
    fn area(self) -> u64 {
        self.width as u64 * self.height as u64
    }
    fn same(self, new: Self) -> bool {
        self.width == new.width && self.height == new.height
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn aix_score(t: Track) -> u64 {
    (u64::from(t.audio != 0) << 57)
        | (t.area().min((1 << 29) - 1) << 28)
        | ((t.cadence() as u64) << 20)
        | u64::from(t.kbps.min(1048575))
}
#[unsafe(no_mangle)]
pub extern "C" fn aix_faster(old: Track, new: Track) -> bool {
    let (a, b) = (old.cadence(), new.cadence());
    old.same(new)
        && a > 0
        && b >= a + 5
        && b * 5 >= a * 6
        && (b <= 30 || new.kbps == 0 || new.kbps as u64 * 100 >= old.kbps as u64 * 85)
}
#[unsafe(no_mangle)]
pub extern "C" fn aix_upgrade(old: Track, new: Track) -> bool {
    if new.audio == 0
        || old.area() == 0
        || new.width < old.width
        || new.height < old.height
        || (new.fps > 0. && new.fps < old.fps * 0.8)
    {
        return false;
    }
    if new.area() as f64 >= old.area() as f64 * 1.15 {
        return true;
    }
    if !old.same(new) {
        return false;
    }
    let (a, b) = (old.kbps as u64, new.kbps as u64);
    old.audio == 0
        || aix_faster(old, new)
        || (old.cadence() > 0
            && new.cadence() == old.cadence()
            && a > 0
            && b >= a + 700
            && b * 10 >= 17 * a)
}
#[unsafe(no_mangle)]
pub extern "C" fn aix_interval(t: Track, partial: bool, attempt: u32) -> u32 {
    let side = t.width.min(t.height);
    if t.audio == 0 || side < 720 {
        [10, 20, 40, 60][attempt.min(3) as usize]
    } else if partial || side < 1080 || t.cadence() < 30 {
        [45, 90, 150][attempt.min(2) as usize]
    } else {
        300
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn choose_then_verify() {
        let a = Track {
            width: 720,
            height: 1280,
            fps: 22.,
            kbps: 3000,
            audio: 1,
        };
        let b = Track {
            fps: 29.97,
            kbps: 2200,
            ..a
        };
        let c = Track {
            width: 1080,
            height: 1920,
            ..b
        };
        assert!(aix_score(b) > aix_score(a) && aix_upgrade(a, b) && aix_upgrade(b, c));
        assert!(!aix_upgrade(b, Track { audio: 0, ..c }));
        assert!(!aix_upgrade(c, b));
        assert_eq!(aix_interval(c, false, 0), 300);
        assert_eq!(aix_interval(c, true, u32::MAX), 150);
    }
}

// Adapter supplies measured values only. Decisions use monotonic elapsed times.
#[unsafe(no_mangle)]
pub extern "C" fn aix_stalled(seconds: f64, seen: bool, start: u32, stall: u32) -> bool {
    seconds > f64::from(if seen { stall } else { start })
}
#[unsafe(no_mangle)]
pub extern "C" fn aix_backoff(attempt: u32, cap: u32, failures: u32, max_failures: u32) -> i64 {
    if failures >= max_failures {
        -1
    } else {
        i64::from((1u32 << attempt.min(6)).min(cap))
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn aix_boundary(
    free: u64,
    reserve: u64,
    elapsed: f64,
    rotate: f64,
    segmented: bool,
) -> u32 {
    if free < reserve {
        2
    } else if segmented && elapsed > rotate {
        1
    } else {
        0
    }
}
#[test]
fn lifecycle() {
    assert!(!aix_stalled(41., true, 40, 45));
    assert!(aix_stalled(41., false, 40, 45));
    assert_eq!(aix_backoff(8, 60, 4, 5), 60);
    assert_eq!(aix_backoff(9, 60, 5, 5), -1);
    assert_eq!(aix_boundary(0, 1, 100., 10., true), 2);
    assert_eq!(aix_boundary(10, 1, 100., 10., true), 1);
}
