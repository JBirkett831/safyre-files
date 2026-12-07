//! Installing and uninstalling apps (spec §6).
//!
//! - AppImage: copied into Safyre's own folder, made executable, given a
//!   `.desktop` entry and icon. Nothing system-wide changes.
//! - `.flatpakref`: `flatpak install --user`.
//! - `.rpm`: `pkexec dnf install` (asks for the password).
//!
//! What Safyre installed is written down ([`Ledger`]); Uninstall is offered
//! only for what is safe to remove alone ([`removal`]).

pub mod appimage;
pub mod flatpak;
pub mod rpm;
pub mod run;

use std::path::{Path, PathBuf};

use crate::model::apps::App;
pub use run::{Cmd, Finished, Runner, SystemRunner};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    AppImage,
    FlatpakRef,
    Rpm,
}

impl Kind {
    fn word(self) -> &'static str {
        match self {
            Kind::AppImage => "appimage",
            Kind::FlatpakRef => "flatpak",
            Kind::Rpm => "rpm",
        }
    }

    fn from_word(w: &str) -> Option<Kind> {
        [Kind::AppImage, Kind::FlatpakRef, Kind::Rpm]
            .into_iter()
            .find(|k| k.word() == w)
    }

    /// Whether `key` is a well-formed key for this kind.
    fn valid_key(self, key: &str) -> bool {
        match self {
            Kind::AppImage => appimage::valid_slug(key),
            Kind::FlatpakRef => flatpak::valid_app_id(key),
            Kind::Rpm => rpm::valid_name(key),
        }
    }
}

/// The installer kind of a file, by its name (any case). Source RPMs are
/// not apps.
pub fn kind_of(p: &Path) -> Option<Kind> {
    let name = p.file_name()?.to_string_lossy().to_lowercase();
    if name.ends_with(".appimage") {
        Some(Kind::AppImage)
    } else if name.ends_with(".flatpakref") {
        Some(Kind::FlatpakRef)
    } else if name.ends_with(".rpm") && !name.ends_with(".src.rpm") {
        Some(Kind::Rpm)
    } else {
        None
    }
}

/// Every folder installing touches, so tests can point them elsewhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    /// The user's `.desktop` entries (`~/.local/share/applications`).
    pub applications: PathBuf,
    /// Where installed AppImages live (with `icons/`).
    pub appimages: PathBuf,
    /// The user's Flatpak apps' `.desktop` entries.
    pub flatpak_exports: PathBuf,
    /// Safyre Files' config (`installed.tsv`, `settings`).
    pub config: PathBuf,
    /// The real `~/Applications`, where installers are kept.
    pub installers: PathBuf,
}

impl Paths {
    /// Everything under `home` (tests use a temporary one).
    pub fn for_home(home: &Path) -> Paths {
        Paths::under(home, &home.join(".local/share"), &home.join(".config"))
    }

    /// The real places: `$XDG_DATA_HOME`, `$XDG_CONFIG_HOME`.
    pub fn from_env(home: &Path) -> Paths {
        let var = |name: &str, default: PathBuf| {
            std::env::var_os(name)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .unwrap_or(default)
        };
        Paths::under(
            home,
            &var("XDG_DATA_HOME", home.join(".local/share")),
            &var("XDG_CONFIG_HOME", home.join(".config")),
        )
    }

    fn under(home: &Path, data: &Path, config: &Path) -> Paths {
        Paths {
            applications: data.join("applications"),
            appimages: data.join("safyre-files/appimages"),
            flatpak_exports: data.join("flatpak/exports/share/applications"),
            config: config.join("safyre-files"),
            installers: home.join("Applications"),
        }
    }

    pub fn ledger(&self) -> PathBuf {
        self.config.join("installed.tsv")
    }

    pub fn settings(&self) -> PathBuf {
        self.config.join("settings")
    }
}

/// Something Safyre installed (or, for a user Flatpak, may remove).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub kind: Kind,
    /// AppImage: its name in Safyre's folder; Flatpak: the app id; RPM: the
    /// package name.
    pub key: String,
    /// Its `.desktop` ids.
    pub desktops: Vec<String>,
    /// The installer it came from (empty if none).
    pub from: PathBuf,
    /// RPM: the transaction that installed it (`%{INSTALLTID}`); it must
    /// still be that one to be uninstalled from here.
    pub tid: String,
}

