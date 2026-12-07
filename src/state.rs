//! What the app is showing and what clicks do. No drawing here.

use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use crate::model::{
    apps::{App, TERMINAL, exec_command},
    glow::{folder_glow, glow},
    place::{Location, Place},
    recent,
    seen::Seen,
    tree::{Kind, list_dir, peek_names},
};

/// How long zooming in or out takes.
pub const ZOOM_TIME: Duration = Duration::from_millis(420);

/// Even when nothing changed on disk, list again this often: glow fades
/// with time.
pub const RELIST_ANYWAY: Duration = Duration::from_secs(60);

/// The zoom under way after going in or out.
#[derive(Debug, Clone, Copy)]
pub struct Zoom {
    pub inward: bool,
    pub started: SystemTime,
}

/// One thing shown: a folder drop or a file bead.
#[derive(Debug, Clone, PartialEq)]
pub struct Shown {
    pub name: String,
    /// The file or folder on disk, if it is one.
    pub path: Option<PathBuf>,
    pub glow: f32,
    /// Folders: the first few names inside (or a Recent item's trail).
    pub peek: Vec<String>,
    /// Folders: where clicking it goes.
    pub place: Option<Place>,
    /// Apps: index into the app list.
    pub app: Option<usize>,
}

#[derive(Debug, Clone, Default)]
pub struct Contents {
    pub folders: Vec<Shown>,
    pub files: Vec<Shown>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    Enter(usize),
    Ring(usize),
    Up,
    Open(usize),
    Scroll(f32),
    ToggleHidden,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    None,
    Redraw,
    Spawn(String, Vec<String>),
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Names shown in a folder drop.
const PEEK: usize = 4;

struct Cached {
    place: Place,
    hidden: bool,
    contents: Contents,
    /// The listed folder's modification time, to notice changes.
    mtime: Option<SystemTime>,
    listed: SystemTime,
}

pub struct State {
    pub location: Location,
    pub show_hidden: bool,
    pub scroll: f32,
    pub zoom: Option<Zoom>,
    pub seen: Seen,
    pub home: PathBuf,
    pub apps: Vec<App>,
    cache: Option<Cached>,
    /// The disk may have changed: check before using the cache.
    stale: bool,
    /// How many times a place was listed (for tests).
    pub(crate) lists: usize,
}

impl State {
    /// Start at Home, or in `start` (shown with rings back to Home when it
    /// is inside Home).
    pub fn new(start: Option<PathBuf>, home: PathBuf, seen: Seen, apps: Vec<App>) -> State {
        let mut location = Location::home();
        if let Some(start) = start.filter(|s| s != &home) {
            match start.strip_prefix(&home) {
                Ok(rel) => {
                    let mut p = home.clone();
                    for part in rel.components() {
                        p.push(part);
                        location.enter(Place::Folder(p.clone()));
                    }
                }
                Err(_) => location.enter(Place::Folder(start)),
            }
        }
        State {
            location,
            show_hidden: false,
            scroll: 0.0,
            zoom: None,
            seen,
            home,
            apps,
            cache: None,
            stale: false,
            lists: 0,
        }
    }

    /// Forget the listing so the next frame reads the folder again.
    pub fn refresh(&mut self) {
        self.stale = true;
    }

    /// The modification time of the folder a place lists, if it is one.
    fn mtime(&self, place: &Place) -> Option<SystemTime> {
        let dir = match place {
            Place::Home => &self.home,
            Place::Folder(p) => p,
            Place::Recent | Place::Applications => return None,
        };
        std::fs::metadata(dir).and_then(|m| m.modified()).ok()
    }

    pub fn contents(&mut self, now: SystemTime) -> &Contents {
        let place = self.location.current().clone();
        let mtime = self.mtime(&place);
        let usable = self.cache.as_ref().is_some_and(|c| {
            c.place == place
                && c.hidden == self.show_hidden
                && (!self.stale
                    || (c.mtime == mtime
                        && now.duration_since(c.listed).unwrap_or_default() < RELIST_ANYWAY))
        });
        self.stale = false;
        if !usable {
            let contents = self.list(&place, now);
            self.lists += 1;
            self.cache = Some(Cached {
                place,
                hidden: self.show_hidden,
                contents,
                mtime,
                listed: now,
            });
        }
        &self.cache.as_ref().expect("just filled").contents
    }

