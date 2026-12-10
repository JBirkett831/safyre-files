//! Every app on the computer, from the `.desktop` files in the XDG data
//! folders (system, Flatpak, the user's own).

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    time::SystemTime,
};

#[derive(Debug, Clone, PartialEq)]
pub struct App {
    /// The desktop file id, e.g. `org.mozilla.firefox.desktop`.
    pub id: String,
    pub name: String,
    pub exec: String,
    pub icon: Option<String>,
    /// Where its `.desktop` file is (marked seen when launched).
    pub file: PathBuf,
    /// When it was first noticed (see [`Known`]): new apps glow.
    pub born: SystemTime,
    /// Runs in a terminal (`Terminal=true`).
    pub terminal: bool,
    /// A Flatpak's app id (`X-Flatpak=`).
    pub flatpak: Option<String>,
    /// The file types it opens (`MimeType=`).
    pub mime: Vec<String>,
}

/// The terminal that terminal apps run in.
pub const TERMINAL: &str = "kitty";

/// Whether `program` is a path to a file, or found on `$PATH`.
pub fn in_path(program: &str) -> bool {
    if program.contains('/') {
        return Path::new(program).is_file();
    }
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join(program).is_file()))
        .unwrap_or(false)
}

/// Which apps have been seen before, and since when: an app glows only
/// when it is new to this computer, not each time an update replaces its
/// `.desktop` file. Kept in `~/.local/state/safyre-files/known-apps.tsv`.
pub struct Known {
    file: PathBuf,
    first_run: bool,
    ids: std::collections::HashMap<String, SystemTime>,
}

impl Known {
    pub fn default_path() -> PathBuf {
        super::seen::Seen::default_path().with_file_name("known-apps.tsv")
    }

    pub fn load(file: &Path) -> Known {
        let text = std::fs::read_to_string(file);
        let mut ids = std::collections::HashMap::new();
        if let Ok(text) = &text {
            for line in text.lines() {
                if let Some((secs, id)) = line.split_once('\t')
                    && let Ok(secs) = secs.parse::<u64>()
                {
                    let when = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(secs);
                    ids.insert(id.to_string(), when);
                }
            }
        }
        Known {
            file: file.to_path_buf(),
            first_run: text.is_err(),
            ids,
        }
    }

    /// Set each app's `born` to when it was first seen. On the very first
    /// run every app counts as old.
    pub fn stamp(&mut self, apps: &mut [App], now: SystemTime) {
        let first = if self.first_run {
            SystemTime::UNIX_EPOCH
        } else {
            now
        };
        for app in apps {
            app.born = *self.ids.entry(app.id.clone()).or_insert(first);
        }
    }

    pub fn save(&self) -> std::io::Result<()> {
        let mut text = String::new();
        for (id, when) in &self.ids {
            if id.contains('\n') {
                continue;
            }
            let secs = when
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            text.push_str(&format!("{secs}\t{id}\n"));
        }
        crate::model::install::write_atomic(&self.file, &text)
    }
}

/// Our desktop's name, for `OnlyShowIn` / `NotShowIn`.
const DESKTOP: &str = "meniscus";

/// The folders holding `.desktop` files, most important first.
pub fn app_dirs() -> Vec<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".local/share"));
    let mut dirs = vec![
        data_home.join("applications"),
        data_home.join("flatpak/exports/share/applications"),
    ];
    let data_dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    for d in data_dirs.split(':').filter(|d| d.starts_with('/')) {
        dirs.push(Path::new(d).join("applications"));
    }
    let flatpak = PathBuf::from("/var/lib/flatpak/exports/share/applications");
    if !dirs.contains(&flatpak) {
        dirs.push(flatpak);
    }
    dirs.dedup();
    dirs
}

/// The apps in `dirs` (first dir wins for a duplicate id), sorted by name.
pub fn load_apps(dirs: &[PathBuf]) -> Vec<App> {
    let mut claimed = std::collections::HashSet::new();
    let mut apps = Vec::new();
    for dir in dirs {
        let mut files = Vec::new();
        collect_desktop_files(dir, dir, 0, &mut files);
        files.sort();
        for (id, file) in files {
            // The first folder to have an id owns it, even when that entry
            // hides the app.
            if !claimed.insert(id.clone()) {
                continue;
            }
            if let Some(app) = parse(&id, &file) {
                apps.push(app);
            }
        }
    }
    apps.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
    apps
}

