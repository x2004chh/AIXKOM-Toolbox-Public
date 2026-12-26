//! A recording can regain audio before video. Only retry a failed draft if
//! real picture timestamps bracket the missing start and a complete later
//! subtitle from the exact selected evidence can replace it. Never pad frames.
use super::{Job, LOCAL_INPUT, LiveclipInstance, TimeSpan, Value, seconds};
use crate::quick_cut::{Item, prepare::poll_existing};
use liveclip_service::LiveclipManagement;
use std::{process::Command, time::Duration};

fn first_picture(probe: &Value, start: u64) -> Option<u64> {
    fn ms(value: &Value) -> Option<u64> {
        let n = value.as_str()?.parse::<f64>().ok()?;
        (n.is_finite() && n >= 0. && n < 1e10).then_some((n * 1000.).round() as u64)
    }
    // Only use the unambiguous, zero-origin timeline. Probe a bounded
    // interval and compare PTS rather than decode order (B frames).
    if ms(&probe["format"]["start_time"])? != 0 {
        return None;
    }
    let mut pts = probe["packets"]
        .as_array()?
        .iter()
        .map(|p| ms(&p["pts_time"]))
        .collect::<Option<Vec<_>>>()?;
    pts.sort_unstable();
    let i = pts.partition_point(|&p| p < start);
    let before = pts[i.checked_sub(1)?];
    let after = *pts.get(i)?;
    let following = *pts.get(i + 1)?;
    (start - before > 100
        && after - start > 250
        && after - before <= 3000
        && following > after
        && following - after <= 100)
        .then_some(after)
}

impl Job<'_> {
    fn picture_after_gap(&self, span: &TimeSpan) -> Option<u64> {
        let mut cmd = Command::new(&self.tools.ffprobe);
        let range = format!(
            "{}%{}",
            seconds(span.start_ms.saturating_sub(5000)),
            seconds(span.start_ms.checked_add(5000)?)
        );
        cmd.args(["-v", "error"])
            .args(LOCAL_INPUT)
            .args([
                "-read_intervals",
                &range,
                "-select_streams",
                "V:0",
                "-show_entries",
                "format=start_time:packet=pts_time",
                "-of",
                "json",
            ])
            .arg(self.input);
        let bytes = self
            .run(&mut cmd, Duration::from_secs(30), "无法辨认画面起点")
            .ok()?;
        first_picture(&serde_json::from_slice(&bytes).ok()?, span.start_ms)
    }

    pub(super) fn next_complete_cue(
        &self,
        host: &LiveclipInstance,
        media_id: &str,
        item: &Item,
        span: &TimeSpan,
    ) -> Option<u64> {
        let after = self.picture_after_gap(span)?;
        let state = &item.prepared;
        let task = state.rules_id.as_deref()?;
        let report = poll_existing(|| host.rules_report(task)).ok()??;
        if report.media_id != media_id
            || state.transcript_id.as_ref() != Some(&report.transcript_revision_id)
        {
            return None;
        }
        let versions = poll_existing(|| host.service().rule_versions(None)).ok()?;
        let rule = versions.iter().find(|r| {
            r.rule_version_id == report.rule_version_id && r.sha256 == report.rule_sha256
        })?;
        let min = crate::quick_cut::bounds::limits(&rule.canonical_rules).0;
        let tracks = poll_existing(|| host.service().transcripts(media_id)).ok()?;
        let track = tracks
            .iter()
            .find(|t| t.transcript_id == report.transcript_revision_id && t.state == "complete")?;
        crate::quick_cut::bounds::recovered_start(track.segments.as_ref()?, span, after, min)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn only_confirmed_missing_picture_can_skip_a_partial_sentence() {
        let mut probe = json!({"format":{"start_time":"0.000000"},"packets":[
            {"pts_time":"274.921"},{"pts_time":"277.088"},{"pts_time":"277.054"}]});
        let span = TimeSpan {
            start_ms: 276660,
            end_ms: 305860,
        };
        let after = first_picture(&probe, span.start_ms).unwrap();
        assert_eq!(after, 277054);
        assert_eq!(first_picture(&probe, 277040), None);
        assert_eq!(first_picture(&probe, 270000), None);
        probe["format"]["start_time"] = json!("1.0");
        assert_eq!(first_picture(&probe, span.start_ms), None);
    }
}
