//! When each group server last answered NIMBY Rails. Requests the app's own map
//! marks with [`super::PREVIEW_HEADER`] don't count, so a pan in the preview never
//! looks like the game loading tiles.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// When NIMBY Rails last read a group's `TileJSON` and last loaded one of its
/// tiles, `None` for not this run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NimbyActivity {
    pub tilejson: Option<SystemTime>,
    pub tile: Option<SystemTime>,
}

/// A wall-clock time set by [`mark`](Self::mark), readable without a lock.
#[derive(Default)]
pub(super) struct ServedClock {
    /// Milliseconds since the Unix epoch, 0 for never.
    millis: AtomicU64,
}

impl ServedClock {
    pub(super) fn mark(&self) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let millis = u64::try_from(now.as_millis()).unwrap_or(u64::MAX).max(1);
        self.millis.store(millis, Ordering::Relaxed);
    }

    pub(super) fn get(&self) -> Option<SystemTime> {
        match self.millis.load(Ordering::Relaxed) {
            0 => None,
            millis => Some(UNIX_EPOCH + Duration::from_millis(millis)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_served_clock_starts_unset_and_keeps_the_last_mark() {
        let clock = ServedClock::default();
        assert_eq!(clock.get(), None);
        clock.mark();
        let marked = clock.get().expect("marked");
        let apart = SystemTime::now()
            .duration_since(marked)
            .unwrap_or_else(|e| e.duration());
        assert!(apart < Duration::from_secs(60), "marked {marked:?}");
    }
}
