use nx_media::QualityController;

const MBPS: u32 = 1_000_000;

#[test]
fn bitrate_follows_the_estimate_from_below() {
    let mut quality = QualityController::new();
    for estimate in [10 * MBPS, 2 * MBPS, 6 * MBPS] {
        let bitrate = quality.on_bandwidth(estimate).unwrap();
        assert_eq!(bitrate, quality.bitrate_bps());
        // The transport lets 85 % through. It has to be less, but not much.
        let share = f64::from(bitrate) / f64::from(estimate);
        assert!((0.75..0.83).contains(&share), "{share}");
    }
}

#[test]
fn bitrate_has_limits() {
    let mut quality = QualityController::new();
    assert_eq!(quality.on_bandwidth(100_000), Some(300_000));
    assert_eq!(quality.on_bandwidth(0), None);
    assert_eq!(quality.on_bandwidth(100 * MBPS), Some(20 * MBPS));
    assert_eq!(quality.on_bandwidth(u32::MAX), None);
}

#[test]
fn small_changes_do_not_reach_the_encoder() {
    let mut quality = QualityController::new();
    quality.on_bandwidth(10 * MBPS).unwrap();
    for estimate in [10_500_000, 9_600_000, 11_000_000, 9_800_000] {
        assert_eq!(quality.on_bandwidth(estimate), None);
    }
    // What was ignored does not add up to nothing.
    assert_eq!(quality.on_bandwidth(12 * MBPS), Some(9_600_000));
    assert_eq!(quality.on_bandwidth(11 * MBPS), Some(8_800_000));
}

#[test]
fn a_slow_climb_ends_at_the_top() {
    let mut quality = QualityController::new();
    let changes = (4..=30).filter_map(|n| quality.on_bandwidth(n * MBPS));
    assert!(changes.count() <= 13);
    assert_eq!(quality.bitrate_bps(), 20 * MBPS);
}
