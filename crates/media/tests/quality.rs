use std::time::{Duration, Instant};

use nx_media::QualityController;

const MBPS: u32 = 1_000_000;
const MS: Duration = Duration::from_millis(1);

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
        let params = quality.on_bandwidth(estimate, now).unwrap();
        assert_eq!(params, quality.params());
        // The transport lets 85 % through. It has to be less, but not much.
        let share = f64::from(params.bitrate_bps) / f64::from(estimate);
        assert!((0.75..0.83).contains(&share), "{share}");
    }
}

#[test]
fn bitrate_has_limits() {
    let mut quality = QualityController::new();
    let now = Instant::now();
    let mut bitrate = |estimate| {
        let params = quality.on_bandwidth(estimate, now);
        params.map(|params| params.bitrate_bps)
    };
    assert_eq!(bitrate(100_000), Some(300_000));
    assert_eq!(bitrate(0), None);
    assert_eq!(bitrate(100 * MBPS), Some(20 * MBPS));
    assert_eq!(bitrate(u32::MAX), None);
}

#[test]
fn small_changes_do_not_reach_the_encoder() {
    let (mut quality, now) = at_the_top();
    quality.on_bandwidth(10 * MBPS, now).unwrap();
    for estimate in [10_500_000, 9_600_000, 11_000_000, 9_800_000] {
        assert_eq!(quality.on_bandwidth(estimate, now), None);
    }
    // What was ignored does not add up to nothing.
    let mut bitrate = |estimate| quality.on_bandwidth(estimate, now).unwrap().bitrate_bps;
    assert_eq!(bitrate(12 * MBPS), 9_600_000);
    assert_eq!(bitrate(11 * MBPS), 8_800_000);
}

#[test]
fn a_slow_climb_ends_at_the_top() {
    let (mut quality, now) = at_the_top();
    quality.on_bandwidth(4 * MBPS, now);
    let changes = (4..=30).filter_map(|n| quality.on_bandwidth(n * MBPS, now));
    assert!(changes.count() <= 13);
    assert_eq!(quality.params().bitrate_bps, 20 * MBPS);
}

/// Images per second and scale.
fn level(quality: &QualityController) -> (u32, f64) {
    let params = quality.params();
    (params.fps, params.scale)
}

#[test]
fn a_slower_network_takes_fewer_and_smaller_images_at_once() {
    for (estimate, expected) in [
        (100 * MBPS, (60, 1.0)),
        (6 * MBPS, (60, 1.0)),
        (6 * MBPS - 1, (30, 1.0)),
        (3 * MBPS, (30, 1.0)),
        (3 * MBPS - 1, (30, 0.75)),
        (1_500_000, (30, 0.75)),
        (1_499_999, (15, 0.5)),
        (0, (15, 0.5)),
    ] {
        let (mut quality, now) = at_the_top();
        quality.on_bandwidth(estimate, now);
        assert_eq!(level(&quality), expected, "{estimate}");
    }
}

#[test]
fn nothing_is_saved_until_something_is_measured() {
    let mut quality = QualityController::new();
    assert_eq!(level(&quality), (60, 1.0));
    quality.on_bandwidth(8 * MBPS, Instant::now());
    assert_eq!(level(&quality), (60, 1.0));
    quality.on_bandwidth(5 * MBPS, Instant::now());
    assert_eq!(level(&quality), (30, 1.0));
}

#[test]
fn going_up_needs_five_steady_seconds() {
    let (mut quality, start) = at_the_top();
    quality.on_bandwidth(MBPS, start);
    let mut after = |ms: u32, bps| {
        quality.on_bandwidth(bps, start + ms * MS);
        level(&quality)
    };
    assert_eq!(after(1_000, 2 * MBPS), (15, 0.5));
    // Each level counts its own time.
    assert_eq!(after(3_000, 8 * MBPS), (15, 0.5));
    assert_eq!(after(5_900, 8 * MBPS), (15, 0.5));
    assert_eq!(after(6_000, 8 * MBPS), (30, 0.75));
    assert_eq!(after(7_900, 8 * MBPS), (30, 0.75));
    assert_eq!(after(8_000, 8 * MBPS), (60, 1.0));
    // Down at once, and then it starts again.
    assert_eq!(after(8_100, 5 * MBPS), (30, 1.0));
    assert_eq!(after(8_200, 8 * MBPS), (30, 1.0));
    assert_eq!(after(13_100, 8 * MBPS), (30, 1.0));
    assert_eq!(after(13_200, 8 * MBPS), (60, 1.0));
}

#[test]
fn an_estimate_that_oscillates_does_not_raise_anything() {
    for (low, high, expected) in [
        (1_400_000, 1_600_000, (15, 0.5)),
        (2_900_000, 3_100_000, (30, 0.75)),
        (5_900_000, 6_100_000, (30, 1.0)),
    ] {
        let (mut quality, start) = at_the_top();
        quality.on_bandwidth(low, start);
        for i in 0..40 {
            let estimate = if i % 2 == 0 { high } else { low };
            quality.on_bandwidth(estimate, start + 100 * MS * i);
            assert_eq!(level(&quality), expected, "{estimate} after {i}");
        }
    }
}