/// A desktop file id Safyre will write down: plain characters only.
pub fn valid_desktop_id(id: &str) -> bool {
    id.len() <= 255
        && id.ends_with(".desktop")
        && !id.starts_with('-')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-+".contains(c))
}

fn escape(s: &str) -> String {
    let mut o = String::new();
    for c in s.chars() {
        match c {
            '\\' => o.push_str("\\\\"),
            '\t' => o.push_str("\\t"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            c => o.push(c),
        }
    }
    o
}

fn unescape(s: &str) -> String {
    let mut o = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('t') => o.push('\t'),
                Some('n') => o.push('\n'),
                Some('r') => o.push('\r'),
                Some(c) => o.push(c),
                None => {}
            }
        } else {
            o.push(c);
        }
    }
    o
}

/// What Safyre installed: `~/.config/safyre-files/installed.tsv`, one line
/// each: kind, key, desktop ids (`;`), RPM install transaction, installer
/// path (escaped).
#[derive(Debug, Clone)]
pub struct Ledger {
    file: PathBuf,
    pub records: Vec<Record>,
}

impl Ledger {
    pub fn load(file: &Path) -> Ledger {
        let mut l = Ledger {
            file: file.to_path_buf(),
            records: Vec::new(),
        };
        let Ok(text) = std::fs::read_to_string(file) else {
            return l;
        };
        for line in text.lines() {
            let f: Vec<&str> = line.splitn(5, '\t').collect();
            let [kind, key, desktops, tid, from] = f[..] else {
                continue;
            };
            if !tid.chars().all(|c| c.is_ascii_digit()) {
                continue;
            }
            let Some(kind) = Kind::from_word(kind) else {
                continue;
            };
            if !kind.valid_key(key) {
                continue;
            }
            let desktops: Vec<String> = desktops
                .split(';')
                .filter(|d| valid_desktop_id(d))
                .map(String::from)
                .collect();
            l.add(Record {
                kind,
                key: key.to_string(),
                desktops,
                from: PathBuf::from(unescape(from)),
                tid: tid.to_string(),
            });
        }
        l
    }

    /// Read the file again (another window may have changed it).
    pub fn reload(&mut self) {
        *self = Ledger::load(&self.file.clone());
    }

    pub fn save(&self) -> std::io::Result<()> {
        let mut text = String::new();
        for r in &self.records {
            text.push_str(&format!(
                "{}\t{}\t{}\t{}\t{}\n",
                r.kind.word(),
                r.key,
                r.desktops.join(";"),
                r.tid,
                escape(&r.from.to_string_lossy())
            ));
        }
        write_atomic(&self.file, &text)
    }

    /// Add (or replace the one with the same kind and key).
    pub fn add(&mut self, r: Record) {
        if !r.kind.valid_key(&r.key) {
            return;
        }
        self.remove(r.kind, &r.key);
        self.records.push(r);
    }

    pub fn remove(&mut self, kind: Kind, key: &str) {
        self.records.retain(|r| !(r.kind == kind && r.key == key));
    }

    /// The record that owns this desktop id.
    pub fn by_desktop(&self, id: &str) -> Option<&Record> {
        self.records
            .iter()
            .find(|r| r.desktops.iter().any(|d| d == id))
    }

    /// Whether the installer at `p` was installed by Safyre.
    pub fn installed_from(&self, p: &Path) -> bool {
        self.records.iter().any(|r| r.from == p)
    }
}

/// Remembered answers: `~/.config/safyre-files/settings` (`key=value`).
#[derive(Debug, Clone)]
pub struct Settings {
    file: PathBuf,
    /// Throw the installer away after installing (None: not asked yet).
    pub remove_installers: Option<bool>,
}

impl Settings {
    pub fn load(file: &Path) -> Settings {
        let mut s = Settings {
            file: file.to_path_buf(),
            remove_installers: None,
        };
        if let Ok(text) = std::fs::read_to_string(file) {
            for line in text.lines() {
                match line.trim() {
                    "remove-installers=yes" => s.remove_installers = Some(true),
                    "remove-installers=no" => s.remove_installers = Some(false),
                    _ => {}
                }
            }
        }
        s
    }

