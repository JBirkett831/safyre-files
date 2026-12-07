//! What kind of file a name is (shared-mime-info's globs, aliases and
//! subclasses), and the picker's filters ("Images: *.png, image/*").
//! Names only: file contents are never sniffed.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

/// One line of `globs2`.
#[derive(Debug, Clone)]
struct Glob {
    weight: u32,
    mime: String,
    /// Lowercased unless case-sensitive.
    pattern: String,
    cs: bool,
}

#[derive(Debug, Clone, Default)]
pub struct MimeDb {
    globs: Vec<Glob>,
    /// alias → canonical name
    aliases: HashMap<String, String>,
    /// type → the types it is a kind of
    parents: HashMap<String, Vec<String>>,
}

/// Where shared-mime-info's databases are: `$XDG_DATA_HOME/mime`, then each
/// of `$XDG_DATA_DIRS`.
pub fn mime_dirs() -> Vec<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".local/share"));
    let mut dirs = vec![data_home.join("mime")];
    let data_dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    for d in data_dirs.split(':').filter(|d| d.starts_with('/')) {
        dirs.push(Path::new(d).join("mime"));
    }
    dirs.dedup();
    dirs
}

impl MimeDb {
    /// Read `globs2`, `aliases` and `subclasses` from each dir (missing
    /// files and bad lines are skipped).
    pub fn load(dirs: &[PathBuf]) -> MimeDb {
        let mut db = MimeDb::default();
        for dir in dirs {
            let read = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap_or_default();
            for line in read("globs2").lines() {
                if line.starts_with('#') {
                    continue;
                }
                let mut parts = line.splitn(4, ':');
                let (Some(w), Some(mime), Some(pattern)) =
                    (parts.next(), parts.next(), parts.next())
                else {
                    continue;
                };
                let Ok(weight) = w.parse() else { continue };
                let cs = parts
                    .next()
                    .is_some_and(|f| f.split(',').any(|f| f == "cs"));
                db.globs.push(Glob {
                    weight,
                    mime: mime.to_string(),
                    pattern: if cs {
                        pattern.to_string()
                    } else {
                        pattern.to_lowercase()
                    },
                    cs,
                });
            }
            for line in read("aliases").lines() {
                if let Some((alias, canon)) = line.split_once(' ') {
                    db.aliases
                        .entry(alias.to_string())
                        .or_insert_with(|| canon.to_string());
                }
            }
            for line in read("subclasses").lines() {
                if let Some((child, parent)) = line.split_once(' ') {
                    let p = db.parents.entry(child.to_string()).or_default();
                    if !p.iter().any(|x| x == parent) {
                        p.push(parent.to_string());
                    }
                }
            }
        }
        db
    }

    fn canon<'a>(&'a self, mime: &'a str) -> &'a str {
        self.aliases.get(mime).map_or(mime, String::as_str)
    }

    /// The types a file name has: the matches of highest weight, longest
    /// pattern first among equals (several when it is ambiguous, like `.m`).
    pub fn types_of(&self, name: &str) -> Vec<String> {
        let lower = name.to_lowercase();
        let hits: Vec<&Glob> = self
            .globs
            .iter()
            .filter(|g| {
                if g.cs {
                    glob(&g.pattern, name)
                } else {
                    glob(&g.pattern, &lower)
                }
            })
            .collect();
        // A case-sensitive match goes before any other (`.C` is C++).
        let hits: Vec<&Glob> = if hits.iter().any(|g| g.cs) {
            hits.into_iter().filter(|g| g.cs).collect()
        } else {
            hits
        };
        let Some(best) = hits.iter().map(|g| g.weight).max() else {
            return Vec::new();
        };
        let longest = hits
            .iter()
            .filter(|g| g.weight == best)
            .map(|g| g.pattern.chars().count())
            .max()
            .unwrap_or(0);
        let mut out: Vec<String> = Vec::new();
        for g in hits
            .iter()
            .filter(|g| g.weight == best && g.pattern.chars().count() == longest)
        {
            let m = self.canon(&g.mime).to_string();
            if !out.contains(&m) {
                out.push(m);
            }
        }
        out
    }

