//! Time as an injectable dependency.
//!
//! Core code never calls `Instant::now()` or `SystemTime::now()` directly; it takes a [`Clock`].
//! Tests use `trapezium_testkit::FakeClock` so timeouts are deterministic (see dev docs →
//! Testing → Determinism rules).

use std::fmt::Debug;
use std::time::{Duration, Instant, SystemTime};

/// A source of monotonic and wall-clock time.
pub trait Clock: Debug + Send + Sync {
    /// Monotonic time since an arbitrary, fixed origin. Use for timeouts and durations.
    fn monotonic(&self) -> Duration;
    /// Wall-clock time. Use only for timestamps shown to people.
    fn wall(&self) -> SystemTime;
}

/// The real clock.
#[derive(Debug, Clone, Copy)]
pub struct SystemClock {
    origin: Instant,
}

impl SystemClock {
    #[must_use]
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn monotonic(&self) -> Duration {
        self.origin.elapsed()
    }

    fn wall(&self) -> SystemTime {
        SystemTime::now()
    }
}

/// A wall clock stopped at one instant (2000-01-01T00:00:00Z by default), for `deterministic`
/// sandboxes. Monotonic time still advances, so durations and timeouts work.
#[derive(Debug, Clone, Copy)]
pub struct FixedClock {
    origin: Instant,
    wall: SystemTime,
}

impl FixedClock {
    #[must_use]
    pub fn new(wall: SystemTime) -> Self {
        Self {
            origin: Instant::now(),
            wall,
        }
    }
}

impl Default for FixedClock {
    fn default() -> Self {
        Self::new(SystemTime::UNIX_EPOCH + Duration::from_millis(trapezium_vfs::DEFAULT_TIME_MS))
    }
}

impl Clock for FixedClock {
    fn monotonic(&self) -> Duration {
        self.origin.elapsed()
    }

    fn wall(&self) -> SystemTime {
        self.wall
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_clock_is_monotonic() {
        let clock = SystemClock::new();
        let a = clock.monotonic();
        let b = clock.monotonic();
        assert!(b >= a);
    }

    #[test]
    fn fixed_clock_stands_still() {
        let clock = FixedClock::default();
        assert_eq!(clock.wall(), clock.wall());
        assert_eq!(
            clock.wall().duration_since(SystemTime::UNIX_EPOCH).unwrap(),
            Duration::from_millis(trapezium_vfs::DEFAULT_TIME_MS)
        );
    }
}
