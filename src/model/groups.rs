//! Your own drops inside Applications ("Games", "Art"): which apps are in
//! which. Kept in `~/.config/safyre-files/app-groups.tsv`, one line per app
//! (`group<TAB>desktop id`), and one line with an empty id for each group,
//! so empty groups stay. An app in no group sits in Applications itself.
//!
//! Lines that don't make sense are skipped; a missing file is no groups.
//! An app that is uninstalled keeps its line (it comes back to its group if
//! it is installed again) but is simply not shown.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub name: String,
    /// Desktop ids, in the order they were put in.
    pub apps: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Groups {
    file: PathBuf,
    pub groups: Vec<Group>,
}

/// Why a group name can't be used.
pub fn check_name(name: &str) -> Result<(), &'static str> {
    if name.trim().is_empty() {
        return Err("Type a name");
    }
    if name.chars().any(char::is_control) {
        return Err("Names can't have that in them");
    }
    if name.chars().count() > 80 {
        return Err("That name is too long");
    }
    Ok(())
}

impl Groups {
    pub fn default_path() -> PathBuf {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
        config_dir(&home).join("app-groups.tsv")
    }

    /// No groups, saved to `file`.
    pub fn empty(file: &Path) -> Groups {
        Groups {
            file: file.to_path_buf(),
            groups: Vec::new(),
        }
    }

    pub fn load(file: &Path) -> Groups {
        let mut g = Groups::empty(file);
        let Ok(text) = std::fs::read_to_string(file) else {
            return g;
        };
        for line in text.lines() {
            let Some((name, id)) = line.split_once('\t') else {
                continue;
            };
            if check_name(name).is_err() || id.contains('\t') {
                continue;
            }
            let i = match g.groups.iter().position(|x| x.name == name) {
                Some(i) => i,
                None => {
                    g.groups.push(Group {
                        name: name.to_string(),
                        apps: Vec::new(),
                    });
                    g.groups.len() - 1
                }
            };
            // An app is in one group only: the first line wins.
            if !id.is_empty() && g.group_of(id).is_none() {
                g.groups[i].apps.push(id.to_string());
            }
        }
        g
    }

    pub fn save(&self) -> std::io::Result<()> {
        let mut text = String::new();
        for g in &self.groups {
            text.push_str(&format!("{}\t\n", g.name));
            for id in &g.apps {
                text.push_str(&format!("{}\t{id}\n", g.name));
            }
        }
        if let Some(dir) = self.file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = self.file.with_extension("tsv.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, &self.file)
    }

    pub fn get(&self, name: &str) -> Option<&Group> {
        self.groups.iter().find(|g| g.name == name)
    }

    /// The group an app is in.
    pub fn group_of(&self, id: &str) -> Option<&str> {
        self.groups
            .iter()
            .find(|g| g.apps.iter().any(|a| a == id))
            .map(|g| g.name.as_str())
    }

    /// A new, empty group.
    pub fn add(&mut self, name: &str) -> Result<(), &'static str> {
        check_name(name)?;
        if self.get(name).is_some() {
            return Err("That name is taken");
        }
        self.groups.push(Group {
            name: name.to_string(),
            apps: Vec::new(),
        });
        Ok(())
    }

    pub fn rename(&mut self, old: &str, new: &str) -> Result<(), &'static str> {
        check_name(new)?;
        if old == new {
            return Ok(());
        }
        if self.get(new).is_some() {
            return Err("That name is taken");
        }
        let g = self
            .groups
            .iter_mut()
            .find(|g| g.name == old)
            .ok_or("That drop is gone")?;
        g.name = new.to_string();
        Ok(())
    }

    /// Remove a group: its apps go back to Applications itself.
    pub fn remove(&mut self, name: &str) {
        self.groups.retain(|g| g.name != name);
    }

    /// Put apps into `group` (None: Applications itself).
    pub fn put(&mut self, ids: &[String], group: Option<&str>) -> Result<(), &'static str> {
        if let Some(name) = group
            && self.get(name).is_none()
        {
            return Err("That drop is gone");
        }
        for g in &mut self.groups {
            g.apps.retain(|a| !ids.contains(a));
        }
        if let Some(name) = group
            && let Some(g) = self.groups.iter_mut().find(|g| g.name == name)
        {
            g.apps.extend(ids.iter().cloned());
        }
        Ok(())
    }
}

