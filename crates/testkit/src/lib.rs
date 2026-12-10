//! Test helpers shared by every crate. Nothing here ships in a release build.
//!
//! Planned additions (dev docs → Testing): the hermetic fixture registry, the escape-suite
//! harness and the deterministic scheduler.

#![forbid(unsafe_code)]

use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use trapezium_core::clock::Clock;

/// A clock that only moves when told to. Use it to test timeouts without sleeping.
#[derive(Debug)]
pub struct FakeClock {
    state: Mutex<State>,
}

#[derive(Debug, Clone, Copy)]
struct State {
    monotonic: Duration,
    wall: SystemTime,
}

impl FakeClock {
    /// A clock starting at monotonic zero and wall time 2026-01-01T00:00:00Z.
    #[must_use]
    pub fn new() -> Self {
        Self::at(SystemTime::UNIX_EPOCH + Duration::from_secs(1_767_225_600))
    }

    /// A clock starting at monotonic zero and the given wall time.
    #[must_use]
    pub fn at(wall: SystemTime) -> Self {
        Self {
            state: Mutex::new(State {
                monotonic: Duration::ZERO,
                wall,
            }),
        }
    }

    /// Move both clocks forward.
    pub fn advance(&self, by: Duration) {
        let mut state = self.lock();
        state.monotonic += by;
        state.wall += by;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        // A poisoned lock only means another test thread panicked; the state is still valid.
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Default for FakeClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for FakeClock {
    fn monotonic(&self) -> Duration {
        self.lock().monotonic
    }

    fn wall(&self) -> SystemTime {
        self.lock().wall
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_moves_when_advanced() {
        let clock = FakeClock::new();
        assert_eq!(clock.monotonic(), Duration::ZERO);
        let wall = clock.wall();
        clock.advance(Duration::from_secs(5));
        assert_eq!(clock.monotonic(), Duration::from_secs(5));
        assert_eq!(clock.wall(), wall + Duration::from_secs(5));
    }

    #[test]
    fn usable_as_dyn_clock() {
        let clock: Box<dyn Clock> = Box::new(FakeClock::new());
        assert_eq!(clock.monotonic(), Duration::ZERO);
    }
}
