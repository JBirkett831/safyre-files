//! Type-anywhere search: the names under Home (and under the folder you're
//! in when that is outside Home), and which of them a few typed letters
//! mean.

use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use super::tree::SKIP_DIRS;

/// Entries read at most, however big Home is.
pub const BUDGET: usize = 60_000;
/// How deep below a root the walk goes.
pub const MAX_DEPTH: usize = 12;
/// How long the walk may take.
pub const TIME: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub folder: bool,
    /// Steps below its root (1: directly in it).
    pub depth: usize,
}

/// Every name under `roots`, nearest first: dot names only when `hidden`,
/// build and cache trees named but not looked inside, links named but
/// never followed. At most `budget` entries.
pub fn index(roots: &[PathBuf], hidden: bool, budget: usize) -> Vec<Entry> {
    let deadline = Instant::now() + TIME;
    let mut out = Vec::new();
    let mut todo: VecDeque<(PathBuf, usize)> = roots.iter().map(|r| (r.clone(), 0)).collect();
    while let Some((dir, depth)) = todo.pop_front() {
        if out.len() >= budget || Instant::now() > deadline {
            break;
        }
        let Ok(read) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut here: Vec<(String, PathBuf, bool, bool)> = Vec::new();
        for item in read.flatten() {
            let name = item.file_name().to_string_lossy().into_owned();
            if !hidden && name.starts_with('.') {
                continue;
            }
            let Ok(t) = item.file_type() else { continue };
            // A link to a folder is named as a folder, never walked into.
            let folder = t.is_dir() || (t.is_symlink() && item.path().is_dir());
            here.push((name, item.path(), folder, t.is_dir()));
        }
        here.sort_by(|a, b| a.0.cmp(&b.0));
        for (name, path, folder, real_dir) in here {
            if out.len() >= budget {
                break;
            }
            if real_dir
                && depth + 1 < MAX_DEPTH
                && !SKIP_DIRS.contains(&name.as_str())
                && !roots.contains(&path)
            {
                todo.push_back((path.clone(), depth + 1));
            }
            out.push(Entry {
                name,
                path,
                folder,
                depth: depth + 1,
            });
        }
    }
    out
}

/// The entries `query` means, best first, at most `max`: a whole name,
/// then a name's start, a word's start, then anywhere (ignoring case);
/// among equals folders first, then inside `near`, then shallower.
pub fn rank(entries: &[Entry], query: &str, near: Option<&Path>, max: usize) -> Vec<usize> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    // (how well, a file, far, depth, name length): smaller is better.
    type Score = (u8, bool, bool, usize, usize);
    let mut hits: Vec<(Score, usize)> = entries
        .iter()
        .enumerate()
        .filter_map(|(i, e)| {
            let class = how_well(&e.name, &q)?;
            let far = !near.is_some_and(|n| e.path.starts_with(n));
            Some(((class, !e.folder, far, e.depth, e.name.chars().count()), i))
        })
        .collect();
    hits.sort();
    hits.truncate(max);
    hits.into_iter().map(|h| h.1).collect()
}