fn collect_desktop_files(root: &Path, dir: &Path, depth: usize, out: &mut Vec<(String, PathBuf)>) {
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    for item in read.flatten() {
        let path = item.path();
        if path.is_dir() {
            if depth < 4 {
                collect_desktop_files(root, &path, depth + 1, out);
            }
        } else if path.extension().is_some_and(|e| e == "desktop") {
            let rel = path.strip_prefix(root).unwrap_or(&path);
            let id = rel.to_string_lossy().replace('/', "-");
            out.push((id, path));
        }
    }
}

/// One `.desktop` file, if it's an app meant to be shown here.
fn parse(id: &str, file: &Path) -> Option<App> {
    let text = std::fs::read_to_string(file).ok()?;
    let mut in_entry = false;
    let mut keys = std::collections::HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            keys.entry(k.trim().to_string())
                .or_insert_with(|| unescape(v.trim()));
        }
    }
    let yes = |k: &str| keys.get(k).is_some_and(|v| v == "true");
    let list_has = |k: &str| {
        keys.get(k)
            .is_some_and(|v| v.split(';').any(|d| d.eq_ignore_ascii_case(DESKTOP)))
    };
    if keys.get("Type").map(String::as_str) != Some("Application")
        || yes("NoDisplay")
        || yes("Hidden")
        || (keys.contains_key("OnlyShowIn") && !list_has("OnlyShowIn"))
        || list_has("NotShowIn")
    {
        return None;
    }
    let exec = keys.get("Exec").filter(|e| !e.is_empty())?.clone();
    // Left behind by an uninstalled program: nothing would start.
    if keys.get("TryExec").is_some_and(|t| !in_path(t)) {
        return None;
    }
    let terminal = yes("Terminal");
    if terminal && !in_path(TERMINAL) {
        return None;
    }
    let name = keys.get("Name").filter(|n| !n.is_empty())?.clone();
    let born = std::fs::metadata(file)
        .map(|m| super::tree::born(file, &m))
        .unwrap_or(SystemTime::UNIX_EPOCH);
    Some(App {
        id: id.to_string(),
        name,
        exec,
        icon: keys.get("Icon").filter(|i| !i.is_empty()).cloned(),
        file: file.to_path_buf(),
        born,
        terminal,
        flatpak: keys.get("X-Flatpak").filter(|f| !f.is_empty()).cloned(),
        mime: keys
            .get("MimeType")
            .map(|m| {
                m.split(';')
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default(),
    })
}

/// A desktop-file string value with `\s`, `\n`, `\t`, `\r` and `\\`
/// undone; any other backslash is kept (for `\;` lists and Exec quoting).
fn unescape(v: &str) -> String {
    let mut out = String::new();
    let mut chars = v.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(o) => {
                out.push('\\');
                out.push(o);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// The program and arguments for an `Exec=` line opening `file`: `%f`/`%F`
/// become the file's path and `%u`/`%U` its `file://` URI, each one whole
/// argument (never through a shell); other field codes are dropped. With no
/// file code the path goes last (as GLib does). `None` if empty.
/// A name that isn't UTF-8 is passed as it is when its code is a whole
/// argument.
pub fn exec_with(exec: &str, file: &Path) -> Option<(String, Vec<OsString>)> {
    expand(exec, Some(file))
}

/// `exec` with its field codes filled from `file`, or (no file) dropped,
/// also inside a longer argument (`--file=%f` → `--file=`).
fn expand(exec: &str, file: Option<&Path>) -> Option<(String, Vec<OsString>)> {
    let path = file.map(|f| f.to_string_lossy().into_owned());
    let uri = file.map(file_uri);
    let mut used = false;
    let mut args: Vec<OsString> = Vec::new();
    for (arg, quoted) in exec_words(exec) {
        if let Some(f) = file.filter(|_| !used && (arg == "%f" || arg == "%F")) {
            used = true;
            args.push(f.into());
            continue;
        }
        let mut out = String::new();
        let mut chars = arg.chars().peekable();
        while let Some(c) = chars.next() {
            if c != '%' {
                out.push(c);
                continue;
            }
            match chars.next() {
                Some('%') => out.push('%'),
                Some(code @ ('f' | 'F' | 'u' | 'U')) if !used && file.is_some() => {
                    used = true;
                    let value = if matches!(code, 'f' | 'F') {
                        path.as_deref()
                    } else {
                        uri.as_deref()
                    }
                    .unwrap_or_default();
                    if !quoted || arg.len() == 2 {
                        out.push_str(value);
                    } else {
                        // Inside a quoted argument (`sh -c "… %f"`, a
                        // command line for a shell) it is quoted for a
                        // shell, as GLib does: a name stays a name.
                        out.push('\'');
                        out.push_str(&value.replace('\'', "'\\''"));
                        out.push('\'');
                    }
                }
                // Other codes (and a second file code) are dropped.
                _ => {}
            }
        }
        // A whole-argument code that was dropped leaves no argument.
        if !out.is_empty() || !arg.starts_with('%') || arg.starts_with("%%") {
            args.push(out.into());
        }
    }
    if args.is_empty() {
        return None;
    }
    if let Some(f) = file.filter(|_| !used) {
        args.push(f.into());
    }
    let program = args.remove(0).to_string_lossy().into_owned();
    Some((program, args))
}

/// `file://` and the path, every byte but unreserved ones and `/`
/// percent-encoded.
pub fn file_uri(file: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut s = String::from("file://");
    for &b in file.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            s.push(b as char);
        } else {
            s.push_str(&format!("%{b:02X}"));
        }
    }
    s
}

/// An `Exec=` line split into arguments: double quotes group, and inside
/// them a backslash escapes the next character. Each with whether any of
/// it was quoted.
fn exec_words(exec: &str) -> Vec<(String, bool)> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut in_arg = false;
    let mut was_quoted = false;
    let mut chars = exec.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                in_arg = true;
                was_quoted = true;
            }
            '\\' if quoted => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            c if c.is_whitespace() && !quoted => {
                if in_arg {
                    args.push((std::mem::take(&mut cur), was_quoted));
                    in_arg = false;
                    was_quoted = false;
                }
            }
            c => {
                cur.push(c);
                in_arg = true;
            }
        }
    }
    if in_arg {
        args.push((cur, was_quoted));
    }
    args
}

