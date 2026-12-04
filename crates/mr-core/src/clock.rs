//! Deterministic time representation.
//!
//! State machines in this crate never read the wall clock. Callers pass in
//! monotonic timestamps as plain milliseconds, which keeps tests exact.

/// A monotonic timestamp or a duration, in milliseconds.
pub type Millis = u64;

/// Milliseconds elapsed from `since` to `now`; `0` if `now` is earlier
/// (clock went backwards or events arrived out of order).
pub fn elapsed(since: Millis, now: Millis) -> Millis {
    now.saturating_sub(since)
}

/// Formats milliseconds as `HH:MM:SS` (hours are not wrapped at 24).
pub fn format_hms(ms: Millis) -> String {
    let total_secs = ms / 1000;
    let (h, m, s) = (total_secs / 3600, (total_secs / 60) % 60, total_secs % 60);
    format!("{h:02}:{m:02}:{s:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elapsed_is_difference() {
        assert_eq!(elapsed(1_000, 6_000), 5_000);
    }

    #[test]
    fn elapsed_saturates_when_clock_goes_backwards() {
        assert_eq!(elapsed(6_000, 1_000), 0);
    }

    #[test]
    fn format_hms_pads_and_does_not_wrap() {
        assert_eq!(format_hms(0), "00:00:00");
        assert_eq!(format_hms(62_999), "00:01:02");
        assert_eq!(format_hms(3_723_000), "01:02:03");
        assert_eq!(format_hms(100 * 3_600_000), "100:00:00");
    }
}
