use crate::liveclip_host::fault;
use liveclip_service::{AsrWindow, ContainerOrigin, ErrorCode, TaskError, TaskResult, TimeSpan};

pub(super) fn unproven() -> TaskError {
    fault(ErrorCode::InsufficientEvidence, "asr_range_unproven", false)
}

/// Continuous ranges in microseconds relative to the sealed container's origin.
/// Keep the ranges rather than the full ffprobe report across the worker calls.
pub(super) struct Coverage(Vec<(i128, i128)>);

impl Coverage {
    // Only the tail of the last verified packet can be shorter than the movie.
    // Do not bridge gaps between ranges or extrapolate into another window.
    pub(super) fn extend_aac_tail(&mut self, movie_ms: u64) -> TaskResult<u64> {
        let finish = i128::from(movie_ms) * 1000;
        let &mut (_, ref mut last) = self.0.last_mut().ok_or_else(unproven)?;
        let delta = finish - *last;
        // Long live replays can finish video a few hundred milliseconds after
        // the last audio access unit. Keep the old short-file limit and bound
        // longer tails to 0.1% of the recording and at most one second.
        let max_tail_us = i128::from(movie_ms.clamp(250_000, 1_000_000));
        if delta > max_tail_us || self.0.len() != 1 {
            return Err(unproven());
        }
        if delta > 0 {
            self.0[0].1 = finish;
        }
        Ok(delta.max(0) as u64)
    }

    pub(super) fn verify(&self, window: &AsrWindow) -> TaskResult<()> {
        let from = i128::from(window.decode.start_ms) * 1000;
        let through = i128::from(window.decode.end_ms) * 1000;
        let first = self.0.partition_point(|&(_, end)| end <= from);
        match self.0.get(first) {
            Some(&(start, end)) if start <= from + 1 && through <= end => Ok(()),
            _ => Err(unproven()),
        }
    }
}

pub(super) fn coverage(
    report: &[u8],
    origin: ContainerOrigin,
    time_base: &str,
    mp4_start_pts: Option<i64>,
) -> TaskResult<Coverage> {
    let (num, den) = time_base.split_once('/').ok_or_else(unproven)?;
    let (num, den) = (
        num.parse::<u32>().map_err(|_| unproven())?,
        den.parse::<u32>().map_err(|_| unproven())?,
    );
    if num == 0 || den == 0 || origin.numerator == 0 || origin.denominator == 0 {
        return Err(unproven());
    }
    let micros = |pts: i128, num: u32, den: u32| {
        (pts * i128::from(num) * 1_000_000).div_euclid(i128::from(den))
    };
    let zero = micros(i128::from(origin.pts), origin.numerator, origin.denominator);
    let mut ranges: Vec<(i128, i128)> = Vec::new();
    let mut previous = None;
    for line in std::str::from_utf8(report)
        .map_err(|_| unproven())?
        .lines()
        .filter(|line| !line.is_empty())
    {
        let mut pts = None;
        let mut duration = None;
        for (key, value) in line.split('|').filter_map(|field| field.split_once('=')) {
            match key {
                "pts" => pts = value.parse::<i64>().ok(),
                "duration" => duration = value.parse::<i64>().ok().filter(|&length| length > 0),
                _ => {}
            }
        }
        let (pts, duration) = pts.zip(duration).ok_or_else(unproven)?;
        let start = micros(i128::from(pts), num, den) - zero;
        let finish = micros(i128::from(pts) + i128::from(duration), num, den) - zero;
        if previous.is_some_and(|previous| start < previous) {
            return Err(unproven());
        }
        previous = Some(start);
        // Imported MP4 can start video slightly before audio (149 ms in L11d).
        // Only accept a short, declared lead-in matching the first audio packet.
        // The decoder's first_pts=0 fills that prefix without moving later speech.
        let start =
            if ranges.is_empty() && mp4_start_pts == Some(pts) && (1..=250_000).contains(&start) {
                0
            } else {
                start
            };
        // Microsecond rounding may split identical packet boundaries by one microsecond.
        match ranges.last_mut() {
            Some((_, end)) if start <= *end + 1 => *end = (*end).max(finish),
            _ => ranges.push((start, finish)),
        }
    }
    Ok(Coverage(ranges))
}

