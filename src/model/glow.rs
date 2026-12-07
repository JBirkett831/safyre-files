//! New things glow: fully when they arrive, a step dimmer each day, gone
//! after three days, and at once when opened or moved here.

use std::time::{Duration, SystemTime};

const DAY: Duration = Duration::from_secs(24 * 3600);

/// How strongly something glows (0..=1).
pub fn glow(born: SystemTime, seen: Option<SystemTime>, now: SystemTime) -> f32 {
    if seen.is_some_and(|s| s >= born) {
        return 0.0;
    }
    let age = now.duration_since(born).unwrap_or(Duration::ZERO);
    match age.as_secs() / DAY.as_secs() {
        0 => 1.0,
        1 => 0.67,
        2 => 0.33,
        _ => 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hours(h: u64) -> Duration {
        Duration::from_secs(h * 3600)
    }

    #[test]
    fn full_then_steps_then_gone() {
        let now = SystemTime::now();
        assert_eq!(glow(now - hours(1), None, now), 1.0);
        assert_eq!(glow(now - hours(30), None, now), 0.67);
        assert_eq!(glow(now - hours(50), None, now), 0.33);
        assert_eq!(glow(now - hours(73), None, now), 0.0);
    }

    #[test]
    fn seen_after_birth_ends_glow() {
        let now = SystemTime::now();
        assert_eq!(glow(now - hours(2), Some(now - hours(1)), now), 0.0);
    }

    #[test]
    fn seen_before_birth_ignored() {
        // Opened, then replaced by a new download of the same name.
        let now = SystemTime::now();
        assert_eq!(glow(now - hours(1), Some(now - hours(5)), now), 1.0);
    }

    #[test]
    fn future_birth_counts_as_new() {
        let now = SystemTime::now();
        assert_eq!(glow(now + hours(1), None, now), 1.0);
    }
}
