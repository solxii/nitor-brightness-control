//! Touchpad two-finger scroll to wheel-delta conversion (spec §9). Pure logic, no Win32.

use std::time::Duration;

/// One wheel notch in raw wheel units (the same value the mouse wheel reports).
pub const NOTCH: i64 = 120;

/// Finger travel that equals one notch, in percent of the pad's logical Y range.
pub const NOTCH_PERCENT: i64 = 8;

/// A real wheel event from the mouse hook within this window suppresses touchpad deltas,
/// because some drivers report a gesture through both paths.
pub const HOOK_QUIET: Duration = Duration::from_millis(300);

/// Whether touchpad deltas must be dropped: the hook delivered a wheel event `since_hook` ago.
pub fn hook_recent(since_hook: Option<Duration>) -> bool {
    since_hook.is_some_and(|d| d < HOOK_QUIET)
}

/// Tracks the centroid of exactly two contacts and turns its vertical travel into wheel deltas.
#[derive(Default)]
pub struct Scroll {
    /// Contact ids and the sum of their Y values (twice the centroid) at the last frame.
    last: Option<([u32; 2], i64)>,
    /// Travel not yet worth a whole raw wheel unit, in `NOTCH * pad units`.
    acc: i64,
}

impl Scroll {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Feed one frame of contacts `(id, y)` that are touching, for a pad whose logical Y range
    /// spans `y_span` units. Returns the wheel delta (positive = away from the user).
    ///
    /// Pad Y grows downward, so fingers moving up (Y decreasing) give a positive delta: brightness
    /// up. This matches Windows' default "down motion scrolls down" touchpad setting; with
    /// "down motion scrolls up" the direction is the opposite of what the page scrolls.
    pub fn update(&mut self, contacts: &[(u32, i32)], y_span: i32) -> i32 {
        let &[(a, ya), (b, yb)] = contacts else {
            self.reset();
            return 0;
        };
        let mut ids = [a, b];
        ids.sort_unstable();
        let sum = i64::from(ya) + i64::from(yb);
        let prev = self.last.replace((ids, sum));
        let Some((prev_ids, prev_sum)) = prev else {
            return 0;
        };
        if prev_ids != ids {
            // Different fingers: the centroid jumped, do not turn that into a scroll.
            self.acc = 0;
            return 0;
        }
        // `sum` is twice the centroid, so the notch distance doubles as well.
        let notch_units = (i64::from(y_span.max(1)) * NOTCH_PERCENT * 2 / 100).max(1);
        self.acc += (prev_sum - sum) * NOTCH;
        let delta = self.acc / notch_units;
        self.acc -= delta * notch_units;
        delta as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPAN: i32 = 1000;

    fn two(y: i32) -> [(u32, i32); 2] {
        [(1, y), (2, y + 50)]
    }

    #[test]
    fn up_is_positive_down_is_negative() {
        let mut s = Scroll::default();
        assert_eq!(s.update(&two(500), SPAN), 0);
        // 8% of 1000 = 80 units of centroid travel = one notch.
        assert_eq!(s.update(&two(420), SPAN), 120);
        assert_eq!(s.update(&two(500), SPAN), -120);
    }

    #[test]
    fn small_moves_accumulate() {
        let mut s = Scroll::default();
        s.update(&two(500), SPAN);
        let total: i32 = (1..=80).map(|i| s.update(&two(500 - i), SPAN)).sum();
        assert_eq!(total, 120);
    }

    #[test]
    fn other_contact_counts_reset() {
        let mut s = Scroll::default();
        s.update(&two(500), SPAN);
        assert_eq!(s.update(&[(1, 400)], SPAN), 0);
        assert_eq!(s.update(&two(300), SPAN), 0);
        assert_eq!(s.update(&[(1, 1), (2, 2), (3, 3)], SPAN), 0);
        assert_eq!(s.update(&two(200), SPAN), 0);
    }

    #[test]
    fn changed_fingers_do_not_jump() {
        let mut s = Scroll::default();
        s.update(&[(1, 500), (2, 550)], SPAN);
        assert_eq!(s.update(&[(1, 100), (3, 150)], SPAN), 0);
        assert_eq!(s.update(&[(1, 20), (3, 70)], SPAN), 120);
    }

    #[test]
    fn tiny_span_does_not_divide_by_zero() {
        let mut s = Scroll::default();
        s.update(&two(0), 0);
        assert_ne!(s.update(&two(-1), 0), 0);
    }

    #[test]
    fn hook_dedup_window() {
        assert!(!hook_recent(None));
        assert!(hook_recent(Some(Duration::from_millis(100))));
        assert!(!hook_recent(Some(Duration::from_millis(300))));
    }
}
