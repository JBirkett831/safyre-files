//! New things glow: fully when they arrive, a step dimmer each day, gone
//! after three days, and at once when opened or moved here.

use std::{
    path::Path,
    time::{Duration, SystemTime},
};

use super::seen::Seen;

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

/// How far inside a folder to look for something glowing, and how many
/// entries at most: enough for "there's a new download in Documents".
const DEPTH: usize = 3;
const MAX_VISITED: usize = 2000;

/// A folder glows faintly (half) with the newest glowing thing inside it.
pub fn folder_glow(dir: &Path, seen: &Seen, now: SystemTime) -> f32 {
    let mut best: f32 = 0.0;
    let mut visited = 0;
    let mut todo = vec![(dir.to_path_buf(), 0)];
    while let Some((folder, depth)) = todo.pop() {
        let Ok(items) = std::fs::read_dir(&folder) else {
            continue;
        };
        for item in items.flatten() {
            visited += 1;
            if visited > MAX_VISITED {
                return best * 0.5;
            }
            let name = item.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') {
                continue;
            }
            let path = item.path();
            let Ok(meta) = item.metadata() else { continue };
            best = best.max(glow(super::tree::born(&path, &meta), seen.get(&path), now));
            if best >= 1.0 {
                return 0.5;
            }
            // Don't follow links (loops) or look into build output.
            if meta.is_dir() && depth + 1 < DEPTH && !super::tree::SKIP_DIRS.contains(&&*name) {
                todo.push((path, depth + 1));
            }
        }
    }
    best * 0.5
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

    fn old_tree() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn folder_glow_half_of_newest_inside() {
        let d = old_tree();
        std::fs::create_dir_all(d.path().join("a/b")).unwrap();
        std::fs::write(d.path().join("a/b/new.pdf"), "").unwrap();
        let seen = Seen::default();
        // Everything was just made, so it glows fully; the folder glows half.
        assert_eq!(folder_glow(d.path(), &seen, SystemTime::now()), 0.5);
        // Four days on, nothing glows.
        let later = SystemTime::now() + hours(96);
        assert_eq!(folder_glow(d.path(), &seen, later), 0.0);
    }

    #[test]
    fn folder_glow_zero_when_seen() {
        let d = old_tree();
        std::fs::create_dir(d.path().join("a")).unwrap();
        let file = d.path().join("a/new.pdf");
        std::fs::write(&file, "").unwrap();
        let mut seen = Seen::default();
        let now = SystemTime::now() + Duration::from_secs(1);
        seen.mark(&file, now);
        // The folder `a` itself is new too: mark it as well.
        seen.mark(&d.path().join("a"), now);
        assert_eq!(folder_glow(d.path(), &seen, now), 0.0);
    }

    #[test]
    fn folder_glow_skips_build_output() {
        let d = old_tree();
        std::fs::create_dir_all(d.path().join("target")).unwrap();
        std::fs::write(d.path().join("target/x.o"), "").unwrap();
        let mut seen = Seen::default();
        let now = SystemTime::now() + Duration::from_secs(1);
        seen.mark(&d.path().join("target"), now);
        assert_eq!(folder_glow(d.path(), &seen, now), 0.0);
    }
}
