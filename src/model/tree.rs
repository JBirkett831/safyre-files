//! What is in a folder.

use std::{
    io,
    path::{Path, PathBuf},
    time::SystemTime,
};

/// Folders never looked inside for glow or Recent: build output, caches.
pub const SKIP_DIRS: &[&str] = &[
    "target",
    "node_modules",
    ".git",
    "__pycache__",
    "build",
    ".cache",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Folder,
    File,
}

#[derive(Debug, Clone)]
pub struct Entry {
    /// The name as shown (lossy if not UTF-8).
    pub name: String,
    pub path: PathBuf,
    pub kind: Kind,
    /// When it arrived: birth time, else ctime.
    pub born: SystemTime,
}

/// The folders, then the files, in `dir`, each sorted ignoring case.
/// Entries that can't be read are skipped; a broken link is a file.
pub fn list_dir(dir: &Path, show_hidden: bool) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for item in std::fs::read_dir(dir)? {
        let Ok(item) = item else { continue };
        let name = item.file_name().to_string_lossy().into_owned();
        if !show_hidden && name.starts_with('.') {
            continue;
        }
        let path = item.path();
        // Follow links for what it is; a broken link is shown as a file.
        let meta = match std::fs::metadata(&path) {
            Ok(m) => m,
            Err(_) => match std::fs::symlink_metadata(&path) {
                Ok(m) => m,
                Err(_) => continue,
            },
        };
        let kind = if meta.is_dir() {
            Kind::Folder
        } else {
            Kind::File
        };
        let born = born(&path, &meta);
        entries.push(Entry {
            name,
            path,
            kind,
            born,
        });
    }
    entries.sort_by(|a, b| {
        (a.kind == Kind::File)
            .cmp(&(b.kind == Kind::File))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(entries)
}

/// When a file arrived: its birth time, or its ctime where the filesystem
/// keeps no birth time.
pub fn born(path: &Path, meta: &std::fs::Metadata) -> SystemTime {
    use std::os::unix::fs::MetadataExt;
    let t = meta.created().unwrap_or_else(|_| {
        SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(meta.ctime().max(0) as u64)
    });
    match home_born() {
        Some((home, at)) if path.starts_with(home) => not_from_setup(t, Some(*at)),
        _ => t,
    }
}

/// Things in Home made this soon after Home itself came with the account
/// (Music, Desktop, … on the first login): they are not new.
const SETUP: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// `t`, or the epoch (old) if it falls within [`SETUP`] of Home's birth.
fn not_from_setup(t: SystemTime, home: Option<SystemTime>) -> SystemTime {
    match home {
        Some(h) if t <= h + SETUP => SystemTime::UNIX_EPOCH,
        _ => t,
    }
}

/// `$HOME` and when it was made, read once.
fn home_born() -> Option<&'static (PathBuf, SystemTime)> {
    static HOME: std::sync::OnceLock<Option<(PathBuf, SystemTime)>> = std::sync::OnceLock::new();
    HOME.get_or_init(|| {
        let home = PathBuf::from(std::env::var_os("HOME")?);
        let at = std::fs::metadata(&home).ok()?.created().ok()?;
        Some((home, at))
    })
    .as_ref()
}

/// The first `n` names in `dir` (folders first, then files, ignoring case),
/// without reading each entry's details: for a folder drop's peek.
/// One thing seen inside a folder drop, drawn small: a tiny drop for a
/// folder, a tiny bead for a file (an app's with its icon).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Inner {
    pub name: String,
    pub folder: bool,
    pub icon: Option<String>,
}

/// The first `n` things in `dir`, folders first, by name.
pub fn peek_inside(dir: &Path, show_hidden: bool, n: usize) -> Vec<Inner> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<(bool, String)> = read
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if !show_hidden && name.starts_with('.') {
                return None;
            }
            // The kind comes with the listing; only links need a look.
            let folder = match e.file_type() {
                Ok(t) if t.is_symlink() => e.path().is_dir(),
                Ok(t) => t.is_dir(),
                Err(_) => false,
            };
            Some((!folder, name))
        })
        .collect();
    names.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
    });
    names
        .into_iter()
        .take(n)
        .map(|(file, name)| Inner {
            name,
            folder: !file,
            icon: None,
        })
        .collect()
}

/// Just the names of [`peek_inside`].
pub fn peek_names(dir: &Path, show_hidden: bool, n: usize) -> Vec<String> {
    peek_inside(dir, show_hidden, n)
        .into_iter()
        .map(|i| i.name)
        .collect()
}

/// `name` cut to `max_chars` Latin-letter widths, ending in "…" when cut;
/// a CJK character or emoji counts as two. Newlines become spaces.
pub fn truncate_label(name: &str, max_chars: usize) -> String {
    let clean: String = name
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if clean.chars().map(width).sum::<usize>() <= max_chars {
        return clean;
    }
    let mut cut = String::new();
    let mut used = 1; // the "…"
    for c in clean.chars() {
        used += width(c);
        if used > max_chars {
            break;
        }
        cut.push(c);
    }
    cut.push('…');
    cut
}

