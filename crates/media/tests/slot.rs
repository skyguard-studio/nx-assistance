use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use nx_media::LatestSlot;

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

#[test]
fn slot_keeps_only_newest() {
    let s = LatestSlot::new();
    s.put(1);
    assert_eq!(s.put(2), Some(1));
    assert_eq!(s.take(ms(0)), Some(2));
    assert_eq!(s.take(ms(0)), None);
}

#[test]
fn take_waits_for_the_whole_timeout() {
    let s = LatestSlot::<u8>::new();
    let started = Instant::now();
    assert_eq!(s.take(ms(50)), None);
    assert!(started.elapsed() >= ms(50));
}

#[test]
fn put_wakes_a_waiting_take() {
    let s = Arc::new(LatestSlot::new());
    let consumer = thread::spawn({
        let s = Arc::clone(&s);
        move || {
            let started = Instant::now();
            (s.take(ms(10_000)), started.elapsed())
        }
    });
    thread::sleep(ms(50));
    s.put(7);
    let (value, waited) = consumer.join().unwrap();
    assert_eq!(value, Some(7));
    assert!(waited < ms(5_000), "took {waited:?}");
}
