//! Puts together what the page and the host noted down.

use std::time::Instant;

use nx_media::EncoderKind;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::host::{FrameTimes, Record};
use crate::profile::{Plan, Profile, Rgb};

/// What the page sends when it finishes. `probe.ts` explains the fields.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageReport {
    colours: Vec<SeenColour>,
    timing: Option<Timing>,
    clocks: Clocks,
    timestamps: Vec<u32>,
    slowest_read_ms: f64,
    viewer_stats: Value,
    receiver: Value,
}

#[derive(Deserialize)]
struct SeenColour {
    painted: Rgb,
    page: Rgb,
    monitor: Rgb,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Timing {
    samples: Vec<Sample>,
    took_ms: f64,
    fps: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Clocks {
    offset_ms: f64,
    error_ms: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Sample {
    sent_at: f64,
    shown: Option<Shown>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Shown {
    rtp_timestamp: u32,
    received_at: f64,
    decode_ms: f64,
    presented_at: f64,
    display_at: f64,
    skipped: u32,
}

/// The whole result. `epoch` is the zero of the clock that the page asked for.
pub fn build(
    profile: &Profile,
    plan: &Plan,
    epoch: Instant,
    page: &PageReport,
    host: &Record,
) -> Value {
    let mut result = json!({
        "profile": profile.name,
        "encoder": match host.encoder {
            EncoderKind::Hardware => "hardware",
            EncoderKind::Software => "software",
        },
        "receiver": page.receiver,
        "viewerStats": page.viewer_stats,
        "bandwidthLowestAndLast": host.bandwidth,
        "framesEncoded": host.frames.len(),
        "keyframes": host.frames.iter().filter(|f| f.keyframe).count(),
        "medianFrameBytes": median_bytes(&host.frames),
        "largestFrameBytes": host.frames.iter().map(|f| f.bytes).max(),
    });
    if let Some(timing) = &page.timing {
        result["delay"] = delay(plan, timing);
        result["fps"] = round(timing.fps).into();
        result["tookMs"] = round(timing.took_ms).into();
        result["slowestReadMs"] = round(page.slowest_read_ms).into();
        if profile.moving {
            result["longestStopMs"] = longest_stop(&host.frames).map(round).into();
        }
        result["stages"] = stages(epoch, page, timing, host);
    }
    if !page.colours.is_empty() {
        result["colours"] = colours(&page.colours);
    }
    result
}

fn median_bytes(frames: &[FrameTimes]) -> Value {
    let mut sizes: Vec<_> = frames.iter().map(|f| f.bytes).collect();
    sizes.sort_unstable();
    json!(sizes.get(sizes.len() / 2))
}

/// Longest time without capturing, in ms. While something moves, it means that
/// the transport had no room for more.
fn longest_stop(frames: &[FrameTimes]) -> Option<f64> {
    let gaps = frames
        .windows(2)
        .map(|pair| pair[1].captured_at - pair[0].captured_at);
    gaps.max().map(|gap| gap.as_secs_f64() * 1000.0)
}

/// From sending the click to the time when the browser expects the image to be
/// on the monitor. Lost samples count as if they had taken all the time given.
fn delay(plan: &Plan, timing: &Timing) -> Value {
    let delay = |s: &Sample| {
        s.shown
            .as_ref()
            .map_or(f64::from(plan.timeout_ms), |shown| {
                shown.display_at - s.sent_at
            })
    };
    let delays: Vec<_> = timing.samples.iter().map(delay).collect();
    let quarter = delays.len() / 4;
    let seen = || timing.samples.iter().filter_map(|s| s.shown.as_ref());
    json!({
        "samples": delays.len(),
        "lost": delays.len() - seen().count(),
        "notTaken": plan.samples - delays.len(),
        "all": summary(&delays),
        "firstQuarter": summary(&delays[..quarter]),
        "lastQuarter": summary(&delays[delays.len() - quarter..]),
        // The image before was not looked at, so the colour may have come in it.
        "maybeOneImageLess": seen().filter(|s| s.skipped > 0).count(),
    })
}

/// How long each stage took, for the images that first showed each click.
fn stages(epoch: Instant, page: &PageReport, timing: &Timing, host: &Record) -> Value {
    let host_ms = |at: Instant| at.saturating_duration_since(epoch).as_secs_f64() * 1000.0;
    let page_ms = |at: f64| at + page.clocks.offset_ms;
    let ticks: Vec<_> = host
        .frames
        .iter()
        .map(|f| (host_ms(f.captured_at) * 90.0) as i64)
        .collect();
    let Some(shift) = timestamp_shift(&ticks, &page.timestamps) else {
        return Value::Null;
    };

    const NAMES: [&str; 9] = [
        "clickOnItsWay",
        "painting",
        "untilCaptured",
        "conversion",
        "encoding",
        "imageOnItsWay",
        "waitingAndDecoding",
        "ofWhichDecoding",
        "untilDisplayed",
    ];
    let mut columns = [const { Vec::new() }; NAMES.len()];
    for (sample, (arrived, painted)) in timing.samples.iter().zip(&host.clicks) {
        let Some(shown) = &sample.shown else { continue };
        let Some(i) = nearest(&ticks, i64::from(shown.rtp_timestamp) - shift) else {
            continue;
        };
        let frame = &host.frames[i];
        let times = [
            page_ms(sample.sent_at),
            host_ms(*arrived),
            host_ms(*painted),
            host_ms(frame.captured_at),
            host_ms(frame.converted_at),
            host_ms(frame.encoded_at),
            page_ms(shown.received_at),
            page_ms(shown.presented_at),
            page_ms(shown.display_at),
        ];
        let mut took: Vec<_> = times.windows(2).map(|pair| pair[1] - pair[0]).collect();
        took.insert(7, shown.decode_ms);
        for (column, value) in columns.iter_mut().zip(took) {
            column.push(value);
        }
    }
    let mut result = json!({
        "samples": columns[0].len(),
        "clockErrorMs": round(page.clocks.error_ms),
    });
    for (name, column) in NAMES.iter().zip(&columns) {
        result[name] = summary(column);
    }
    result
}

/// Largest difference between two times, in ticks of 90 kHz, of one image.
const SAME_IMAGE: i64 = 2;

fn nearest(ticks: &[i64], wanted: i64) -> Option<usize> {
    let after = ticks.partition_point(|t| *t < wanted);
    [after.checked_sub(1), Some(after)]
        .into_iter()
        .flatten()
        .filter(|i| *i < ticks.len())
        .min_by_key(|i| ticks[*i].abs_diff(wanted))
        .filter(|i| ticks[*i].abs_diff(wanted) <= SAME_IMAGE as u64)
}

/// What to take from the timestamps of the video to get the time of capture.
///
/// The transport starts its clock at a time of its own. As images are not
/// evenly spaced, only one shift makes both lists agree.
fn timestamp_shift(ticks: &[i64], timestamps: &[u32]) -> Option<i64> {
    let middle = i64::from(*timestamps.get(timestamps.len() / 2)?);
    let some: Vec<_> = timestamps
        .iter()
        .step_by(timestamps.len().div_ceil(100))
        .map(|t| i64::from(*t))
        .collect();
    let agreeing = |shift: i64| {
        some.iter()
            .filter(|t| nearest(ticks, **t - shift).is_some())
            .count()
    };
    let best = ticks
        .iter()
        .map(|t| middle - t)
        .max_by_key(|shift| agreeing(*shift))?;
    (agreeing(best) * 10 >= some.len() * 9).then_some(best)
}

fn colours(seen: &[SeenColour]) -> Value {
    let off = |a: Rgb, b: Rgb| (0..3).map(|i| a[i].abs_diff(b[i])).max();
    seen.iter()
        .map(|c| {
            json!({
                "painted": c.painted,
                "page": c.page,
                "pageError": off(c.painted, c.page),
                "monitor": c.monitor,
                "monitorError": off(c.painted, c.monitor),
            })
        })
        .collect()
}

fn summary(values: &[f64]) -> Value {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    json!({
        "p50": percentile(&sorted, 50).map(round),
        "p95": percentile(&sorted, 95).map(round),
        "max": sorted.last().copied().map(round),
    })
}

/// The smallest value that at least `p` % of them do not exceed.
fn percentile(sorted: &[f64], p: usize) -> Option<f64> {
    let rank = (sorted.len() * p).div_ceil(100).max(1);
    sorted.get(rank - 1).copied()
}

pub fn round(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles_never_round_down() {
        let values: Vec<_> = (1..=200).map(f64::from).collect();
        assert_eq!(percentile(&values, 50), Some(100.0));
        assert_eq!(percentile(&values, 95), Some(190.0));
        assert_eq!(percentile(&values[..10], 95), Some(10.0));
        assert_eq!(percentile(&values[..1], 50), Some(1.0));
        assert_eq!(percentile(&[], 95), None);
    }

    #[test]
    fn lost_samples_make_the_result_worse() {
        let plan = crate::profile::PROFILES[0].plan([0, 0]);
        let sample = |i: u32| Sample {
            sent_at: 1000.0,
            shown: (!i.is_multiple_of(10)).then_some(Shown {
                rtp_timestamp: 0,
                received_at: 0.0,
                decode_ms: 0.0,
                presented_at: 0.0,
                display_at: 1040.0,
                skipped: 0,
            }),
        };
        let timing = Timing {
            samples: (0..100).map(sample).collect(),
            took_ms: 1.0,
            fps: 60.0,
        };
        let result = delay(&plan, &timing);
        assert_eq!(result["samples"], 100);
        assert_eq!(result["lost"], 10);
        assert_eq!(result["notTaken"], 100);
        assert_eq!(result["all"]["p50"], 40.0);
        assert_eq!(result["all"]["p95"], 2000.0);
    }

    #[test]
    fn finds_the_image_of_each_timestamp() {
        // About 60 per second, never evenly.
        let ticks: Vec<i64> = (0..600).map(|i| i * 1500 + i * i * 7 % 97).collect();
        let shown: Vec<u32> = ticks[40..]
            .iter()
            .enumerate()
            .filter(|(i, _)| !i.is_multiple_of(7))
            .map(|(i, t)| (t - 30_000 + i as i64 % 2) as u32)
            .collect();
        let shift = timestamp_shift(&ticks, &shown).unwrap();
        assert!((shift + 30_000).abs() <= 1, "{shift}");
        assert_eq!(nearest(&ticks, ticks[5] + SAME_IMAGE), Some(5));
        assert_eq!(nearest(&ticks, ticks[5] + 40), None);
        let unrelated: Vec<u32> = (0..500).map(|i| i * 1777).collect();
        assert_eq!(timestamp_shift(&ticks, &unrelated), None);
    }
}