/// The program and arguments for an `Exec=` line, with field codes
/// (`%f`, `%u`, …) dropped and quoting undone. `None` if empty.
pub fn exec_command(exec: &str) -> Option<(String, Vec<String>)> {
    let (program, args) = expand(exec, None)?;
    let args = args
        .into_iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    Some((program, args))
}

/// The file for an icon name: an absolute path as is, else the biggest
/// match in the hicolor theme or pixmaps.
pub fn find_icon(name: &str) -> Option<PathBuf> {
    let path = Path::new(name);
    if path.is_absolute() {
        return path.is_file().then(|| path.to_path_buf());
    }
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let bases = [
        home.join(".local/share/icons"),
        home.join(".local/share/flatpak/exports/share/icons"),
        PathBuf::from("/var/lib/flatpak/exports/share/icons"),
        PathBuf::from("/usr/share/icons"),
    ];
    const SIZES: &[&str] = &[
        "scalable", "512x512", "256x256", "128x128", "96x96", "64x64", "48x48",
    ];
    let stem = name.trim_end_matches(".png").trim_end_matches(".svg");
    for base in &bases {
        for size in SIZES {
            for ext in ["svg", "png"] {
                let p = base.join(format!("hicolor/{size}/apps/{stem}.{ext}"));
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    ["png", "svg"]
        .iter()
        .map(|ext| PathBuf::from(format!("/usr/share/pixmaps/{stem}.{ext}")))
        .find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write(dir: &Path, name: &str, text: &str) {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join(name), text).unwrap();
    }

    const FIREFOX: &str = "[Desktop Entry]\nType=Application\nName=Firefox\nName[de]=Feuerfuchs\nExec=firefox %u\nIcon=firefox\n\n[Desktop Action new-window]\nName=New Window\nExec=firefox --new-window\n";

    fn named(id: &str) -> App {
        App {
            id: id.into(),
            name: id.into(),
            exec: "x".into(),
            icon: None,
            file: PathBuf::from(format!("/a/{id}")),
            born: SystemTime::now(),
            terminal: false,
            flatpak: None,
            mime: vec![],
        }
    }

    #[test]
    fn first_run_nothing_glows() {
        let d = tempfile::tempdir().unwrap();
        let mut known = Known::load(&d.path().join("known.tsv"));
        let mut apps = vec![named("a"), named("b")];
        known.stamp(&mut apps, SystemTime::now());
        assert!(apps.iter().all(|a| a.born == SystemTime::UNIX_EPOCH));
    }

    #[test]
    fn app_installed_later_is_new_and_updates_are_not() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("known.tsv");
        let mut known = Known::load(&file);
        known.stamp(&mut [named("a")], SystemTime::now());
        known.save().unwrap();
        let mut known = Known::load(&file);
        let now = SystemTime::now();
        // "a" was updated (fresh .desktop file); "b" is newly installed.
        let mut apps = vec![named("a"), named("b")];
        known.stamp(&mut apps, now);
        assert_eq!(apps[0].born, SystemTime::UNIX_EPOCH);
        let b = apps[1].born.duration_since(SystemTime::UNIX_EPOCH).unwrap();
        let n = now.duration_since(SystemTime::UNIX_EPOCH).unwrap();
        assert_eq!(b.as_secs(), n.as_secs());
    }

    #[test]
    fn tryexec_missing_skipped() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        write(
            p,
            "gone.desktop",
            "[Desktop Entry]\nType=Application\nName=Gone\nExec=gone\nTryExec=/nonexistent/gone\n",
        );
        write(
            p,
            "sh.desktop",
            "[Desktop Entry]\nType=Application\nName=Sh\nExec=sh\nTryExec=sh\n",
        );
        let names: Vec<String> = load_apps(&[p.to_path_buf()])
            .into_iter()
            .map(|a| a.name)
            .collect();
        assert_eq!(names, ["Sh"]);
    }

    #[test]
    fn terminal_apps_marked() {
        let d = tempfile::tempdir().unwrap();
        write(
            d.path(),
            "htop.desktop",
            "[Desktop Entry]\nType=Application\nName=htop\nExec=htop\nTerminal=true\n",
        );
        let apps = load_apps(&[d.path().to_path_buf()]);
        // Kept only where there's a terminal to run it in.
        if in_path(TERMINAL) {
            assert!(apps[0].terminal);
        } else {
            assert!(apps.is_empty());
        }
    }

    #[test]
    fn parses_name_exec_icon() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "firefox.desktop", FIREFOX);
        let apps = load_apps(&[d.path().to_path_buf()]);
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].id, "firefox.desktop");
        assert_eq!(apps[0].name, "Firefox");
        assert_eq!(apps[0].exec, "firefox %u");
        assert_eq!(apps[0].icon.as_deref(), Some("firefox"));
        assert_eq!(apps[0].file, d.path().join("firefox.desktop"));
    }

    #[test]
    fn skips_nodisplay_hidden_and_non_apps() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        write(
            p,
            "a.desktop",
            "[Desktop Entry]\nType=Application\nName=A\nExec=a\nNoDisplay=true\n",
        );
        write(
            p,
            "b.desktop",
            "[Desktop Entry]\nType=Application\nName=B\nExec=b\nHidden=true\n",
        );
        write(
            p,
            "c.desktop",
            "[Desktop Entry]\nType=Link\nName=C\nURL=x\n",
        );
        write(
            p,
            "d.desktop",
            "[Desktop Entry]\nType=Application\nName=D\n",
        );
        write(
            p,
            "e.desktop",
            "[Desktop Entry]\nType=Application\nName=E\nExec=e\n",
        );
        write(
            p,
            "notes.txt",
            "[Desktop Entry]\nType=Application\nName=F\nExec=f\n",
        );
        let names: Vec<String> = load_apps(&[p.to_path_buf()])
            .into_iter()
            .map(|a| a.name)
            .collect();
        assert_eq!(names, ["E"]);
    }

    #[test]
    fn user_dir_wins_duplicate_id() {
        let user = tempfile::tempdir().unwrap();
        let sys = tempfile::tempdir().unwrap();
        write(
            user.path(),
            "x.desktop",
            "[Desktop Entry]\nType=Application\nName=Mine\nExec=x\n",
        );
        write(
            sys.path(),
            "x.desktop",
            "[Desktop Entry]\nType=Application\nName=System\nExec=x\n",
        );
        let apps = load_apps(&[user.path().to_path_buf(), sys.path().to_path_buf()]);
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].name, "Mine");
    }

    #[test]
    fn user_hidden_entry_hides_system_one() {
        let user = tempfile::tempdir().unwrap();
        let sys = tempfile::tempdir().unwrap();
        write(
            user.path(),
            "x.desktop",
            "[Desktop Entry]\nType=Application\nName=X\nExec=x\nHidden=true\n",
        );
        write(
            sys.path(),
            "x.desktop",
            "[Desktop Entry]\nType=Application\nName=X\nExec=x\n",
        );
        assert!(load_apps(&[user.path().to_path_buf(), sys.path().to_path_buf()]).is_empty());
    }

    #[test]
    fn ignores_action_groups() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "f.desktop", FIREFOX);
        assert_eq!(load_apps(&[d.path().to_path_buf()])[0].exec, "firefox %u");
    }

    #[test]
    fn sorted_by_name_ignoring_case() {
        let d = tempfile::tempdir().unwrap();
        write(
            d.path(),
            "1.desktop",
            "[Desktop Entry]\nType=Application\nName=zed\nExec=z\n",
        );
        write(
            d.path(),
            "2.desktop",
            "[Desktop Entry]\nType=Application\nName=Alpha\nExec=a\n",
        );
        write(
            d.path(),
            "3.desktop",
            "[Desktop Entry]\nType=Application\nName=beta\nExec=b\n",
        );
        let names: Vec<String> = load_apps(&[d.path().to_path_buf()])
            .into_iter()
            .map(|a| a.name)
            .collect();
        assert_eq!(names, ["Alpha", "beta", "zed"]);
    }

    #[test]
    fn subfolder_ids_use_dashes() {
        let d = tempfile::tempdir().unwrap();
        write(
            &d.path().join("kde"),
            "app.desktop",
            "[Desktop Entry]\nType=Application\nName=K\nExec=k\n",
        );
        assert_eq!(
            load_apps(&[d.path().to_path_buf()])[0].id,
            "kde-app.desktop"
        );
    }

    #[test]
    fn exec_strips_field_codes() {
        assert_eq!(exec_command("firefox %u"), Some(("firefox".into(), vec![])));
        assert_eq!(
            exec_command("sh -c \"echo %%\""),
            Some(("sh".into(), vec!["-c".into(), "echo %".into()]))
        );
        assert_eq!(
            exec_command("\"/opt/My App/run\" --x %F"),
            Some(("/opt/My App/run".into(), vec!["--x".into()]))
        );
        assert_eq!(
            exec_command(r#"sh -c "say \"hi\"""#),
            Some(("sh".into(), vec!["-c".into(), "say \"hi\"".into()]))
        );
        assert_eq!(exec_command("  %U "), None);
    }

    #[test]
    fn exec_command_drops_codes_inside_an_argument() {
        assert_eq!(
            exec_command("app --file=%f --icon=%i 100%%"),
            Some((
                "app".into(),
                vec!["--file=".into(), "--icon=".into(), "100%".into()]
            ))
        );
    }

    #[test]
    fn desktop_escapes_are_undone() {
        let d = tempfile::tempdir().unwrap();
        write(
            d.path(),
            "a.desktop",
            "[Desktop Entry]\nType=Application\nName=My\\sApp\nExec=\"/opt/My\\sApp/run\" \"a\\\\\\\\b\"\n",
        );
        let app = &load_apps(&[d.path().to_path_buf()])[0];
        assert_eq!(app.name, "My App");
        assert_eq!(
            exec_command(&app.exec),
            Some(("/opt/My App/run".into(), vec!["a\\b".into()]))
        );
    }

    #[test]
    fn invalid_utf8_skipped() {
        let d = tempfile::tempdir().unwrap();
        fs::write(
            d.path().join("bad.desktop"),
            b"[Desktop Entry]\nName=\xff\nExec=x\nType=Application\n",
        )
        .unwrap();
        assert!(load_apps(&[d.path().to_path_buf()]).is_empty());
    }

    #[test]
    fn only_show_in_other_desktop_skipped() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        write(
            p,
            "kde.desktop",
            "[Desktop Entry]\nType=Application\nName=K\nExec=k\nOnlyShowIn=KDE;\n",
        );
        write(
            p,
            "ours.desktop",
            "[Desktop Entry]\nType=Application\nName=O\nExec=o\nOnlyShowIn=KDE;meniscus;\n",
        );
        write(
            p,
            "not.desktop",
            "[Desktop Entry]\nType=Application\nName=N\nExec=n\nNotShowIn=meniscus;\n",
        );
        let names: Vec<String> = load_apps(&[p.to_path_buf()])
            .into_iter()
            .map(|a| a.name)
            .collect();
        assert_eq!(names, ["O"]);
    }

    #[test]
    fn absolute_icon_path_kept() {
        let d = tempfile::tempdir().unwrap();
        let icon = d.path().join("i.png");
        fs::write(&icon, "").unwrap();
        assert_eq!(find_icon(icon.to_str().unwrap()), Some(icon));
        assert_eq!(find_icon("/nope/missing.png"), None);
    }

    #[test]
    fn parses_mime_types() {
        let d = tempfile::tempdir().unwrap();
        write(
            d.path(),
            "eog.desktop",
            "[Desktop Entry]\nType=Application\nName=Image Viewer\nExec=eog %U\nMimeType=image/png;image/jpeg;;\n",
        );
        let apps = load_apps(&[d.path().to_path_buf()]);
        assert_eq!(apps[0].mime, ["image/png", "image/jpeg"]);
    }

    #[test]
    fn exec_with_fills_field_codes() {
        let f = Path::new("/h/My Photos/a b.png");
        assert_eq!(
            exec_with("eog %U", f),
            Some(("eog".into(), vec!["file:///h/My%20Photos/a%20b.png".into()]))
        );
        assert_eq!(
            exec_with("gimp --new %f %i", f),
            Some((
                "gimp".into(),
                vec!["--new".into(), "/h/My Photos/a b.png".into()]
            ))
        );
        assert_eq!(
            exec_with("\"/opt/x y/run\" --file=%f", f),
            Some((
                "/opt/x y/run".into(),
                vec!["--file=/h/My Photos/a b.png".into()]
            ))
        );
        // Only one file: the second code is dropped.
        assert_eq!(
            exec_with("cmp %f %f", f),
            Some(("cmp".into(), vec!["/h/My Photos/a b.png".into()]))
        );
    }

    #[test]
    fn exec_with_appends_when_no_code() {
        assert_eq!(
            exec_with("mousepad", Path::new("/h/a.txt")),
            Some(("mousepad".into(), vec!["/h/a.txt".into()]))
        );
        assert_eq!(exec_with("", Path::new("/h/a.txt")), None);
    }

    #[test]
    fn exec_with_keeps_odd_names_whole() {
        let f = Path::new("/h/$(rm -rf ~); \"x\" %f\n.txt");
        let (p, args) = exec_with("ed %f", f).unwrap();
        assert_eq!(p, "ed");
        assert_eq!(args, ["/h/$(rm -rf ~); \"x\" %f\n.txt"]);
        let (_, args) = exec_with("ed %u", f).unwrap();
        assert_eq!(
            args,
            ["file:///h/%24%28rm%20-rf%20~%29%3B%20%22x%22%20%25f%0A.txt"]
        );
    }

    #[test]
    fn exec_with_passes_a_non_utf8_name_as_it_is() {
        use std::os::unix::ffi::OsStrExt;
        let f = Path::new(std::ffi::OsStr::from_bytes(b"/h/caf\xe9.txt"));
        assert_eq!(exec_with("ed %f", f), Some(("ed".into(), vec![f.into()])));
        assert_eq!(exec_with("ed", f), Some(("ed".into(), vec![f.into()])));
    }

    #[test]
    fn exec_with_quotes_a_name_inside_a_longer_argument() {
        // `sh -c "… %f"`: the name must stay a name to the shell.
        let f = Path::new("/h/a$(touch x)'b.txt");
        let (p, args) = exec_with("sh -c \"cd /opt && ./run %f\"", f).unwrap();
        assert_eq!(p, "sh");
        assert_eq!(args, ["-c", "cd /opt && ./run '/h/a$(touch x)'\\''b.txt'"]);
    }
}