/// How well `name` matches `query` (lowercase): 0 whole, 1 start, 2 a
/// word's start, 3 anywhere; None: not at all.
pub fn how_well(name: &str, query: &str) -> Option<u8> {
    let name = name.to_lowercase();
    if query.is_empty() {
        return None;
    }
    if name == query {
        return Some(0);
    }
    if name.starts_with(query) {
        return Some(1);
    }
    let mut anywhere = false;
    for (at, _) in name.match_indices(query) {
        anywhere = true;
        let before = name[..at].chars().next_back();
        if before.is_some_and(|c| !c.is_alphanumeric()) {
            return Some(2);
        }
    }
    anywhere.then_some(3)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tree() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        for dir in [
            "projects/new-game/src",
            "projects/meniscus/target/debug",
            "projects/meniscus/.git",
            ".config/app",
            "Documents/School",
        ] {
            fs::create_dir_all(p.join(dir)).unwrap();
        }
        for f in [
            "projects/new-game/src/main.rs",
            "projects/meniscus/target/debug/game.o",
            "projects/meniscus/.git/HEAD",
            ".config/app/game.toml",
            "Documents/School/game theory.pdf",
            "Documents/endgame.txt",
            "Documents/notes.md",
            "projects/new-game/notes.md",
        ] {
            fs::write(p.join(f), "").unwrap();
        }
        let _ =
            std::os::unix::fs::symlink(p.join("projects"), p.join("Documents/link-to-projects"));
        d
    }

    fn names(e: &[Entry]) -> Vec<String> {
        let mut v: Vec<String> = e.iter().map(|e| e.name.clone()).collect();
        v.sort();
        v
    }

    #[test]
    fn index_skips_dot_build_and_links() {
        let d = tree();
        let e = index(&[d.path().to_path_buf()], false, BUDGET);
        let n = names(&e);
        assert!(n.contains(&"new-game".to_string()));
        assert!(n.contains(&"main.rs".to_string()));
        assert!(n.contains(&"target".to_string()), "named");
        assert!(!n.contains(&"debug".to_string()), "but not looked inside");
        assert!(!n.contains(&".git".to_string()));
        assert!(!n.contains(&".config".to_string()));
        assert!(!n.contains(&"game.toml".to_string()));
        assert!(n.contains(&"link-to-projects".to_string()));
        // The link is never followed: new-game is found once.
        assert_eq!(n.iter().filter(|n| *n == "new-game").count(), 1);
        let game = e.iter().find(|e| e.name == "new-game").unwrap();
        assert!(game.folder);
        assert_eq!(game.depth, 2);
        // Nearest first.
        assert!(e.windows(2).all(|w| w[0].depth <= w[1].depth));
        let hidden = index(&[d.path().to_path_buf()], true, BUDGET);
        assert!(names(&hidden).contains(&"game.toml".to_string()));
        assert!(
            !names(&hidden).contains(&"HEAD".to_string()),
            ".git not looked inside"
        );
    }

    #[test]
    fn index_is_bounded() {
        let d = tree();
        assert_eq!(index(&[d.path().to_path_buf()], false, 3).len(), 3);
        assert!(index(&[d.path().join("missing")], false, BUDGET).is_empty());
    }

    #[test]
    fn rank_whole_start_word_anywhere() {
        assert_eq!(how_well("Game", "game"), Some(0));
        assert_eq!(how_well("Gameboy", "game"), Some(1));
        assert_eq!(how_well("new-game", "game"), Some(2));
        assert_eq!(how_well("game theory.pdf", "theory"), Some(2));
        assert_eq!(how_well("endgame.txt", "game"), Some(3));
        assert_eq!(how_well("main.rs", "game"), None);
        assert_eq!(how_well("Ünïcode", "ünï"), Some(1));
    }

    #[test]
    fn rank_prefers_folders_and_near() {
        let d = tree();
        let e = index(&[d.path().to_path_buf()], false, BUDGET);
        let order: Vec<&str> = rank(&e, "game", None, 10)
            .iter()
            .map(|&i| e[i].name.as_str())
            .collect();
        // The better match first; among equals folders, then nearer.
        assert_eq!(order, ["game theory.pdf", "new-game", "endgame.txt"]);
        let notes = |near: Option<&Path>| -> Vec<PathBuf> {
            rank(&e, "NOTES", near, 10)
                .iter()
                .map(|&i| e[i].path.clone())
                .collect()
        };
        let game = d.path().join("projects/new-game");
        assert_eq!(
            notes(None),
            [d.path().join("Documents/notes.md"), game.join("notes.md")]
        );
        assert_eq!(
            notes(Some(&game)),
            [game.join("notes.md"), d.path().join("Documents/notes.md")]
        );
        assert_eq!(rank(&e, "game", None, 2).len(), 2);
        assert!(rank(&e, "  ", None, 10).is_empty());
    }
}
