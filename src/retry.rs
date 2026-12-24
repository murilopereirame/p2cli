//! Counts failed tries that expire, as P2PS does: a long download that fails
//! now and then keeps going, one that fails over and over gives up.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

pub struct RetryLog {
    failures: VecDeque<Instant>,
    limit: u32,
    /// How long a failure counts. Zero: forever.
    window: Duration,
}

impl RetryLog {
    pub fn new(limit: u32, window: Duration) -> Self {
        RetryLog { failures: VecDeque::new(), limit, window }
    }

    /// Record a failure at `now`. Returns how long to wait before the next
    /// try, or None when it is time to give up.
    pub fn fail(&mut self, now: Instant) -> Option<Duration> {
        if !self.window.is_zero() {
            while self.failures.front().is_some_and(|&at| now.duration_since(at) >= self.window) {
                self.failures.pop_front();
            }
        }
        self.failures.push_back(now);
        let count = self.count();
        if count > self.limit {
            return None;
        }
        // 2, 4, 8, 16, 30, 30 ... seconds, as in p2f-lib's own policy.
        Some(Duration::from_secs((1u64 << count.min(5)).min(30)))
    }

    pub fn count(&self) -> u32 {
        self.failures.len() as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Duration = Duration::from_secs(1);

    #[test]
    fn backs_off_then_gives_up() {
        let t = Instant::now();
        let mut log = RetryLog::new(6, 600 * S);
        let waits: Vec<_> = (0..7).map(|i| log.fail(t + i * S)).collect();
        assert_eq!(
            waits,
            [Some(2 * S), Some(4 * S), Some(8 * S), Some(16 * S), Some(30 * S), Some(30 * S), None]
        );
    }

    #[test]
    fn old_failures_expire() {
        let t = Instant::now();
        let mut log = RetryLog::new(1, 600 * S);
        assert!(log.fail(t).is_some());
        assert!(log.fail(t + 600 * S).is_some());
        assert!(log.fail(t + 601 * S).is_none());
    }

    #[test]
    fn zero_window_never_expires() {
        let t = Instant::now();
        let mut log = RetryLog::new(1, Duration::ZERO);
        assert!(log.fail(t).is_some());
        assert!(log.fail(t + 100_000 * S).is_none());
    }

    #[test]
    fn zero_retries_fails_at_once() {
        assert!(RetryLog::new(0, 600 * S).fail(Instant::now()).is_none());
    }
}