    fn list(&self, place: &Place, now: SystemTime) -> Contents {
        match place {
            Place::Home => {
                let mut c = self.list_folder(&self.home, now);
                let downloads = self.home.join("Downloads");
                c.folders.retain(|f| f.path.as_deref() != Some(&*downloads));
                let mut special = vec![self.recent_drop(now)];
                if downloads.is_dir() {
                    special.push(self.folder_shown("Downloads".into(), downloads, now));
                }
                special.push(self.apps_drop(now));
                special.append(&mut c.folders);
                c.folders = special;
                c
            }
            Place::Folder(dir) => self.list_folder(dir, now),
            Place::Recent => {
                let mut c = Contents::default();
                for item in recent::scan(&self.home, now) {
                    let shown = Shown {
                        name: file_name(&item.path),
                        glow: glow(item.when, self.seen.get(&item.path), now),
                        peek: vec![item.trail.clone()],
                        place: (item.kind == Kind::Folder)
                            .then(|| Place::Folder(item.path.clone())),
                        path: Some(item.path),
                        app: None,
                    };
                    match item.kind {
                        Kind::Folder => c.folders.push(shown),
                        Kind::File => c.files.push(shown),
                    }
                }
                c
            }
            Place::Applications => Contents {
                files: self
                    .apps
                    .iter()
                    .enumerate()
                    .map(|(i, a)| Shown {
                        name: a.name.clone(),
                        path: None,
                        glow: glow(a.born, self.seen.get(&a.file), now),
                        peek: vec![],
                        place: None,
                        app: Some(i),
                    })
                    .collect(),
                ..Contents::default()
            },
        }
    }

    fn list_folder(&self, dir: &Path, now: SystemTime) -> Contents {
        let Ok(entries) = list_dir(dir, self.show_hidden) else {
            return Contents {
                error: Some("Can't open this folder".into()),
                ..Contents::default()
            };
        };
        let mut c = Contents::default();
        for e in entries {
            match e.kind {
                Kind::Folder => c.folders.push(self.folder_shown(e.name, e.path, now)),
                Kind::File => c.files.push(Shown {
                    glow: glow(e.born, self.seen.get(&e.path), now),
                    name: e.name,
                    path: Some(e.path),
                    peek: vec![],
                    place: None,
                    app: None,
                }),
            }
        }
        c
    }

    fn folder_shown(&self, name: String, path: PathBuf, now: SystemTime) -> Shown {
        let own = std::fs::metadata(&path)
            .map(|m| glow(crate::model::tree::born(&m), self.seen.get(&path), now))
            .unwrap_or(0.0);
        let peek = peek_names(&path, self.show_hidden, PEEK);
        Shown {
            name,
            glow: own.max(folder_glow(&path, &self.seen, now)),
            peek,
            place: Some(Place::Folder(path.clone())),
            path: Some(path),
            app: None,
        }
    }

    fn recent_drop(&self, now: SystemTime) -> Shown {
        let items = recent::scan(&self.home, now);
        let newest = items
            .iter()
            .map(|i| glow(i.when, self.seen.get(&i.path), now))
            .fold(0.0, f32::max);
        Shown {
            name: "Recent".into(),
            path: None,
            glow: newest * 0.5,
            peek: items
                .iter()
                .take(PEEK)
                .map(|i| file_name(&i.path))
                .collect(),
            place: Some(Place::Recent),
            app: None,
        }
    }

    fn apps_drop(&self, now: SystemTime) -> Shown {
        let newest = self
            .apps
            .iter()
            .map(|a| glow(a.born, self.seen.get(&a.file), now))
            .fold(0.0, f32::max);
        Shown {
            name: "Applications".into(),
            path: None,
            glow: newest * 0.5,
            peek: self
                .apps
                .iter()
                .take(PEEK)
                .map(|a| a.name.clone())
                .collect(),
            place: Some(Place::Applications),
            app: None,
        }
    }

