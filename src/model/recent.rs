//! Recent: what was made or changed in the last three days anywhere in Home,
//! by anything (Claude included).
//!
//! - A folder made lately shows as itself; only the outermost new folder on
//!   a branch shows.
//! - Changed files roll up to the nearest project folder (one holding a
//!   `.git`, `Cargo.toml`, …), else to the top folder under Home. Files
//!   directly in Home, or in Downloads / Desktop / Documents with no project
//!   around them, show as themselves.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use super::tree::{Kind, SKIP_DIRS};

pub const WINDOW: Duration = Duration::from_secs(3 * 24 * 3600);
pub const MAX_ITEMS: usize = 40;
const MAX_DEPTH: usize = 8;
const MARKERS: &[&str] = &[
    ".git",
    "Cargo.toml",
    "package.json",
    "pyproject.toml",
    "go.mod",
    "CMakeLists.txt",
];
/// Top folders whose loose files are shown one by one.
const LOOSE: &[&str] = &["Downloads", "Desktop", "Documents"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentItem {
    pub path: PathBuf,
    pub kind: Kind,
    pub when: SystemTime,
    /// When the newest thing it stands for was made: what glows (an edit
    /// isn't new).
    pub born: SystemTime,
    /// "Home › meniscus › docs"
    pub trail: String,
}

/// Where the times come from (birth times can't be set in tests).
pub(crate) trait Times {
    fn born(&self, p: &Path) -> SystemTime;
    fn modified(&self, p: &Path) -> SystemTime;
}

struct Disk;

impl Times for Disk {
    fn born(&self, p: &Path) -> SystemTime {
        std::fs::symlink_metadata(p)
            .map(|m| super::tree::born(p, &m))
            .unwrap_or(SystemTime::UNIX_EPOCH)
    }
    fn modified(&self, p: &Path) -> SystemTime {
        std::fs::symlink_metadata(p)
            .and_then(|m| m.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH)
    }
}

pub fn scan(home: &Path, now: SystemTime) -> Vec<RecentItem> {
    scan_with(home, now, &Disk)
}

/// Entries the walk reads at most: Recent stays quick however big Home is.
pub const BUDGET: usize = 20_000;

pub(crate) fn scan_budget(
    home: &Path,
    now: SystemTime,
    times: &dyn Times,
    budget: usize,
) -> Vec<RecentItem> {
    let mut found: HashMap<PathBuf, (Kind, SystemTime, SystemTime)> = HashMap::new();
    let mut walk = Walk {
        home,
        now,
        times,
        found: &mut found,
        left: budget,
    };
    walk.folder(home, 0, None);
    let mut items: Vec<RecentItem> = found
        .into_iter()
        .map(|(path, (kind, when, born))| RecentItem {
            trail: trail(home, &path),
            path,
            kind,
            when,
            born,
        })
        .collect();
    items.sort_by(|a, b| b.when.cmp(&a.when).then_with(|| a.path.cmp(&b.path)));
    items.truncate(MAX_ITEMS);
    items
}

pub(crate) fn scan_with(home: &Path, now: SystemTime, times: &dyn Times) -> Vec<RecentItem> {
    scan_budget(home, now, times, BUDGET)
}

struct Walk<'a> {
    home: &'a Path,
    now: SystemTime,
    times: &'a dyn Times,
    found: &'a mut HashMap<PathBuf, (Kind, SystemTime, SystemTime)>,
    /// Entries still allowed to be read.
    left: usize,
}

impl Walk<'_> {
    fn recent(&self, t: SystemTime) -> bool {
        self.now.duration_since(t).map_or(true, |age| age < WINDOW)
    }

    fn add(&mut self, path: PathBuf, kind: Kind, when: SystemTime, born: SystemTime) {
        let slot = self.found.entry(path).or_insert((kind, when, born));
        slot.1 = slot.1.max(when);
        slot.2 = slot.2.max(born);
    }

    /// Walk `dir`; `project` is the nearest project folder around it.
    fn folder(&mut self, dir: &Path, depth: usize, project: Option<&Path>) {
        let Ok(read) = std::fs::read_dir(dir) else {
            return;
        };
        let items: Vec<_> = read.flatten().collect();
        let is_project = dir != self.home
            && items.iter().any(|i| {
                let n = i.file_name();
                let n = n.to_string_lossy();
                MARKERS.contains(&&*n) || n.ends_with(".sln")
            });
        let project = if is_project { Some(dir) } else { project };
        for item in items {
            if self.left == 0 {
                return;
            }
            self.left -= 1;
            let name = item.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') {
                continue;
            }
            // Never follow links: no loops, no wandering out of Home.
            let Ok(ft) = item.file_type() else { continue };
            let path = item.path();
            if ft.is_dir() {
                if SKIP_DIRS.contains(&&*name) {
                    continue;
                }
                let born = self.times.born(&path);
                if self.recent(born) {
                    self.add(path, Kind::Folder, born, born);
                } else if depth + 1 < MAX_DEPTH {
                    self.folder(&path, depth + 1, project);
                }
            } else if ft.is_file() {
                let born = self.times.born(&path);
                let when = self.times.modified(&path).max(born);
                if !self.recent(when) {
                    continue;
                }
                let (target, kind) = self.roll_up(&path, project);
                self.add(target, kind, when, born);
            }
        }
    }

    /// What a changed file shows as.
    fn roll_up(&self, file: &Path, project: Option<&Path>) -> (PathBuf, Kind) {
        if let Some(p) = project {
            return (p.to_path_buf(), Kind::Folder);
        }
        let rel = file.strip_prefix(self.home).unwrap_or(file);
        let mut parts = rel.components();
        let top = parts
            .next()
            .map(|c| c.as_os_str().to_string_lossy().into_owned());
        match top {
            Some(top) if parts.next().is_some() && !LOOSE.contains(&top.as_str()) => {
                (self.home.join(top), Kind::Folder)
            }
            _ => (file.to_path_buf(), Kind::File),
        }
    }
}

