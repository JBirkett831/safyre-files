//! Open with…: which apps open a file (by its type, from its name), which
//! one is the default (the `mimeapps.list` files), and making one the
//! default in the user's own `mimeapps.list`.

use std::path::{Path, PathBuf};

use super::{apps::App, mime::MimeDb};

/// Our desktop's name, for `meniscus-mimeapps.list`.
const DESKTOP: &str = "meniscus";
const SECTION: &str = "[Default Applications]";

/// A file's type, from its name (`None`: not known).
pub fn file_type(db: &MimeDb, name: &str) -> Option<String> {
    db.types_of(name).into_iter().next()
}

/// The apps that say they open `mime` (or a type it is a kind of), the
/// default first, then those naming the type itself, then by name.
pub fn apps_for(apps: &[App], db: &MimeDb, mime: &str, default: Option<&str>) -> Vec<usize> {
    let mut hits: Vec<(u8, usize)> = apps
        .iter()
        .enumerate()
        .filter_map(|(i, a)| {
            let rank = if Some(a.id.as_str()) == default {
                0
            } else if a.mime.iter().any(|m| m == mime) {
                1
            } else if a.mime.iter().any(|m| db.is_a(mime, m)) {
                2
            } else {
                return None;
            };
            Some((rank, i))
        })
        .collect();
    // Apps come sorted by name; a stable sort keeps that within a rank.
    hits.sort_by_key(|h| h.0);
    hits.into_iter().map(|h| h.1).collect()
}

/// The `mimeapps.list` files, most important first: the user's, the
/// system's, then the apps folders'.
pub fn lists(home: &Path) -> Vec<PathBuf> {
    let env_dir = |k: &str| {
        std::env::var_os(k)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    let env_dirs = |k: &str, default: &str| -> Vec<PathBuf> {
        std::env::var(k)
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| default.into())
            .split(':')
            .filter(|d| d.starts_with('/'))
            .map(PathBuf::from)
            .collect()
    };
    let config = user_list(home).with_file_name("");
    let mut dirs = vec![config];
    dirs.extend(env_dirs("XDG_CONFIG_DIRS", "/etc/xdg"));
    let data_home = env_dir("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share"));
    dirs.push(data_home.join("applications"));
    for d in env_dirs("XDG_DATA_DIRS", "/usr/local/share:/usr/share") {
        dirs.push(d.join("applications"));
    }
    let mut out = Vec::new();
    for d in dirs {
        for name in [format!("{DESKTOP}-mimeapps.list"), "mimeapps.list".into()] {
            let p = d.join(name);
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}

/// The user's own `mimeapps.list` (where a new default is written).
pub fn user_list(home: &Path) -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".config"))
        .join("mimeapps.list")
}

/// The id of the default app for `mime`: the first file naming one that is
/// installed wins.
pub fn default_for(lists: &[PathBuf], mime: &str, apps: &[App]) -> Option<String> {
    for file in lists {
        let Ok(text) = std::fs::read_to_string(file) else {
            continue;
        };
        let mut inside = false;
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('[') {
                inside = line == SECTION;
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            if !inside || k.trim() != mime {
                continue;
            }
            if let Some(id) = v
                .split(';')
                .map(str::trim)
                .find(|id| apps.iter().any(|a| a.id == *id))
            {
                return Some(id.to_string());
            }
        }
    }
    None
}

