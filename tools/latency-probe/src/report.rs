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
    /// Every image shown, in order.
    images: Vec<Image>,
    reads_ms: Vec<f64>,
    viewer_stats: Value,
    receiver: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Image {
    rtp_timestamp: u32,
    display_at: f64,
    skipped: u32,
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
    started_at: f64,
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
    let keyframes = host.frames.iter().filter(|f| f.keyframe);
    let mut result = json!({
        "profile": profile.name,
        "encoder": match host.encoder {
            EncoderKind::Hardware => "hardware",
            EncoderKind::Software => "software",
        },
        "receiver": page.receiver,
        "viewerStats": page.viewer_stats,
        "bandwidthLowestHighestAndLast": host.bandwidth,
        "framesEncoded": host.frames.len(),
        "keyframeBytes": keyframes.map(|f| f.bytes).collect::<Vec<_>>(),
        "medianFrameBytes": median_bytes(&host.frames),
        "largestFrameBytes": host.frames.iter().map(|f| f.bytes).max(),
    });
    if let Some(timing) = &page.timing {
        result["delay"] = delay(plan, timing);
        result["fps"] = round(timing.fps).into();
        result["tookMs"] = round(timing.took_ms).into();
        result["colourReadMs"] = summary(&page.reads_ms);
        // Images that the browser presented without the page knowing.
        let measured = page
            .images
            .iter()
            .filter(|i| i.display_at >= timing.started_at);
        result["mostSkipped"] = measured.map(|i| i.skipped).max().into();
        if profile.moving {
            result["longestStopMs"] = longest_stop(&host.frames).map(round).into();
        }
        let shown = matched(epoch, page, host);
        result["delayOverTime"] = delay_over_time(page, timing, shown.as_ref());
        result["stages"] = stages(epoch, page, timing, host, shown.as_ref());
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
    let until = |end: fn(&Shown) -> f64| -> Vec<f64> {
        let lost = f64::from(plan.timeout_ms);
        let delay = |s: &Sample| {
            s.shown
                .as_ref()
                .map_or(lost, |shown| end(shown) - s.sent_at)
        };
        timing.samples.iter().map(delay).collect()
    };
    let delays = until(|shown| shown.display_at);
    let quarter = delays.len() / 4;
    let seen = || timing.samples.iter().filter_map(|s| s.shown.as_ref());
    json!({
        "samples": delays.len(),
        "lost": delays.len() - seen().count(),
        "notTaken": plan.samples - delays.len(),
        "all": summary(&delays),
        // When the browser handed the image over to be composed.
        "allUntilPresented": summary(&until(|shown| shown.presented_at)),
        "firstQuarter": summary(&delays[..quarter]),
        "lastQuarter": summary(&delays[delays.len() - quarter..]),
        // The image before was not looked at, so the colour may have come in it.
        "maybeOneImageLess": seen().filter(|s| s.skipped > 0).count(),
    })
}

/// Which image of the host each timestamp of the video belongs to.
struct Matched {
    /// Capture time of every image of the host, in ticks of 90 kHz.
    ticks: Vec<i64>,
    shift: i64,
}

impl Matched {
    fn frame(&self, rtp_timestamp: u32) -> Option<usize> {
        nearest(&self.ticks, i64::from(rtp_timestamp) - self.shift)
    }
}

fn host_ms(epoch: Instant, at: Instant) -> f64 {
    at.saturating_duration_since(epoch).as_secs_f64() * 1000.0
}

fn matched(epoch: Instant, page: &PageReport, host: &Record) -> Option<Matched> {
    let captured = host.frames.iter().map(|f| host_ms(epoch, f.captured_at));
    let ticks: Vec<_> = captured.map(|ms| (ms * 90.0) as i64).collect();
    let timestamps: Vec<_> = page.images.iter().map(|i| i.rtp_timestamp).collect();
    let shift = timestamp_shift(&ticks, &timestamps)?;
    Some(Matched { ticks, shift })
}

/// Time between the instants at which `delay_at_any_time` looks, in ms.
const STEP_MS: f64 = 5.0;
/// A person notices a delay longer than this, in ms.
const NOTICEABLE_MS: f64 = 250.0;

/// The delay that somebody would have found at any moment, whether or not there
/// was a click then. Clicks wait for the one before, so a stop of a second
/// delays only one or two of them, and their percentiles barely show it.
///
/// It leaves out the way of the click and painting its effect.
fn delay_over_time(page: &PageReport, timing: &Timing, shown: Option<&Matched>) -> Value {
    let Some(shown) = shown else {
        return Value::Null;
    };
    let host_time = |at: f64| at + page.clocks.offset_ms;
    let images: Vec<_> = page
        .images
        .iter()
        .filter_map(|image| {
            let captured_at = shown.ticks[shown.frame(image.rtp_timestamp)?] as f64 / 90.0;
            Some((captured_at, host_time(image.display_at)))
        })
        .collect();
    let start = host_time(timing.started_at);
    let delays = delay_at_any_time(&images, start, start + timing.took_ms);
    let noticeable = delays.iter().filter(|d| **d > NOTICEABLE_MS).count();
    let mut result = summary(&delays);
    let share = noticeable as f64 / delays.len().max(1) as f64;
    result["percentOver250Ms"] = ((share * 10_000.0).round() / 100.0).into();
    result["imagesNotMatched"] = (page.images.len() - images.len()).into();
    result
}

/// For instants spread evenly from `start` to `end`, how long it took to show
/// an image captured then or later. `images` has when each was captured and
/// displayed. An instant with no later image counts as if one had been shown at
/// the end, since it took at least that long.
fn delay_at_any_time(images: &[(f64, f64)], start: f64, end: f64) -> Vec<f64> {
    let mut images = images.to_vec();
    images.sort_by(|a, b| a.0.total_cmp(&b.0));
    // From here on, when the first of this image and the later ones was shown.
    let mut earliest = f64::INFINITY;
    for (_, displayed_at) in images.iter_mut().rev() {
        earliest = earliest.min(*displayed_at);
        *displayed_at = earliest;
    }
    let steps = ((end - start) / STEP_MS).ceil() as u32;
    (0..steps)
        .map(|n| {
            let at = start + f64::from(n) * STEP_MS;
            let next = images.partition_point(|(captured_at, _)| *captured_at < at);
            images.get(next).map_or(end, |(_, shown_at)| *shown_at) - at
        })
        .collect()
}

/// How long each stage took, for the images that first showed each click.
fn stages(
    epoch: Instant,
    page: &PageReport,
    timing: &Timing,
    host: &Record,
    matched: Option<&Matched>,
) -> Value {
    let Some(matched) = matched else {
        return Value::Null;
    };
    let host_ms = |at: Instant| host_ms(epoch, at);
    let page_ms = |at: f64| at + page.clocks.offset_ms;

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
        let Some(i) = matched.frame(shown.rtp_timestamp) else {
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
            started_at: 0.0,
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

    /// 60 images per second for a minute, each shown 40 ms after its capture.
    /// Every 10 s there is one that takes 1 s, with none after it meanwhile.
    fn with_stops() -> Vec<(f64, f64)> {
        let mut images = Vec::new();
        let mut at = 0.0;
        while at < 60_000.0 {
            let stopped = (at + 16.0) % 10_000.0 < 16.0;
            let took = if stopped { 1000.0 } else { 40.0 };
            images.push((at, at + took));
            at += if stopped { 976.0 } else { 16.0 };
        }
        images
    }

    #[test]
    fn stops_show_in_the_delay_over_time() {
        let images = with_stops();
        let any_time = summary(&delay_at_any_time(&images, 0.0, 60_000.0));
        // One click after another, each once the one before was seen.
        let mut clicks = Vec::new();
        let mut now = 0.0;
        while let Some((_, shown_at)) = images.iter().find(|(captured_at, _)| *captured_at >= now) {
            clicks.push(shown_at - now);
            now = shown_at + 100.0;
        }
        let clicks = summary(&clicks);
        assert!(clicks["p95"].as_f64() < Some(100.0), "{clicks}");
        assert!(any_time["p95"].as_f64() > Some(400.0), "{any_time}");
        assert!(any_time["p50"].as_f64() < Some(60.0), "{any_time}");
    }

    #[test]
    fn every_instant_counts() {
        // Captured, and displayed.
        let images = [(0.0, 30.0), (10.0, 45.0)];
        let delays = delay_at_any_time(&images, 0.0, 30.0);
        // At 0, 5 and 10; and at 15, 20 and 25 there was nothing new.
        assert_eq!(delays, [30.0, 40.0, 35.0, 15.0, 10.0, 5.0]);
        assert_eq!(delay_at_any_time(&[], 0.0, 10.0), [10.0, 5.0]);
        // One that is shown after the end is not cut short.
        assert_eq!(delay_at_any_time(&[(0.0, 900.0)], 0.0, 5.0), [900.0]);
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