    pub fn on_action(&mut self, a: Action, now: SystemTime) -> Effect {
        match a {
            // Still zooming: a double-click's second click must not fall
            // into whatever is under the pointer now.
            Action::Enter(_) | Action::Ring(_) if self.zoom_progress(now) < 1.0 => Effect::None,
            Action::Enter(i) => {
                let Some(place) = self
                    .contents(now)
                    .folders
                    .get(i)
                    .and_then(|f| f.place.clone())
                else {
                    return Effect::None;
                };
                if let Place::Folder(p) = &place {
                    self.seen.mark(p, now);
                }
                self.location.enter(place);
                self.moved(true, now)
            }
            Action::Ring(depth) => {
                if depth >= self.location.depth() {
                    return Effect::None;
                }
                self.location.back_to(depth);
                self.moved(false, now)
            }
            Action::Up => {
                if self.location.up() {
                    self.moved(false, now)
                } else {
                    Effect::None
                }
            }
            Action::Open(i) => {
                let Some(file) = self.contents(now).files.get(i).cloned() else {
                    return Effect::None;
                };
                let effect = if let Some(app) = file.app.and_then(|i| self.apps.get(i)) {
                    let file = app.file.clone();
                    let terminal = app.terminal;
                    let Some((program, mut args)) = exec_command(&app.exec) else {
                        return Effect::None;
                    };
                    self.seen.mark(&file, now);
                    if terminal {
                        args.insert(0, program);
                        Effect::Spawn(TERMINAL.into(), args)
                    } else {
                        Effect::Spawn(program, args)
                    }
                } else if let Some(path) = file.path {
                    self.seen.mark(&path, now);
                    Effect::Spawn("xdg-open".into(), vec![path.to_string_lossy().into_owned()])
                } else {
                    return Effect::None;
                };
                self.cache = None;
                effect
            }
            Action::Scroll(dy) => {
                self.scroll = (self.scroll + dy).max(0.0);
                Effect::Redraw
            }
            Action::ToggleHidden => {
                self.show_hidden = !self.show_hidden;
                self.cache = None;
                Effect::Redraw
            }
        }
    }

    fn moved(&mut self, inward: bool, now: SystemTime) -> Effect {
        self.scroll = 0.0;
        self.cache = None;
        self.zoom = Some(Zoom {
            inward,
            started: now,
        });
        Effect::Redraw
    }