/// Make `id` the default for `mime` in `file`, keeping every other line.
pub fn set_default(file: &Path, mime: &str, id: &str) -> std::io::Result<()> {
    let plain = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "-+._/@".contains(c))
    };
    let (major, minor) = mime.split_once('/').unwrap_or_default();
    // A desktop id may hold spaces, never at its ends.
    let id_ok = id.trim() == id && plain(&id.replace(' ', "_"));
    if !plain(mime) || major.is_empty() || minor.is_empty() || minor.contains('/') || !id_ok {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "not a file type and app",
        ));
    }
    // A linked file (dotfiles kept elsewhere) is written where it lives.
    // A link to nowhere isn't replaced by a file.
    let real = std::fs::canonicalize(file);
    if real.is_err() && std::fs::symlink_metadata(file).is_ok_and(|m| m.is_symlink()) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "mimeapps.list links to nothing",
        ));
    }
    let file = real.as_deref().unwrap_or(file);
    let text = match std::fs::read_to_string(file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let entry = format!("{mime}={id};");
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    let mut inside = false;
    let mut last_in_section = None;
    let mut replaced = false;
    for (i, line) in lines.iter_mut().enumerate() {
        let t = line.trim();
        if t.starts_with('[') {
            inside = t == SECTION;
            if inside {
                last_in_section = Some(i);
            }
            continue;
        }
        if !inside {
            continue;
        }
        if t.split_once('=').is_some_and(|(k, _)| k.trim() == mime) {
            *line = entry.clone();
            replaced = true;
        } else if !t.is_empty() {
            last_in_section = Some(i);
        }
    }
    if !replaced {
        match last_in_section {
            Some(i) => lines.insert(i + 1, entry),
            None => {
                if lines.last().is_some_and(|l| !l.trim().is_empty()) {
                    lines.push(String::new());
                }
                lines.push(SECTION.into());
                lines.push(entry);
            }
        }
    }
    let mut out = lines.join("\n");
    out.push('\n');
    super::install::write_atomic(file, &out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn app(id: &str, name: &str, mime: &[&str]) -> App {
        App {
            id: id.into(),
            name: name.into(),
            exec: format!("{name} %f"),
            icon: None,
            file: PathBuf::from(format!("/apps/{id}")),
            born: std::time::SystemTime::UNIX_EPOCH,
            terminal: false,
            flatpak: None,
            mime: mime.iter().map(|m| m.to_string()).collect(),
        }
    }

    fn db() -> (tempfile::TempDir, MimeDb) {
        let d = tempfile::tempdir().unwrap();
        fs::write(
            d.path().join("globs2"),
            "50:image/png:*.png\n50:text/x-python:*.py\n50:text/plain:*.txt\n",
        )
        .unwrap();
        fs::write(d.path().join("subclasses"), "text/x-python text/plain\n").unwrap();
        let db = MimeDb::load(&[d.path().to_path_buf()]);
        (d, db)
    }

    fn apps() -> Vec<App> {
        vec![
            app("eog.desktop", "Image Viewer", &["image/png", "image/jpeg"]),
            app("gimp.desktop", "GIMP", &["image/png"]),
            app("gedit.desktop", "Text Editor", &["text/plain"]),
            app("idle.desktop", "IDLE", &["text/x-python"]),
            app("kitty.desktop", "kitty", &[]),
        ]
    }

    #[test]
    fn apps_for_a_type_default_first() {
        let (_d, db) = db();
        let a = apps();
        assert_eq!(file_type(&db, "Cat.PNG").as_deref(), Some("image/png"));
        assert_eq!(apps_for(&a, &db, "image/png", None), [0, 1]);
        assert_eq!(apps_for(&a, &db, "image/png", Some("gimp.desktop")), [1, 0]);
    }

    #[test]
    fn subclasses_and_unknown_types() {
        let (_d, db) = db();
        let a = apps();
        // A Python file: IDLE names it, the text editor takes any text.
        assert_eq!(apps_for(&a, &db, "text/x-python", None), [3, 2]);
        assert_eq!(file_type(&db, "README"), None);
        assert!(apps_for(&a, &db, "application/x-nothing", None).is_empty());
    }

    #[test]
    fn default_read_from_the_chain() {
        let d = tempfile::tempdir().unwrap();
        let user = d.path().join("user.list");
        let sys = d.path().join("sys.list");
        fs::write(
            &user,
            "[Added Associations]\nimage/png=gimp.desktop;\n[Default Applications]\nimage/png=gone.desktop;\ntext/plain = gedit.desktop\n",
        )
        .unwrap();
        fs::write(
            &sys,
            "[Default Applications]\nimage/png=gone2.desktop;eog.desktop;\n",
        )
        .unwrap();
        let lists = [d.path().join("missing"), user, sys];
        let a = apps();
        // Not installed ids are passed over; Added Associations don't count.
        assert_eq!(
            default_for(&lists, "image/png", &a).as_deref(),
            Some("eog.desktop")
        );
        assert_eq!(
            default_for(&lists, "text/plain", &a).as_deref(),
            Some("gedit.desktop")
        );
        assert_eq!(default_for(&lists, "image/gif", &a), None);
    }

    #[test]
    fn set_default_keeps_other_lines() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("mimeapps.list");
        let before = "# mine\n[Added Associations]\nimage/png=gimp.desktop;\n\n[Default Applications]\ntext/plain=gedit.desktop;\nimage/png=eog.desktop;\nx-scheme-handler/http=firefox.desktop;\n";
        fs::write(&f, before).unwrap();
        set_default(&f, "image/png", "gimp.desktop").unwrap();
        let after = fs::read_to_string(&f).unwrap();
        assert_eq!(
            after,
            before.replace("image/png=eog.desktop;", "image/png=gimp.desktop;")
        );
        let lists = [f.clone()];
        assert_eq!(
            default_for(&lists, "image/png", &apps()).as_deref(),
            Some("gimp.desktop")
        );
    }

    #[test]
    fn set_default_adds_the_section() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("config/mimeapps.list");
        set_default(&f, "image/png", "gimp.desktop").unwrap();
        assert_eq!(
            fs::read_to_string(&f).unwrap(),
            "[Default Applications]\nimage/png=gimp.desktop;\n"
        );
        fs::write(&f, "[Added Associations]\nimage/png=eog.desktop;").unwrap();
        set_default(&f, "text/plain", "gedit.desktop").unwrap();
        assert_eq!(
            fs::read_to_string(&f).unwrap(),
            "[Added Associations]\nimage/png=eog.desktop;\n\n[Default Applications]\ntext/plain=gedit.desktop;\n"
        );
        // Section present but later sections follow: added inside it.
        fs::write(
            &f,
            "[Default Applications]\ntext/plain=gedit.desktop;\n\n[Removed Associations]\n",
        )
        .unwrap();
        set_default(&f, "image/png", "gimp.desktop").unwrap();
        assert_eq!(
            fs::read_to_string(&f).unwrap(),
            "[Default Applications]\ntext/plain=gedit.desktop;\nimage/png=gimp.desktop;\n\n[Removed Associations]\n"
        );
    }

    #[test]
    fn odd_types_and_ids_are_refused() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("mimeapps.list");
        assert!(set_default(&f, "image/png\n[x]", "gimp.desktop").is_err());
        assert!(set_default(&f, "image/png", "a=b;c.desktop").is_err());
        assert!(set_default(&f, "png", "gimp.desktop").is_err());
        assert!(!f.exists());
    }

    #[test]
    fn lists_start_with_the_users_own() {
        let l = lists(Path::new("/h"));
        assert_eq!(
            l[0],
            user_list(Path::new("/h")).with_file_name("meniscus-mimeapps.list")
        );
        assert_eq!(l[1], user_list(Path::new("/h")));
        assert!(l.contains(&PathBuf::from("/usr/share/applications/mimeapps.list")));
    }

    #[test]
    fn set_default_writes_through_a_link() {
        // Dotfiles kept elsewhere and linked in stay linked.
        let d = tempfile::tempdir().unwrap();
        let real = d.path().join("dotfiles/mimeapps.list");
        fs::create_dir_all(real.parent().unwrap()).unwrap();
        fs::write(&real, "[Default Applications]\n").unwrap();
        let link = d.path().join("mimeapps.list");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        set_default(&link, "image/png", "gimp.desktop").unwrap();
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            fs::read_to_string(&real).unwrap(),
            "[Default Applications]\nimage/png=gimp.desktop;\n"
        );
    }

    #[test]
    fn a_dangling_link_is_left_alone() {
        let d = tempfile::tempdir().unwrap();
        let link = d.path().join("mimeapps.list");
        std::os::unix::fs::symlink(d.path().join("gone/mimeapps.list"), &link).unwrap();
        assert!(set_default(&link, "image/png", "gimp.desktop").is_err());
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }
}