/// An AAC-LC access unit normally decodes to 1024 samples. Live MP4 files can
/// shorten it or stretch its timestamp. Measure deviations on the media clock.
/// Permit rare short gaps only in long recordings and record the actual holes.
/// Never waive monotonicity, packet coverage, or decoding checks.
pub(super) fn aac_adjustments(
    report: &[u8],
    rate: u32,
    origin: ContainerOrigin,
    movie_ms: u64,
) -> TaskResult<Vec<TimeSpan>> {
    if !(8_000..=96_000).contains(&rate) || origin.denominator == 0 {
        return Err(unproven());
    }
    let time = |pts: i128| {
        (pts * 1_000_000).div_euclid(i128::from(rate))
            - (i128::from(origin.pts) * i128::from(origin.numerator) * 1_000_000)
                .div_euclid(i128::from(origin.denominator))
    };
    let budget = i128::from(movie_ms).clamp(1_000, 2_000_000);
    let mut total_us = 0_i128;
    let mut phase = 0_i128;
    let hz = i128::from(rate);
    let nominal_ms = 1_024_000 / hz;
    let mut previous_end = None;
    let mut holes = Vec::new();
    let mut packets = std::str::from_utf8(report)
        .map_err(|_| unproven())?
        .lines()
        .filter(|l| !l.is_empty())
        .peekable();
    while let Some(line) = packets.next() {
        let mut pts = None;
        let mut length = None;
        for (key, value) in line.split('|').filter_map(|f| f.split_once('=')) {
            match key {
                "pts" => pts = value.parse::<i64>().ok(),
                "duration" => length = value.parse::<i64>().ok().filter(|&d| d > 0),
                _ => {}
            }
        }
        let (pts, length) = pts.zip(length).ok_or_else(unproven)?;
        // Credits for clock rounding require actual adjoining packet ranges.
        // Repeated or overlapping timestamps must never earn these credits.
        if previous_end.is_some_and(|end| end != pts) {
            return Err(unproven());
        }
        previous_end = Some(pts.checked_add(length).ok_or_else(unproven)?);
        if length == 1024 || (length < 1024 && packets.peek().is_none()) {
            continue;
        }
        let from = time(i128::from(pts) + 1024);
        let until = time(i128::from(pts) + i128::from(length));
        let deviation = until - from;
        // Some live muxers put AAC on a millisecond clock. At 48 kHz the
        // pattern 1008, 1008, 1056 covers exactly 3072 samples. Adding each
        // absolute rounding error would invent 75 s of gaps per hour. Allow
        // only adjacent millisecond buckets, with less than 1 ms of phase
        // error. Charge any remaining drift before handling a real gap.
        let ticks = i128::from(length) * 1_000;
        let rounded = (ticks - nominal_ms * hz).abs() < 1_000
            || (ticks - (nominal_ms + 1) * hz).abs() < 1_000;
        if rounded && deviation.abs() < 1_000 {
            phase += i128::from(length) - 1_024;
            if phase.abs() * 1_000 < hz {
                continue;
            }
        } else {
            total_us += deviation.abs();
        }
        total_us += phase.abs() * 1_000_000 / hz;
        phase = 0;
        if total_us > budget {
            return Err(unproven());
        }
        if deviation > 1_000 {
            if movie_ms < 60_000
                || deviation > 1_000_000
                || from < 0
                || until > i128::from(movie_ms) * 1000
                || holes.len() >= 64
            {
                return Err(unproven());
            }
            holes.push(TimeSpan {
                start_ms: (from / 1000) as u64,
                end_ms: ((until + 999) / 1000) as u64,
            });
        }
    }
    if total_us + phase.abs() * 1_000_000 / hz > budget {
        return Err(unproven());
    }
    Ok(holes)
}

/// MP4 only, on top of packet coverage. The mov muxer folds a mid-stream audio gap into the previous
/// sample's duration instead of a pts jump (bundled ffprobe 9.0.2, plain and fragmented MP4),
/// so contiguous pts alone prove nothing there. Every packet but the last must have the first
/// packet's duration, and the last may only be shorter.
pub(super) fn uniform(report: &[u8]) -> TaskResult<()> {
    let mut frame = None;
    let mut previous: Option<i64> = None;
    for line in std::str::from_utf8(report)
        .map_err(|_| unproven())?
        .lines()
        .filter(|line| !line.is_empty())
    {
        let duration = line
            .split('|')
            .filter_map(|field| field.split_once('='))
            .find(|(key, _)| *key == "duration")
            .and_then(|(_, value)| value.parse::<i64>().ok())
            .filter(|&length| length > 0)
            .ok_or_else(unproven)?;
        if previous.is_some_and(|previous| Some(previous) != frame) {
            return Err(unproven());
        }
        frame.get_or_insert(duration);
        previous = Some(duration);
    }
    match frame.zip(previous) {
        Some((frame, last)) if last <= frame => Ok(()),
        _ => Err(unproven()),
    }
}