    pub fn save(&self) -> std::io::Result<()> {
        let mut text = String::new();
        if let Some(r) = self.remove_installers {
            text.push_str(if r {
                "remove-installers=yes\n"
            } else {
                "remove-installers=no\n"
            });
        }
        write_atomic(&self.file, &text)
    }
}

/// A name no other process (another window) picks at the same moment:
/// the process id and a number that differs on each call.
pub fn unique() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos();
    format!(
        "{}-{:x}{:x}",
        std::process::id(),
        nanos,
        N.fetch_add(1, Ordering::Relaxed)
    )
}

/// Write `file` whole or not at all, through a temporary file of this
/// process's own (two windows never share one).
pub fn write_atomic(file: &Path, text: &str) -> std::io::Result<()> {
    let dir = file.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let tmp = dir.join(format!(".{name}.{}.tmp", unique()));
    let written = std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, file));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// Packages that are Safyre itself: never removed from here.
const OURS: &[&str] = &["safyre", "meniscus"];

/// What Uninstall may do with an app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Removal {
    Remove(Record),
    /// Anything else: "Part of the system".
    System,
}

/// Whether an app may be uninstalled from Safyre Files, and how: AppImages
/// and RPMs / Flatpaks Safyre installed, and the user's own Flatpaks.
/// Everything else is part of the system.
pub fn removal(app: &App, ledger: &Ledger, paths: &Paths) -> Removal {
    if let Some(r) = ledger.by_desktop(&app.id) {
        let ours = OURS.iter().any(|o| r.key.starts_with(o));
        // The entry shown must be the one that was installed: an AppImage's
        // own entry, a Flatpak's export, an RPM's system file.
        let shown_is_it = match r.kind {
            Kind::AppImage => app.file.parent() == Some(&*paths.applications),
            Kind::FlatpakRef => app.file.starts_with(&paths.flatpak_exports),
            // Without its install transaction it can't be checked later.
            Kind::Rpm => app.file.starts_with("/usr/share/applications") && !r.tid.is_empty(),
        };
        if !ours && shown_is_it {
            return Removal::Remove(r.clone());
        }
        return Removal::System;
    }
    if app.file.parent() == Some(&*paths.flatpak_exports) {
        let id = app
            .flatpak
            .clone()
            .unwrap_or_else(|| app.id.trim_end_matches(".desktop").to_string());
        if flatpak::valid_app_id(&id) {
            return Removal::Remove(Record {
                tid: String::new(),
                kind: Kind::FlatpakRef,
                key: id,
                desktops: vec![app.id.clone()],
                from: PathBuf::new(),
            });
        }
    }
    Removal::System
}

/// What an install did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    /// What to write down (None: it was already on the computer, e.g. an
    /// RPM that was only upgraded — not Safyre's to remove).
    pub record: Option<Record>,
    /// Its `.desktop` ids (they glow in Applications).
    pub desktops: Vec<String>,
}

/// Install the installer at `file`. `progress` gets 0..=1 (or nothing).
pub fn install(
    kind: Kind,
    file: &Path,
    paths: &Paths,
    runner: &dyn Runner,
    progress: &mut dyn FnMut(f32),
) -> Result<Installed, String> {
    let file = std::fs::canonicalize(file).map_err(|_| "The installer is gone".to_string())?;
    if !std::fs::metadata(&file).is_ok_and(|m| m.is_file()) {
        return Err("That isn't an installer".into());
    }
    match kind {
        Kind::AppImage => appimage::install(&file, paths, runner, progress),
        Kind::FlatpakRef => flatpak::install(&file, paths, runner, progress),
        Kind::Rpm => rpm::install(&file, runner, progress),
    }
}

