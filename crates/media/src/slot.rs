use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// Hands values to another thread, keeping only the newest one.
///
/// A slow consumer skips old values instead of falling behind.
#[derive(Debug)]
pub struct LatestSlot<T> {
    value: Mutex<Option<T>>,
    filled: Condvar,
}

impl<T> LatestSlot<T> {
    pub const fn new() -> Self {
        Self {
            value: Mutex::new(None),
            filled: Condvar::new(),
        }
    }

    /// Stores `v` and returns the value it replaced, if nobody had taken it.
    pub fn put(&self, v: T) -> Option<T> {
        let old = self.lock().replace(v);
        self.filled.notify_one();
        old
    }

    /// Takes the value, waiting up to `timeout` for one to arrive.
    pub fn take(&self, timeout: Duration) -> Option<T> {
        self.filled
            .wait_timeout_while(self.lock(), timeout, |v| v.is_none())
            .unwrap_or_else(PoisonError::into_inner)
            .0
            .take()
    }

    // The lock only guards moves of an `Option`, so a panic elsewhere cannot
    // leave it half written and poisoning can be ignored.
    fn lock(&self) -> MutexGuard<'_, Option<T>> {
        self.value.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl<T> Default for LatestSlot<T> {
    fn default() -> Self {
        Self::new()
    }
}