    /// Whether `mime` is `wanted` or a kind of it (`image/*` takes any
    /// image; every type is an `application/octet-stream`; every `text/*`
    /// is a `text/plain`).
    pub fn is_a(&self, mime: &str, wanted: &str) -> bool {
        let wanted = self.canon(wanted);
        if wanted == "application/octet-stream" || wanted == "*/*" || wanted == "*" {
            return !mime.starts_with("inode/");
        }
        let major = wanted.strip_suffix("/*");
        let mut todo = vec![self.canon(mime).to_string()];
        let mut done: Vec<String> = Vec::new();
        while let Some(m) = todo.pop() {
            if done.contains(&m) {
                continue;
            }
            let hit = match major {
                Some(major) => m.split('/').next() == Some(major),
                None => m == wanted,
            };
            if hit {
                return true;
            }
            if let Some(ps) = self.parents.get(&m) {
                todo.extend(ps.iter().map(|p| self.canon(p).to_string()));
            }
            if m.starts_with("text/") && m != "text/plain" {
                todo.push("text/plain".into());
            }
            done.push(m);
        }
        false
    }
}

/// A shell-style pattern: `*`, `?` and `[a-z]` / `[!a-z]` classes.
pub fn glob(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();
    // Iterative matching with one backtrack point for the last `*`.
    let (mut pi, mut ni) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ni < n.len() {
        if pi < p.len() {
            match p[pi] {
                '*' => {
                    star = Some((pi, ni));
                    pi += 1;
                    continue;
                }
                '?' => {
                    pi += 1;
                    ni += 1;
                    continue;
                }
                '[' => match class(&p, pi, n[ni]) {
                    Some((true, next)) => {
                        pi = next;
                        ni += 1;
                        continue;
                    }
                    // An unclosed class is a plain `[`.
                    None if n[ni] == '[' => {
                        pi += 1;
                        ni += 1;
                        continue;
                    }
                    _ => {}
                },
                c if c == n[ni] => {
                    pi += 1;
                    ni += 1;
                    continue;
                }
                _ => {}
            }
        }
        match star {
            Some((sp, sn)) => {
                pi = sp + 1;
                ni = sn + 1;
                star = Some((sp, sn + 1));
            }
            None => return false,
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

/// A `[...]` class starting at `p[at]`: whether `c` is in it, and where the
/// pattern goes on. None if the class never closes (then `[` is literal).
fn class(p: &[char], at: usize, c: char) -> Option<(bool, usize)> {
    let mut i = at + 1;
    let negate = matches!(p.get(i), Some('!' | '^'));
    if negate {
        i += 1;
    }
    let mut hit = false;
    let mut first = true;
    while i < p.len() {
        if p[i] == ']' && !first {
            return Some((hit != negate, i + 1));
        }
        first = false;
        if i + 2 < p.len() && p[i + 1] == '-' && p[i + 2] != ']' {
            hit |= p[i] <= c && c <= p[i + 2];
            i += 3;
        } else {
            hit |= p[i] == c;
            i += 1;
        }
    }
    None
}

/// One rule of a filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rule {
    /// A name pattern, matched ignoring case.
    Glob(String),
    /// A type: `image/png`, `image/*`.
    Mime(String),
}

/// A named set of rules: a file matches when any rule does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filter {
    pub name: String,
    pub rules: Vec<Rule>,
}

impl Filter {
    pub fn matches(&self, name: &str, db: &MimeDb) -> bool {
        let lower = name.to_lowercase();
        let mut types: Option<Vec<String>> = None;
        self.rules.iter().any(|r| match r {
            Rule::Glob(g) => glob(&g.to_lowercase(), &lower),
            Rule::Mime(m) => {
                let types = types.get_or_insert_with(|| db.types_of(name));
                if types.is_empty() {
                    db.is_a("application/octet-stream", m)
                } else {
                    types.iter().any(|t| db.is_a(t, m))
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> (tempfile::TempDir, MimeDb) {
        let d = tempfile::tempdir().unwrap();
        let m = d.path().join("mime");
        std::fs::create_dir_all(&m).unwrap();
        std::fs::write(
            m.join("globs2"),
            "# comment\n\
             50:image/png:*.png\n\
             50:image/jpeg:*.jpg\n\
             50:text/x-rust:*.rs\n\
             50:text/x-objcsrc:*.m\n\
             50:text/x-matlab:*.m\n\
             50:application/x-compressed-tar:*.tar.gz\n\
             50:application/gzip:*.gz\n\
             50:text/x-c++src:*.C:cs\n\
             50:text/x-csrc:*.c\n\
             10:text/x-readme:README*\n\
             bad line\n",
        )
        .unwrap();
        std::fs::write(m.join("aliases"), "image/jpg image/jpeg\n").unwrap();
        std::fs::write(
            m.join("subclasses"),
            "application/x-compressed-tar application/gzip\ntext/x-rust text/plain\n",
        )
        .unwrap();
        let db = MimeDb::load(&[m.parent().unwrap().join("nope"), m]);
        (d, db)
    }

    #[test]
    fn glob_matches_star_question_class() {
        assert!(glob("*.png", "a.png"));
        assert!(!glob("*.png", "a.pngx"));
        assert!(glob("a?c", "abc"));
        assert!(!glob("a?c", "ac"));
        assert!(glob("*.so.[0-9]*", "libx.so.12"));
        assert!(!glob("*.so.[0-9]*", "libx.so.x"));
        assert!(glob("[!a]*", "b"));
        assert!(!glob("[!a]*", "a"));
        assert!(glob("*", ""));
        assert!(glob("*a*b*", "xxaxxbxx"));
        assert!(glob("[x", "[x"), "an unclosed class is literal");
        assert!(glob("café*", "café.txt"));
    }

    #[test]
    fn globs2_case_insensitive_unless_cs() {
        let (_d, db) = db();
        assert_eq!(db.types_of("PHOTO.PNG"), ["image/png"]);
        assert_eq!(db.types_of("x.C"), ["text/x-c++src"]);
        assert_eq!(db.types_of("x.c"), ["text/x-csrc"]);
        // Longest pattern wins among equal weights.
        assert_eq!(db.types_of("a.tar.gz"), ["application/x-compressed-tar"]);
        // Ambiguous: both.
        assert_eq!(db.types_of("a.m").len(), 2);
        // Weight wins.
        assert_eq!(db.types_of("README.rs"), ["text/x-rust"]);
        assert!(db.types_of("noidea.zzz").is_empty());
    }

    #[test]
    fn mime_wildcard_alias_subclass() {
        let (_d, db) = db();
        assert!(db.is_a("image/png", "image/*"));
        assert!(!db.is_a("text/x-rust", "image/*"));
        assert!(db.is_a("image/jpeg", "image/jpg"), "alias");
        assert!(db.is_a("text/x-rust", "text/plain"), "subclass");
        assert!(
            db.is_a("text/x-matlab", "text/plain"),
            "every text is plain"
        );
        assert!(db.is_a("application/x-compressed-tar", "application/gzip"));
        assert!(!db.is_a("application/gzip", "application/x-compressed-tar"));
        assert!(db.is_a("image/png", "application/octet-stream"));
    }

    #[test]
    fn filter_any_rule_matches() {
        let (_d, db) = db();
        let f = Filter {
            name: "Images".into(),
            rules: vec![Rule::Glob("*.GIF".into()), Rule::Mime("image/*".into())],
        };
        assert!(f.matches("a.gif", &db));
        assert!(f.matches("a.JPG", &db));
        assert!(!f.matches("a.rs", &db));
        let text = Filter {
            name: "Text".into(),
            rules: vec![Rule::Mime("text/plain".into())],
        };
        assert!(text.matches("main.rs", &db));
        assert!(!text.matches("a.png", &db));
    }

    #[test]
    fn unknown_type_only_matches_octet_stream() {
        let (_d, db) = db();
        let any = Filter {
            name: "All".into(),
            rules: vec![Rule::Mime("application/octet-stream".into())],
        };
        let text = Filter {
            name: "Text".into(),
            rules: vec![Rule::Mime("text/plain".into())],
        };
        assert!(any.matches("noidea.zzz", &db));
        assert!(!text.matches("noidea.zzz", &db));
    }

    #[test]
    fn real_database_loads_if_present() {
        let db = MimeDb::load(&[PathBuf::from("/usr/share/mime")]);
        if db.globs.is_empty() {
            return;
        }
        assert!(db.types_of("x.png").contains(&"image/png".to_string()));
    }
}