    /// How far the zoom has got (0..=1), eased; 1 when there is none.
    pub fn zoom_progress(&self, now: SystemTime) -> f32 {
        let Some(z) = self.zoom else { return 1.0 };
        let t = now
            .duration_since(z.started)
            .unwrap_or_default()
            .as_secs_f32()
            / ZOOM_TIME.as_secs_f32();
        let t = t.clamp(0.0, 1.0);
        // Ease out: fast start, gentle landing.
        1.0 - (1.0 - t).powi(3)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct Fixture {
        home: tempfile::TempDir,
        _state_dir: tempfile::TempDir,
        state: State,
    }

    fn app(name: &str, exec: &str) -> App {
        App {
            id: format!("{name}.desktop"),
            name: name.into(),
            exec: exec.into(),
            icon: None,
            file: PathBuf::from(format!("/usr/share/applications/{name}.desktop")),
            born: SystemTime::UNIX_EPOCH,
            terminal: false,
        }
    }

    fn fixture() -> Fixture {
        let home = tempfile::tempdir().unwrap();
        fs::create_dir_all(home.path().join("Documents/School")).unwrap();
        fs::create_dir_all(home.path().join("Downloads")).unwrap();
        fs::write(home.path().join("Documents/notes.txt"), "").unwrap();
        fs::write(home.path().join("todo.txt"), "").unwrap();
        fs::write(home.path().join(".hidden"), "").unwrap();
        let state_dir = tempfile::tempdir().unwrap();
        let seen = Seen::load(&state_dir.path().join("seen.tsv"));
        let state = State::new(
            None,
            home.path().to_path_buf(),
            seen,
            vec![app("Firefox", "firefox %u")],
        );
        Fixture {
            home,
            _state_dir: state_dir,
            state,
        }
    }

    fn names(v: &[Shown]) -> Vec<&str> {
        v.iter().map(|s| s.name.as_str()).collect()
    }

    #[test]
    fn refresh_skips_relist_when_unchanged() {
        let mut f = fixture();
        let now = SystemTime::now();
        f.state.contents(now);
        assert_eq!(f.state.lists, 1);
        f.state.refresh();
        f.state.contents(now);
        assert_eq!(f.state.lists, 1, "nothing changed: no relist");
        std::thread::sleep(Duration::from_millis(20));
        fs::write(f.home.path().join("new.txt"), "").unwrap();
        f.state.refresh();
        f.state.contents(now);
        assert_eq!(f.state.lists, 2, "the folder changed");
        f.state.refresh();
        f.state
            .contents(now + RELIST_ANYWAY + Duration::from_secs(1));
        assert_eq!(
            f.state.lists, 3,
            "glow fades with time: relist now and then"
        );
    }

    #[test]
    fn enter_ignored_while_zooming() {
        // A double-click on a folder must not fall through into a subfolder.
        let mut f = fixture();
        let now = SystemTime::now();
        f.state.on_action(Action::Enter(3), now);
        let soon = now + ZOOM_TIME / 4;
        assert_eq!(f.state.on_action(Action::Enter(0), soon), Effect::None);
        assert_eq!(f.state.on_action(Action::Ring(0), soon), Effect::None);
        assert_eq!(f.state.location.names(), ["Home", "Documents"]);
    }

    #[test]
    fn home_shows_special_drops_first() {
        let mut f = fixture();
        let c = f.state.contents(SystemTime::now());
        assert_eq!(
            names(&c.folders),
            ["Recent", "Downloads", "Applications", "Documents"]
        );
        assert_eq!(names(&c.files), ["todo.txt"]);
        assert_eq!(c.folders[0].place, Some(Place::Recent));
        assert_eq!(c.folders[2].place, Some(Place::Applications));
    }

    #[test]
    fn folder_drop_peeks_inside() {
        let mut f = fixture();
        let c = f.state.contents(SystemTime::now());
        assert_eq!(c.folders[3].peek, ["School", "notes.txt"]);
    }

    #[test]
    fn enter_and_ring_back() {
        let mut f = fixture();
        let now = SystemTime::now();
        assert_eq!(f.state.on_action(Action::Enter(3), now), Effect::Redraw);
        assert_eq!(f.state.location.names(), ["Home", "Documents"]);
        assert!(f.state.zoom.is_some_and(|z| z.inward));
        let c = f.state.contents(now);
        assert_eq!(names(&c.folders), ["School"]);
        let later = now + ZOOM_TIME;
        f.state.on_action(Action::Enter(0), later);
        assert_eq!(f.state.location.names(), ["Home", "Documents", "School"]);
        f.state.on_action(Action::Ring(0), later + ZOOM_TIME);
        assert_eq!(f.state.location.names(), ["Home"]);
        assert!(f.state.zoom.is_some_and(|z| !z.inward));
    }

    #[test]
    fn entering_a_folder_ends_its_glow() {
        let mut f = fixture();
        let now = SystemTime::now() + Duration::from_secs(1);
        let docs = f.home.path().join("Documents");
        f.state.on_action(Action::Enter(3), now);
        assert_eq!(f.state.seen.get(&docs), Some(now));
    }

    #[test]
    fn up_at_home_stays() {
        let mut f = fixture();
        assert_eq!(
            f.state.on_action(Action::Up, SystemTime::now()),
            Effect::None
        );
        assert_eq!(f.state.location.names(), ["Home"]);
    }

    #[test]
    fn open_file_spawns_xdg_open_and_marks_seen() {
        let mut f = fixture();
        let now = SystemTime::now();
        let todo = f.home.path().join("todo.txt");
        let effect = f.state.on_action(Action::Open(0), now);
        assert_eq!(
            effect,
            Effect::Spawn("xdg-open".into(), vec![todo.to_string_lossy().into()])
        );
        assert_eq!(f.state.seen.get(&todo), Some(now));
        assert_eq!(f.state.contents(now).files[0].glow, 0.0);
    }

    #[test]
    fn open_app_spawns_its_exec() {
        let mut f = fixture();
        let now = SystemTime::now();
        f.state.on_action(Action::Enter(2), now);
        let c = f.state.contents(now);
        assert_eq!(names(&c.files), ["Firefox"]);
        assert_eq!(
            f.state.on_action(Action::Open(0), now),
            Effect::Spawn("firefox".into(), vec![])
        );
        assert!(
            f.state
                .seen
                .get(Path::new("/usr/share/applications/Firefox.desktop"))
                .is_some()
        );
    }

    #[test]
    fn terminal_app_runs_in_a_terminal() {
        let mut f = fixture();
        let mut htop = app("htop", "htop -t");
        htop.terminal = true;
        f.state.apps = vec![htop];
        f.state.refresh();
        let now = SystemTime::now();
        f.state.on_action(Action::Enter(2), now);
        assert_eq!(
            f.state.on_action(Action::Open(0), now + ZOOM_TIME),
            Effect::Spawn(
                crate::model::apps::TERMINAL.into(),
                vec!["htop".into(), "-t".into()]
            )
        );
    }

    #[test]
    fn recent_lists_new_things() {
        let mut f = fixture();
        let now = SystemTime::now();
        f.state.on_action(Action::Enter(0), now);
        let c = f.state.contents(now);
        // The whole fixture was just made: its top folders are new.
        assert!(names(&c.folders).contains(&"Documents"));
        assert!(names(&c.files).contains(&"todo.txt"));
        let docs = c.folders.iter().find(|s| s.name == "Documents").unwrap();
        assert_eq!(docs.peek, ["Home › Documents"]);
    }

    #[test]
    fn unreadable_folder_shows_error() {
        let mut f = fixture();
        let now = SystemTime::now();
        f.state
            .location
            .enter(Place::Folder(f.home.path().join("gone")));
        f.state.refresh();
        let c = f.state.contents(now);
        assert_eq!(c.error.as_deref(), Some("Can't open this folder"));
        assert!(c.folders.is_empty() && c.files.is_empty());
    }

    #[test]
    fn toggle_hidden_relists() {
        let mut f = fixture();
        let now = SystemTime::now();
        assert_eq!(f.state.contents(now).files.len(), 1);
        f.state.on_action(Action::ToggleHidden, now);
        assert_eq!(names(&f.state.contents(now).files), [".hidden", "todo.txt"]);
    }

    #[test]
    fn start_inside_home_builds_rings() {
        let f = fixture();
        let start = f.home.path().join("Documents/School");
        let s = State::new(
            Some(start),
            f.home.path().to_path_buf(),
            Seen::default(),
            vec![],
        );
        assert_eq!(s.location.names(), ["Home", "Documents", "School"]);
    }

    #[test]
    fn scroll_never_negative() {
        let mut f = fixture();
        f.state.on_action(Action::Scroll(-50.0), SystemTime::now());
        assert_eq!(f.state.scroll, 0.0);
    }

    #[test]
    fn zoom_progress_runs_out() {
        let mut f = fixture();
        let now = SystemTime::now();
        f.state.on_action(Action::Enter(3), now);
        assert_eq!(f.state.zoom_progress(now), 0.0);
        assert_eq!(f.state.zoom_progress(now + ZOOM_TIME), 1.0);
        let half = f.state.zoom_progress(now + ZOOM_TIME / 2);
        assert!(half > 0.0 && half < 1.0);
    }
}
