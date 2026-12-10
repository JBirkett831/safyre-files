//! Where you are: a stack of places from Home inward. Each place you came
//! through is a ring around the one you're in.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    Home,
    Folder(PathBuf),
    Recent,
    Applications,
    /// One of your own drops inside Applications.
    AppGroup(String),
    Trash,
}

impl Place {
    pub fn name(&self) -> String {
        match self {
            Place::Home => "Home".into(),
            Place::Recent => "Recent".into(),
            Place::Applications => "Applications".into(),
            Place::AppGroup(name) => name.clone(),
            Place::Trash => "Trash".into(),
            Place::Folder(p) if p.parent().is_none() => "Computer".into(),
            Place::Folder(p) => p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.to_string_lossy().into_owned()),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Location {
    stack: Vec<Place>,
}

impl Location {
    pub fn home() -> Location {
        Location {
            stack: vec![Place::Home],
        }
    }

    /// At `path`, with a ring for each folder from Home down to it (from
    /// the Computer drop, `/`, when it is outside Home).
    pub fn to(home: &Path, path: &Path) -> Location {
        let mut l = Location::home();
        // A start path comes canonicalised; Home may be a link.
        let real = std::fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
        let (mut at, rel) = match path
            .strip_prefix(home)
            .or_else(|_| path.strip_prefix(&real))
        {
            Ok(rel) => (home.to_path_buf(), rel),
            Err(_) => {
                l.enter(Place::Folder("/".into()));
                (PathBuf::from("/"), path.strip_prefix("/").unwrap_or(path))
            }
        };
        for part in rel.components() {
            at.push(part);
            l.enter(Place::Folder(at.clone()));
        }
        l
    }

    pub fn enter(&mut self, p: Place) {
        self.stack.push(p);
    }

    /// Go back out to the place at `depth` (0 = Home).
    pub fn back_to(&mut self, depth: usize) {
        self.stack.truncate(depth + 1);
    }

    /// One step out; false at Home.
    pub fn up(&mut self) -> bool {
        if self.stack.len() > 1 {
            self.stack.pop();
            true
        } else {
            false
        }
    }

    pub fn current(&self) -> &Place {
        self.stack.last().expect("Home is always there")
    }

    pub fn depth(&self) -> usize {
        self.stack.len() - 1
    }

    pub fn names(&self) -> Vec<String> {
        self.stack.iter().map(Place::name).collect()
    }
}

/// Rings at most shown one by one; further out they merge into one.
pub const MAX_RINGS: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ring {
    Single { depth: usize, name: String },
    Merged { depths: Vec<usize>, label: String },
}

/// The rings around the current place (the last name), outermost first.
pub fn visible_rings(names: &[String]) -> Vec<Ring> {
    let ancestors = names.len().saturating_sub(1);
    let merged = ancestors.saturating_sub(MAX_RINGS);
    let mut rings = Vec::new();
    if merged > 0 {
        let label = names[..merged.min(2)].join(" › ") + " › …";
        rings.push(Ring::Merged {
            depths: (0..merged).collect(),
            label,
        });
    }
    for (depth, name) in names.iter().enumerate().take(ancestors).skip(merged) {
        rings.push(Ring::Single {
            depth,
            name: name.clone(),
        });
    }
    rings
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn rings_none_at_home() {
        assert!(visible_rings(&s(&["Home"])).is_empty());
    }

    #[test]
    fn rings_one_per_ancestor() {
        assert_eq!(
            visible_rings(&s(&["Home", "Documents", "School"])),
            vec![
                Ring::Single {
                    depth: 0,
                    name: "Home".into()
                },
                Ring::Single {
                    depth: 1,
                    name: "Documents".into()
                },
            ]
        );
    }

    #[test]
    fn rings_merge_beyond_four() {
        let rings = visible_rings(&s(&["Home", "A", "B", "C", "D", "E", "F"]));
        assert_eq!(
            rings[0],
            Ring::Merged {
                depths: vec![0, 1],
                label: "Home › A › …".into()
            }
        );
        let singles: Vec<usize> = rings[1..]
            .iter()
            .map(|r| match r {
                Ring::Single { depth, .. } => *depth,
                Ring::Merged { .. } => panic!("only one merged ring"),
            })
            .collect();
        assert_eq!(singles, [2, 3, 4, 5]);
    }

    #[test]
    fn going_to_a_path_builds_the_rings() {
        let home = Path::new("/h");
        assert_eq!(Location::to(home, Path::new("/h")).names(), ["Home"]);
        let l = Location::to(home, Path::new("/h/Documents/School"));
        assert_eq!(l.names(), ["Home", "Documents", "School"]);
        assert_eq!(l.current(), &Place::Folder("/h/Documents/School".into()));
        // Outside Home: through the Computer drop.
        let l = Location::to(home, Path::new("/run/media/me/USB"));
        assert_eq!(l.names(), ["Home", "Computer", "run", "media", "me", "USB"]);
        assert_eq!(
            Location::to(home, Path::new("/")).names(),
            ["Home", "Computer"]
        );
        assert_eq!(Place::Folder("/".into()).name(), "Computer");
    }

    #[test]
    fn a_home_that_is_a_link_still_has_its_rings() {
        let d = tempfile::tempdir().unwrap();
        let real = d.path().join("real");
        std::fs::create_dir_all(real.join("Documents")).unwrap();
        let home = d.path().join("home");
        std::os::unix::fs::symlink(&real, &home).unwrap();
        // The start path comes canonicalised: through the real folder.
        let l = Location::to(&home, &real.join("Documents"));
        assert_eq!(l.names(), ["Home", "Documents"]);
        assert_eq!(l.current(), &Place::Folder(home.join("Documents")));
    }

    #[test]
    fn back_to_and_up() {
        let mut l = Location::home();
        assert!(!l.up());
        l.enter(Place::Folder("/h/Documents".into()));
        l.enter(Place::Folder("/h/Documents/School".into()));
        assert_eq!(l.names(), ["Home", "Documents", "School"]);
        l.back_to(1);
        assert_eq!(l.current(), &Place::Folder("/h/Documents".into()));
        assert!(l.up());
        assert_eq!(l.current(), &Place::Home);
        l.back_to(5);
        assert_eq!(l.current(), &Place::Home);
    }
}