/// `$XDG_CONFIG_HOME/safyre-files` (else `~/.config/safyre-files`).
pub fn config_dir(home: &Path) -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".config"))
        .join("safyre-files")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn missing_file_is_no_groups() {
        let d = tempfile::tempdir().unwrap();
        let g = Groups::load(&d.path().join("nope/app-groups.tsv"));
        assert!(g.groups.is_empty());
        assert_eq!(g.group_of("firefox.desktop"), None);
    }

    #[test]
    fn corrupt_lines_are_skipped() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("g.tsv");
        std::fs::write(
            &f,
            b"Games\tsteam.desktop\nno tab here\n\tnameless.desktop\nArt\tgimp.desktop\nArt\tsteam.desktop\n\xff\xfe\n",
        )
        .unwrap();
        let g = Groups::load(&f);
        // Not UTF-8 at all: nothing (never a panic).
        assert!(g.groups.is_empty());
        std::fs::write(
            &f,
            "Games\tsteam.desktop\nno tab here\n\tnameless.desktop\nArt\tgimp.desktop\nArt\tsteam.desktop\nX\ta\tb\n",
        )
        .unwrap();
        let g = Groups::load(&f);
        let names: Vec<&str> = g.groups.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, ["Games", "Art"]);
        assert_eq!(g.group_of("steam.desktop"), Some("Games"), "first wins");
        assert_eq!(g.get("Art").unwrap().apps, ["gimp.desktop"]);
    }

    #[test]
    fn round_trips_with_empty_groups() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("cfg/app-groups.tsv");
        let mut g = Groups::load(&f);
        g.add("Games").unwrap();
        g.add("Art & Photos").unwrap();
        g.put(&ids(&["steam.desktop"]), Some("Games")).unwrap();
        g.save().unwrap();
        let back = Groups::load(&f);
        assert_eq!(back.groups, g.groups);
        assert!(back.get("Art & Photos").unwrap().apps.is_empty());
    }

    #[test]
    fn put_moves_between_groups_and_back_out() {
        let d = tempfile::tempdir().unwrap();
        let mut g = Groups::load(&d.path().join("g.tsv"));
        g.add("A").unwrap();
        g.add("B").unwrap();
        g.put(&ids(&["x.desktop", "y.desktop"]), Some("A")).unwrap();
        g.put(&ids(&["x.desktop"]), Some("B")).unwrap();
        assert_eq!(g.group_of("x.desktop"), Some("B"));
        assert_eq!(g.group_of("y.desktop"), Some("A"));
        g.put(&ids(&["y.desktop"]), None).unwrap();
        assert_eq!(g.group_of("y.desktop"), None);
        assert_eq!(
            g.put(&ids(&["x.desktop"]), Some("C")),
            Err("That drop is gone")
        );
        assert_eq!(g.group_of("x.desktop"), Some("B"), "unchanged");
    }

    #[test]
    fn names_must_be_new_and_plain() {
        let d = tempfile::tempdir().unwrap();
        let mut g = Groups::load(&d.path().join("g.tsv"));
        assert!(g.add("Games").is_ok());
        assert_eq!(g.add("Games"), Err("That name is taken"));
        assert!(g.add("  ").is_err());
        assert!(g.add("a\tb").is_err());
        assert!(g.add("a\nb").is_err());
        assert!(g.add(&"x".repeat(81)).is_err());
        assert!(g.add("Spiele \"neu\" $HOME").is_ok());
    }

    #[test]
    fn rename_and_remove_keep_the_apps() {
        let d = tempfile::tempdir().unwrap();
        let mut g = Groups::load(&d.path().join("g.tsv"));
        g.add("Games").unwrap();
        g.add("Art").unwrap();
        g.put(&ids(&["steam.desktop"]), Some("Games")).unwrap();
        assert_eq!(g.rename("Games", "Art"), Err("That name is taken"));
        g.rename("Games", "Play").unwrap();
        assert_eq!(g.group_of("steam.desktop"), Some("Play"));
        g.remove("Play");
        assert_eq!(g.group_of("steam.desktop"), None);
        assert_eq!(g.groups.len(), 1);
    }
}
