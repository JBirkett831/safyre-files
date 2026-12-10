//! What was opened or moved through Safyre Files, and when: that ends its
//! glow. Kept in `~/.local/state/safyre-files/seen.tsv` as
//! `unix_seconds<TAB>path` lines.

use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

/// Entries older than this are dropped when saving: by then nothing they
/// could stop from glowing still glows.
const KEEP: Duration = Duration::from_secs(7 * 24 * 3600);

#[derive(Debug, Default)]
pub struct Seen {
    file: PathBuf,
    times: HashMap<PathBuf, SystemTime>,
}

impl Seen {
    /// The default place: `$XDG_STATE_HOME/safyre-files/seen.tsv`.
    pub fn default_path() -> PathBuf {
        let state = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| {
                PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state")
            });
        state.join("safyre-files/seen.tsv")
    }

    /// Read `file`; a missing or unreadable file is simply empty.
    pub fn load(file: &Path) -> Seen {
        let mut times = HashMap::new();
        if let Ok(text) = std::fs::read_to_string(file) {
            for line in text.lines() {
                let Some((secs, path)) = line.split_once('\t') else {
                    continue;
                };
                let Ok(secs) = secs.parse::<u64>() else {
                    continue;
                };
                times.insert(
                    PathBuf::from(path),
                    SystemTime::UNIX_EPOCH + Duration::from_secs(secs),
                );
            }
        }
        Seen {
            file: file.to_path_buf(),
            times,
        }
    }

    pub fn mark(&mut self, p: &Path, when: SystemTime) {
        self.times.insert(p.to_path_buf(), when);
    }

    pub fn forget(&mut self, p: &Path) {
        self.times.remove(p);
    }

    pub fn get(&self, p: &Path) -> Option<SystemTime> {
        self.times.get(p).copied()
    }

    /// Write it back (to a temporary file, then renamed over the old one).
    pub fn save(&self) -> io::Result<()> {
        let cutoff = SystemTime::now() - KEEP;
        let mut text = String::new();
        for (path, when) in &self.times {
            // Paths with a newline or that aren't UTF-8 can't be written as
            // a line; they only lose their "seen" mark.
            let Some(p) = path.to_str().filter(|p| !p.contains('\n')) else {
                continue;
            };
            if *when < cutoff {
                continue;
            }
            let secs = when
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            text.push_str(&format!("{secs}\t{p}\n"));
        }
        if let Some(dir) = self.file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = self.file.with_extension("tsv.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, &self.file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seen_roundtrip() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("state/seen.tsv");
        let now = SystemTime::now();
        let mut s = Seen::load(&file);
        s.mark(Path::new("/home/x/a b.pdf"), now);
        s.save().unwrap();
        let back = Seen::load(&file);
        let got = back.get(Path::new("/home/x/a b.pdf")).unwrap();
        let diff = now.duration_since(got).unwrap_or_default();
        assert!(diff < Duration::from_secs(1));
        assert_eq!(back.get(Path::new("/home/x/other")), None);
    }

    #[test]
    fn corrupt_seen_file_is_empty() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("seen.tsv");
        std::fs::write(&file, "garbage\nnot\ta number\n\u{0}").unwrap();
        let s = Seen::load(&file);
        assert_eq!(s.get(Path::new("garbage")), None);
    }

    #[test]
    fn old_seen_entries_dropped_on_save() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("seen.tsv");
        let mut s = Seen::load(&file);
        s.mark(
            Path::new("/old"),
            SystemTime::now() - Duration::from_secs(8 * 24 * 3600),
        );
        s.mark(Path::new("/new"), SystemTime::now());
        s.save().unwrap();
        let back = Seen::load(&file);
        assert_eq!(back.get(Path::new("/old")), None);
        assert!(back.get(Path::new("/new")).is_some());
    }
}