/// How many Latin-letter widths `c` takes: 2 for East Asian wide
/// characters and emoji, else 1.
fn width(c: char) -> usize {
    let wide = matches!(c as u32,
        0x1100..=0x115F
        | 0x2E80..=0x303E
        | 0x3041..=0x33FF
        | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF
        | 0xA000..=0xA4CF
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x1F300..=0x1F64F
        | 0x1F900..=0x1F9FF
        | 0x20000..=0x3FFFD);
    if wide { 2 } else { 1 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn what_came_with_the_account_is_old() {
        let h = |n: u64| SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(n * 3600);
        let home = Some(h(100));
        // Music, made 12 s after Home on the first login: old.
        let music = h(100) + std::time::Duration::from_secs(12);
        assert_eq!(not_from_setup(music, home), SystemTime::UNIX_EPOCH);
        // A folder made an hour later is new as ever.
        assert_eq!(not_from_setup(h(101), home), h(101));
        // Home's own birth unknown: times are left alone.
        assert_eq!(not_from_setup(music, None), music);
    }

    fn names(dir: &Path, hidden: bool) -> Vec<String> {
        list_dir(dir, hidden)
            .unwrap()
            .into_iter()
            .map(|e| e.name)
            .collect()
    }

    #[test]
    fn lists_folders_first_sorted() {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir(d.path().join("b")).unwrap();
        fs::create_dir(d.path().join("A")).unwrap();
        fs::write(d.path().join("z.txt"), "").unwrap();
        fs::write(d.path().join("c.txt"), "").unwrap();
        assert_eq!(names(d.path(), false), ["A", "b", "c.txt", "z.txt"]);
        let kinds: Vec<Kind> = list_dir(d.path(), false)
            .unwrap()
            .iter()
            .map(|e| e.kind)
            .collect();
        assert_eq!(kinds, [Kind::Folder, Kind::Folder, Kind::File, Kind::File]);
    }

    #[test]
    fn hides_dot_entries_unless_asked() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join(".secret"), "").unwrap();
        fs::write(d.path().join("shown"), "").unwrap();
        assert_eq!(names(d.path(), false), ["shown"]);
        assert_eq!(names(d.path(), true), [".secret", "shown"]);
    }

    #[test]
    fn unreadable_dir_is_an_error_not_a_panic() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let locked = d.path().join("locked");
        fs::create_dir(&locked).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        // Root can read anything; nothing to check then.
        if fs::read_dir(&locked).is_ok() {
            return;
        }
        assert!(list_dir(&locked, false).is_err());
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn broken_symlink_listed_as_file() {
        let d = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(d.path().join("gone"), d.path().join("link")).unwrap();
        let list = list_dir(d.path(), false).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].kind, Kind::File);
    }

    #[test]
    fn link_to_folder_is_a_folder() {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir(d.path().join("real")).unwrap();
        std::os::unix::fs::symlink(d.path().join("real"), d.path().join("link")).unwrap();
        let list = list_dir(d.path(), false).unwrap();
        assert!(list.iter().all(|e| e.kind == Kind::Folder));
    }

    #[test]
    fn non_utf8_name_shown_lossily_path_kept() {
        use std::os::unix::ffi::OsStrExt;
        let d = tempfile::tempdir().unwrap();
        let raw = std::ffi::OsStr::from_bytes(b"bad\xffname");
        fs::write(d.path().join(raw), "").unwrap();
        let list = list_dir(d.path(), false).unwrap();
        assert_eq!(list[0].name, "bad\u{fffd}name");
        assert_eq!(list[0].path.file_name().unwrap(), raw);
    }

    #[test]
    fn peek_names_folders_first_capped() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("a.txt"), "").unwrap();
        fs::create_dir(d.path().join("Zed")).unwrap();
        fs::write(d.path().join(".h"), "").unwrap();
        fs::write(d.path().join("b.txt"), "").unwrap();
        assert_eq!(peek_names(d.path(), false, 2), ["Zed", "a.txt"]);
        assert!(peek_names(&d.path().join("missing"), false, 4).is_empty());
        let kinds: Vec<bool> = peek_inside(d.path(), false, 3)
            .iter()
            .map(|i| i.folder)
            .collect();
        assert_eq!(kinds, [true, false, false]);
    }

    #[test]
    fn truncate_label_cuts_with_ellipsis() {
        assert_eq!(truncate_label("abcdefghij", 5), "abcd…");
        assert_eq!(truncate_label("abc", 5), "abc");
        assert_eq!(truncate_label("a\nb", 9), "a b");
        assert_eq!(truncate_label("🌊🌊🌊🌊", 5), "🌊🌊…");
        assert_eq!(truncate_label("🌊🌊", 4), "🌊🌊");
        assert_eq!(truncate_label("日本語のファイル", 7), "日本語…");
        assert_eq!(truncate_label("日本語", 6), "日本語");
    }
}