/// "Home › a › b" for `path` under `home`.
pub fn trail(home: &Path, path: &Path) -> String {
    let mut s = String::from("Home");
    if let Ok(rel) = path.strip_prefix(home) {
        for c in rel.components() {
            s.push_str(" › ");
            s.push_str(&c.as_os_str().to_string_lossy());
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Times from a table; anything not in it is ten days old.
    struct Table(HashMap<PathBuf, (SystemTime, SystemTime)>);

    impl Times for Table {
        fn born(&self, p: &Path) -> SystemTime {
            self.0.get(p).map(|t| t.0).unwrap_or_else(old)
        }
        fn modified(&self, p: &Path) -> SystemTime {
            self.0.get(p).map(|t| t.1).unwrap_or_else(old)
        }
    }

    fn old() -> SystemTime {
        SystemTime::now() - Duration::from_secs(10 * 24 * 3600)
    }

    fn hours_ago(h: u64) -> SystemTime {
        SystemTime::now() - Duration::from_secs(h * 3600)
    }

    struct Home {
        dir: tempfile::TempDir,
        times: Table,
    }

    impl Home {
        fn new() -> Home {
            Home {
                dir: tempfile::tempdir().unwrap(),
                times: Table(HashMap::new()),
            }
        }
        fn p(&self, rel: &str) -> PathBuf {
            self.dir.path().join(rel)
        }
        fn folder(&mut self, rel: &str, born: Option<SystemTime>) {
            fs::create_dir_all(self.p(rel)).unwrap();
            if let Some(b) = born {
                self.times.0.insert(self.p(rel), (b, b));
            }
        }
        fn file(&mut self, rel: &str, changed: Option<SystemTime>) {
            let p = self.p(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, "").unwrap();
            if let Some(c) = changed {
                self.times.0.insert(p, (old(), c));
            }
        }
        fn scan(&self) -> Vec<RecentItem> {
            scan_with(self.dir.path(), SystemTime::now(), &self.times)
        }
        fn rel(&self) -> Vec<String> {
            self.scan()
                .into_iter()
                .map(|i| {
                    i.path
                        .strip_prefix(self.dir.path())
                        .unwrap()
                        .to_string_lossy()
                        .into_owned()
                })
                .collect()
        }
    }

    #[test]
    fn new_folder_shows_as_itself() {
        let mut h = Home::new();
        h.folder("projects", None);
        h.folder("projects/new-game", Some(hours_ago(1)));
        assert_eq!(h.rel(), ["projects/new-game"]);
        assert_eq!(h.scan()[0].kind, Kind::Folder);
    }

    #[test]
    fn only_outermost_new_folder() {
        let mut h = Home::new();
        h.folder("a", Some(hours_ago(2)));
        h.folder("a/b", Some(hours_ago(1)));
        h.file("a/b/c.txt", Some(hours_ago(1)));
        assert_eq!(h.rel(), ["a"]);
    }

    #[test]
    fn edits_roll_up_to_project() {
        let mut h = Home::new();
        h.file("meniscus/Cargo.toml", None);
        h.file("meniscus/src/a.rs", Some(hours_ago(1)));
        h.file("meniscus/src/b.rs", Some(hours_ago(2)));
        assert_eq!(h.rel(), ["meniscus"]);
        assert_eq!(h.scan()[0].kind, Kind::Folder);
    }

    #[test]
    fn an_edit_is_recent_but_not_new() {
        let mut h = Home::new();
        h.file("meniscus/Cargo.toml", None);
        h.file("meniscus/src/a.rs", Some(hours_ago(1)));
        h.file("todo.txt", Some(hours_ago(2)));
        let items = h.scan();
        assert_eq!(items.len(), 2);
        assert!(items.iter().all(|i| i.born < hours_ago(72)), "{items:?}");
        // A file made lately makes its project new.
        let b = h.p("meniscus/src/b.rs");
        fs::write(&b, "").unwrap();
        h.times.0.insert(b, (hours_ago(1), hours_ago(1)));
        let m = h
            .scan()
            .into_iter()
            .find(|i| i.path == h.p("meniscus"))
            .unwrap();
        assert!(m.born >= hours_ago(1) - Duration::from_secs(5));
    }

    #[test]
    fn nearest_project_wins() {
        let mut h = Home::new();
        h.file("work/.git/HEAD", None);
        h.file("work/tool/package.json", None);
        h.file("work/tool/index.js", Some(hours_ago(1)));
        assert_eq!(h.rel(), ["work/tool"]);
    }

    #[test]
    fn edits_without_project_roll_up_to_top_folder() {
        let mut h = Home::new();
        h.file("Music/mixes/one.mp3", Some(hours_ago(3)));
        assert_eq!(h.rel(), ["Music"]);
    }

    #[test]
    fn loose_download_shows_itself() {
        let mut h = Home::new();
        h.file("Downloads/x.pdf", Some(hours_ago(1)));
        h.file("todo.txt", Some(hours_ago(2)));
        assert_eq!(h.rel(), ["Downloads/x.pdf", "todo.txt"]);
        assert_eq!(h.scan()[0].kind, Kind::File);
    }

    #[test]
    fn skips_target_and_dot_dirs() {
        let mut h = Home::new();
        h.file(".cargo/registry/x", Some(hours_ago(1)));
        h.file("proj/Cargo.toml", None);
        h.folder("proj/target", Some(hours_ago(1)));
        h.file("proj/target/debug/out", Some(hours_ago(1)));
        assert!(h.rel().is_empty(), "{:?}", h.rel());
    }

    #[test]
    fn old_things_left_out() {
        let mut h = Home::new();
        h.folder("old", None);
        h.file("old/file", Some(hours_ago(80)));
        assert!(h.rel().is_empty());
    }

    #[test]
    fn caps_at_40_newest_first() {
        let mut h = Home::new();
        for i in 0..50 {
            h.file(&format!("Downloads/f{i:02}"), Some(hours_ago(i + 1)));
        }
        let got = h.rel();
        assert_eq!(got.len(), 40);
        assert_eq!(got[0], "Downloads/f00");
        assert_eq!(got[39], "Downloads/f39");
    }

    #[test]
    fn symlink_loop_terminates() {
        let mut h = Home::new();
        h.folder("a", None);
        std::os::unix::fs::symlink(h.p(""), h.p("a/loop")).unwrap();
        assert!(h.rel().is_empty());
    }

    #[test]
    fn walk_stops_after_budget() {
        let mut h = Home::new();
        h.folder("deep", None);
        for i in 0..30 {
            h.file(&format!("deep/f{i:02}"), Some(hours_ago(1)));
        }
        // With room for only a few entries, the walk gives up early
        // instead of reading the whole tree.
        // Room only for the folder itself: none of its files are read.
        let items = scan_budget(h.dir.path(), SystemTime::now(), &h.times, 1);
        assert!(items.is_empty(), "{items:?}");
        let all = scan_budget(h.dir.path(), SystemTime::now(), &h.times, 1000);
        assert_eq!(all.len(), 1); // "deep" (no project): one top folder
    }

    #[test]
    fn trail_reads_home_arrows() {
        let home = Path::new("/home/s");
        assert_eq!(
            trail(home, Path::new("/home/s/meniscus/docs")),
            "Home › meniscus › docs"
        );
        assert_eq!(trail(home, Path::new("/home/s")), "Home");
    }

    #[test]
    #[ignore = "times the real home folder; run by hand"]
    fn recent_real_home_under_300ms() {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        let start = std::time::Instant::now();
        let items = scan(&home, SystemTime::now());
        let ms = start.elapsed().as_millis();
        eprintln!("{} items in {ms} ms", items.len());
        for i in &items {
            eprintln!("  {} ({:?})", i.trail, i.kind);
        }
        assert!(ms < 300);
    }
}

#[cfg(test)]
mod timing {
    use super::*;

    /// The worst case: pretend it's five days later, so nothing in Home is
    /// new and the whole tree is walked.
    #[test]
    #[ignore = "times the real home folder; run by hand"]
    fn recent_aged_home_under_300ms() {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        let later = SystemTime::now() + Duration::from_secs(5 * 24 * 3600);
        let start = std::time::Instant::now();
        let items = scan(&home, later);
        let ms = start.elapsed().as_millis();
        eprintln!("{} items in {ms} ms", items.len());
        assert!(ms < 300);
    }
}
