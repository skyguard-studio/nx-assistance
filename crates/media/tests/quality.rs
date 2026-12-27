use std::time::{Duration, Instant};

use nx_media::QualityController;

const MBPS: u32 = 1_000_000;
const MS: Duration = Duration::from_millis(1);

/// The bitrate after an estimate.
fn bitrate(quality: &mut QualityController, estimate: u32, now: Instant) -> u32 {
    quality.on_bandwidth(estimate, now);
    quality.params().bitrate_bps
}

/// One that was at the top, and when.
fn at_the_top() -> (QualityController, Instant) {
    let mut quality = QualityController::new();
    let start = Instant::now();
    quality.on_bandwidth(100 * MBPS, start);
    (quality, start)
}

#[test]
fn bitrate_follows_the_estimate_from_below() {
    let mut quality = QualityController::new();
    let now = Instant::now();
    for estimate in [10 * MBPS, 2 * MBPS, 6 * MBPS] {
        // The transport lets 85 % through. It has to be less, but not much.
        let share = f64::from(bitrate(&mut quality, estimate, now)) / f64::from(estimate);
        assert!((0.75..0.83).contains(&share), "{share}");
    }
}

#[test]
fn bitrate_has_limits() {
    let mut quality = QualityController::new();
    let now = Instant::now();
    for (estimate, expected) in [
        (100_000, 300_000),
        (0, 300_000),
        (100 * MBPS, 20 * MBPS),
        (u32::MAX, 20 * MBPS),
    ] {
        assert_eq!(bitrate(&mut quality, estimate, now), expected, "{estimate}");
    }
}

#[test]
fn small_changes_do_not_reach_the_encoder() {
    let (mut quality, now) = at_the_top();
    for (estimate, expected) in [
        (10 * MBPS, 8 * MBPS),
        (10_500_000, 8 * MBPS),
        (9_600_000, 8 * MBPS),
        (11 * MBPS, 8 * MBPS),
        (9_800_000, 8 * MBPS),
        // What was ignored does not add up to nothing.
        (12 * MBPS, 9_600_000),
        (11 * MBPS, 8_800_000),
    ] {
        assert_eq!(bitrate(&mut quality, estimate, now), expected, "{estimate}");
    }
}

#[test]
fn a_slow_climb_ends_at_the_top() {
    let (mut quality, now) = at_the_top();
    quality.on_bandwidth(4 * MBPS, now);
    let mut bitrates: Vec<_> = (4..=30)
        .map(|n| bitrate(&mut quality, n * MBPS, now))
        .collect();
    bitrates.dedup();
    assert!(bitrates.len() <= 14, "{bitrates:?}");
    assert_eq!(bitrates.last(), Some(&(20 * MBPS)));
}

#[test]
fn a_slower_network_takes_smaller_images_at_once() {
    for (estimate, expected) in [
        (100 * MBPS, 1.0),
        (3 * MBPS, 1.0),
        (3 * MBPS - 1, 0.75),
        (1_500_000, 0.75),
        (1_499_999, 0.5),
        (0, 0.5),
    ] {
        let (mut quality, now) = at_the_top();
        quality.on_bandwidth(estimate, now);
        assert_eq!(quality.params().scale, expected, "{estimate}");
    }
}

#[test]
fn nothing_is_saved_until_something_is_measured() {
    let mut quality = QualityController::new();
    assert_eq!(quality.params().scale, 1.0);
    quality.on_bandwidth(8 * MBPS, Instant::now());
    assert_eq!(quality.params().scale, 1.0);
    quality.on_bandwidth(2 * MBPS, Instant::now());
    assert_eq!(quality.params().scale, 0.75);
}

#[test]
fn going_up_needs_five_steady_seconds() {
    let (mut quality, start) = at_the_top();
    quality.on_bandwidth(MBPS, start);
    let mut after = |ms: u32, bps| {
        quality.on_bandwidth(bps, start + ms * MS);
        quality.params().scale
    };
    assert_eq!(after(1_000, 2 * MBPS), 0.5);
    // Each level counts its own time.
    assert_eq!(after(3_000, 8 * MBPS), 0.5);
    assert_eq!(after(5_900, 8 * MBPS), 0.5);
    assert_eq!(after(6_000, 8 * MBPS), 0.75);
    assert_eq!(after(7_900, 8 * MBPS), 0.75);
    assert_eq!(after(8_000, 8 * MBPS), 1.0);
    // Down at once, and then it starts again.
    assert_eq!(after(8_100, 2 * MBPS), 0.75);
    assert_eq!(after(8_200, 8 * MBPS), 0.75);
    assert_eq!(after(13_100, 8 * MBPS), 0.75);
    assert_eq!(after(13_200, 8 * MBPS), 1.0);
}

#[test]
fn an_estimate_that_oscillates_does_not_raise_anything() {
    for (low, high, expected) in [(1_400_000, 1_600_000, 0.5), (2_900_000, 3_100_000, 0.75)] {
        let (mut quality, start) = at_the_top();
        quality.on_bandwidth(low, start);
        for i in 0..40 {
            let estimate = if i % 2 == 0 { high } else { low };
            quality.on_bandwidth(estimate, start + 100 * MS * i);
            assert_eq!(quality.params().scale, expected, "{estimate} after {i}");
        }
    }
}