/// Uninstall what `record` says.
pub fn uninstall(
    record: &Record,
    paths: &Paths,
    runner: &dyn Runner,
    progress: &mut dyn FnMut(f32),
) -> Result<(), String> {
    if !record.kind.valid_key(&record.key) || OURS.iter().any(|o| record.key.starts_with(o)) {
        return Err("Part of the system".into());
    }
    match record.kind {
        Kind::AppImage => appimage::uninstall(&record.key, paths),
        Kind::FlatpakRef => flatpak::uninstall(&record.key, runner, progress),
        Kind::Rpm => rpm::uninstall(&record.key, &record.tid, runner, progress),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    #[test]
    fn installer_kinds_by_extension() {
        assert_eq!(
            kind_of(Path::new("/d/Krita-5.2.AppImage")),
            Some(Kind::AppImage)
        );
        assert_eq!(kind_of(Path::new("x.appimage")), Some(Kind::AppImage));
        assert_eq!(kind_of(Path::new("a.flatpakref")), Some(Kind::FlatpakRef));
        assert_eq!(kind_of(Path::new("a b.RPM")), Some(Kind::Rpm));
        assert_eq!(kind_of(Path::new("a.src.rpm")), None);
        assert_eq!(kind_of(Path::new("a.flatpak")), None);
        assert_eq!(kind_of(Path::new("rpm")), None);
        assert_eq!(kind_of(Path::new("/")), None);
    }

    fn rec(kind: Kind, key: &str, desk: &[&str], from: &str) -> Record {
        Record {
            kind,
            key: key.into(),
            desktops: desk.iter().map(|s| s.to_string()).collect(),
            from: from.into(),
            // RPMs Safyre installed carry their install transaction.
            tid: if kind == Kind::Rpm {
                "1765100000".into()
            } else {
                String::new()
            },
        }
    }

    #[test]
    fn rpm_without_its_install_transaction_is_not_removable() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::for_home(d.path());
        let mut l = Ledger::load(&paths.ledger());
        let mut r = rec(Kind::Rpm, "tree", &["tree.desktop"], "");
        r.tid = String::new();
        l.add(r);
        let tree = app_at(Path::new("/usr/share/applications/tree.desktop"), None);
        assert_eq!(removal(&tree, &l, &paths), Removal::System);
        // A transaction id that isn't a number: the line is skipped.
        std::fs::write(paths.ledger(), "rpm\ttree\ttree.desktop\t12x\t\n").ok();
        std::fs::create_dir_all(&paths.config).unwrap();
        std::fs::write(paths.ledger(), "rpm\ttree\ttree.desktop\t12x\t\n").unwrap();
        assert!(Ledger::load(&paths.ledger()).records.is_empty());
    }

    #[test]
    fn saving_uses_a_temporary_file_of_its_own() {
        assert_ne!(unique(), unique());
        assert!(unique().starts_with(&format!("{}-", std::process::id())));
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("cfg/installed.tsv");
        // Another window's temporary file is left alone.
        std::fs::create_dir_all(d.path().join("cfg")).unwrap();
        let theirs = d.path().join("cfg/installed.tsv.tmp");
        std::fs::write(&theirs, "theirs").unwrap();
        let mut l = Ledger::load(&f);
        l.add(rec(Kind::Rpm, "tree", &[], ""));
        l.save().unwrap();
        assert_eq!(std::fs::read_to_string(&theirs).unwrap(), "theirs");
        let left: Vec<_> = std::fs::read_dir(d.path().join("cfg"))
            .unwrap()
            .flatten()
            .collect();
        assert_eq!(left.len(), 2, "the file and theirs, no leftovers");
        assert_eq!(Ledger::load(&f).records[0].tid, "1765100000");
    }

    #[test]
    fn ledger_round_trips_odd_paths() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("cfg/installed.tsv");
        let mut l = Ledger::load(&f);
        l.add(rec(
            Kind::AppImage,
            "krita-5",
            &["safyre-appimage-krita-5.desktop"],
            "/h/Down loads/a\tb\nc\\d \"e\" $f.AppImage",
        ));
        l.add(rec(Kind::Rpm, "tree", &[], ""));
        l.add(rec(
            Kind::FlatpakRef,
            "org.gimp.GIMP",
            &["org.gimp.GIMP.desktop"],
            "/x",
        ));
        l.save().unwrap();
        let back = Ledger::load(&f);
        assert_eq!(back.records, l.records);
        assert!(back.installed_from(Path::new("/x")));
        assert_eq!(
            back.by_desktop("org.gimp.GIMP.desktop")
                .map(|r| r.key.as_str()),
            Some("org.gimp.GIMP")
        );
        // Same kind and key: replaced, not doubled.
        let mut l = back;
        l.add(rec(Kind::Rpm, "tree", &["tree.desktop"], ""));
        assert_eq!(l.records.len(), 3);
    }

    #[test]
    fn ledger_ignores_corrupt_lines() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("installed.tsv");
        std::fs::write(
            &f,
            "rpm\t-rf\t\t\t\nrpm\tbad name\t\t\t\nnope\tx\t\t\t\nrpm\ttree\n\
             flatpak\torg.a.B\tevil;../../x.desktop;org.a.B.desktop\t\t/f\n\
             appimage\t../x\t\t\t\nrpm\ttree\ttree.desktop\t1765100000\t\n",
        )
        .unwrap();
        let l = Ledger::load(&f);
        assert_eq!(
            l.records,
            [
                rec(Kind::FlatpakRef, "org.a.B", &["org.a.B.desktop"], "/f"),
                rec(Kind::Rpm, "tree", &["tree.desktop"], "")
            ]
        );
        std::fs::write(&f, b"\xff\xfe\x00").unwrap();
        assert!(Ledger::load(&f).records.is_empty());
    }

    #[test]
    fn settings_remember_the_answer() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("cfg/settings");
        let mut s = Settings::load(&f);
        assert_eq!(s.remove_installers, None);
        s.remove_installers = Some(false);
        s.save().unwrap();
        assert_eq!(Settings::load(&f).remove_installers, Some(false));
        s.remove_installers = Some(true);
        s.save().unwrap();
        assert_eq!(Settings::load(&f).remove_installers, Some(true));
        std::fs::write(&f, "garbage\nremove-installers=maybe\n").unwrap();
        assert_eq!(Settings::load(&f).remove_installers, None);
    }

    fn app_at(file: &Path, flatpak: Option<&str>) -> App {
        App {
            id: file.file_name().unwrap().to_string_lossy().into_owned(),
            name: "x".into(),
            exec: "x".into(),
            icon: None,
            file: file.to_path_buf(),
            born: SystemTime::UNIX_EPOCH,
            terminal: false,
            flatpak: flatpak.map(String::from),
            mime: vec![],
        }
    }

    #[test]
    fn only_safe_things_are_removable() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::for_home(d.path());
        let mut l = Ledger::load(&paths.ledger());
        l.add(rec(Kind::Rpm, "tree", &["tree.desktop"], "/h/tree.rpm"));
        l.add(rec(
            Kind::AppImage,
            "krita",
            &["safyre-appimage-krita.desktop"],
            "/h/k.AppImage",
        ));
        l.add(rec(
            Kind::Rpm,
            "safyre-files",
            &["safyre-files.desktop"],
            "",
        ));
        // A system app.
        let firefox = app_at(Path::new("/usr/share/applications/firefox.desktop"), None);
        assert_eq!(removal(&firefox, &l, &paths), Removal::System);
        // Safyre's own, even if somehow written down.
        let ours = app_at(
            Path::new("/usr/share/applications/safyre-files.desktop"),
            None,
        );
        assert_eq!(removal(&ours, &l, &paths), Removal::System);
        // A system-wide Flatpak.
        let sys_fp = app_at(
            Path::new("/var/lib/flatpak/exports/share/applications/org.a.B.desktop"),
            Some("org.a.B"),
        );
        assert_eq!(removal(&sys_fp, &l, &paths), Removal::System);
        // The user's own Flatpak.
        let user_fp = app_at(
            &paths.flatpak_exports.join("org.a.B.desktop"),
            Some("org.a.B"),
        );
        let Removal::Remove(r) = removal(&user_fp, &l, &paths) else {
            panic!("user flatpak is removable");
        };
        assert_eq!((r.kind, r.key.as_str()), (Kind::FlatpakRef, "org.a.B"));
        // A user Flatpak export with a bad id: no.
        let odd = app_at(&paths.flatpak_exports.join("-rf.desktop"), Some("-rf"));
        assert_eq!(removal(&odd, &l, &paths), Removal::System);
        // What Safyre installed.
        let tree = app_at(Path::new("/usr/share/applications/tree.desktop"), None);
        assert!(matches!(removal(&tree, &l, &paths), Removal::Remove(r) if r.key == "tree"));
        let krita = app_at(
            &paths.applications.join("safyre-appimage-krita.desktop"),
            None,
        );
        assert!(matches!(removal(&krita, &l, &paths), Removal::Remove(r) if r.key == "krita"));
        // The same id shown from somewhere else (the user's own copy of a
        // recorded RPM's entry): not removable from here.
        let tree_mine = app_at(&paths.applications.join("tree.desktop"), None);
        assert_eq!(removal(&tree_mine, &l, &paths), Removal::System);
    }
}
