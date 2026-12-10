//! What the app is showing and what clicks do. No drawing here.

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use crate::{
    model::{
        apps::{App, TERMINAL, exec_command},
        glow::{folder_glow, glow},
        groups::Groups,
        install::{Ledger, Paths, Settings},
        ops::{self, Clash, Clashing, Item, Job, Mode},
        place::{Location, Place},
        recent,
        seen::Seen,
        trash::Trash,
        tree::{Inner, Kind, list_dir, peek_inside},
    },
    portal::pick::Answer,
    worker::{AppJob, Report},
};

mod apps;
mod extras;
mod picker;
pub use apps::{AppBusy, Question, Reply};
pub use extras::{HITS, HOLDS, Hit, OpenWith, PEEK_LINE, PeekView, Search, With};
pub use picker::{Control, Picking};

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
    /// Folders: the first few things inside, drawn small in the drop.
    pub inside: Vec<Inner>,
    /// Folders: where clicking it goes.
    pub place: Option<Place>,
    /// Apps: index into the app list.
    pub app: Option<usize>,
    /// Home's special drops (Recent, Downloads, Applications, Trash): they
    /// stay where they are, so can't be picked up.
    pub fixed: bool,
    /// An installer in Applications that isn't installed: drawn faint.
    pub dim: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Contents {
    pub folders: Vec<Shown>,
    pub files: Vec<Shown>,
    pub error: Option<String>,
}

/// What a bubble offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    OneByOne,
    AsOneDrop,
    CopyHere,
    NewDrop,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Enter(usize),
    Ring(usize),
    Up,
    Open(usize),
    Scroll(f32),
    ToggleHidden,
    /// Pick up or put down (toggle) a folder by its name, or a file.
    PickFolder(usize),
    PickFile(usize),
    /// Put down one carried thing (its place in the selection).
    Unpick(usize),
    /// Let go of everything.
    LetGo,
    /// A click on an empty spot: opens the bubble there.
    EmptySpot(f32, f32),
    Choose(Choice),
    /// Put everything carried inside this folder drop.
    PutIn(usize),
    Answer(Clash),
    ForAll,
    Rename,
    TrashIt,
    PutBack,
    CopyPath,
    Type(String),
    Erase,
    Confirm,
    /// A click outside an open bubble or field.
    Dismiss,
    /// The Escape key.
    Escape,
    /// One of the picker's controls.
    Control(Control),
    /// Open the field to type a path to go to (Ctrl+L).
    GoTo,
    /// Remove the carried drops of Applications (apps stay).
    RemoveDrop,
    /// Install the one carried installer.
    Install,
    /// Uninstall the one carried app (asks first).
    Uninstall,
    /// The answer to a question about installing.
    Reply(Reply),
    /// Open with…
    With(With),
    /// Search: choose the next (1) or previous (-1) result.
    Next(i32),
    /// Search: fly to this result.
    Fly(usize),
    /// Peek at this file here, or (None) at the one carried file; while
    /// peeking, closes it.
    Peek(Option<usize>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    None,
    Redraw,
    Spawn(String, Vec<std::ffi::OsString>),
    /// Hand this to the worker.
    Run(Job),
    /// Put this text on the clipboard.
    Copy(String),
    /// The picker is done: answer and close.
    Finish(Answer),
    /// Install or uninstall (off the window's thread).
    App(AppJob),
    /// Gather the names under these folders for search (off the thread).
    Index {
        roots: Vec<PathBuf>,
        hidden: bool,
    },
    /// Look inside this file for Peek (off the thread).
    Peek(PathBuf),
}

/// Something carried.
#[derive(Debug, Clone, PartialEq)]
pub struct Picked {
    /// The file or folder (an app: its .desktop file).
    pub path: PathBuf,
    pub name: String,
    pub folder: bool,
    pub app: bool,
    /// One of your own drops in Applications (`path` is its name).
    pub group: bool,
}

/// The small bubble opened by clicking an empty spot.
#[derive(Debug, Clone, PartialEq)]
pub struct Bubble {
    pub x: f32,
    pub y: f32,
    pub choices: Vec<Choice>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Naming {
    Rename(PathBuf),
    NewDrop(PathBuf),
    /// Carried things into a new folder in this one.
    AsOneDrop(PathBuf),
    /// A path to go to.
    GoTo,
    /// A new, empty drop in Applications.
    NewGroup,
    /// Carried apps into a new drop in Applications.
    AsOneGroup,
    /// One of your drops in Applications.
    RenameGroup(String),
}

/// A name being typed.
#[derive(Debug, Clone, PartialEq)]
pub struct Typing {
    pub what: Naming,
    pub text: String,
    /// Where the field is (the bubble's spot); None: over the item.
    pub at: Option<(f32, f32)>,
}

/// "It's already there": asked before a job starts.
#[derive(Debug, Clone)]
pub struct Asking {
    job: Job,
    picked: Vec<Picked>,
    /// Items (indices into the job) whose target is taken.
    clashes: Vec<Clashing>,
    at: usize,
    pub for_all: bool,
}

impl Asking {
    /// The name already there.
    pub fn name(&self) -> String {
        let item = &self.job.items[self.clashes[self.at].item];
        item.name.to_string_lossy().into_owned()
    }

    /// The name is taken by another carried thing, not by something
    /// already there: Replace isn't offered.
    pub fn among(&self) -> bool {
        self.clashes[self.at].among
    }

    /// Questions left, this one included.
    pub fn left(&self) -> usize {
        self.clashes.len() - self.at
    }
}

/// A job running on the worker.
#[derive(Debug, Clone)]
pub struct Busy {
    pub progress: f32,
    pub verb: &'static str,
    pub picked: Vec<Picked>,
}

/// Where carried things can go.
#[derive(Debug, Clone, PartialEq)]
enum Dest {
    Folder(PathBuf),
    Trash,
    /// Applications itself (None) or one of your drops in it.
    Apps(Option<String>),
}

/// Where this user's removable drives are mounted.
fn media_dir(home: &Path) -> PathBuf {
    let user = std::env::var_os("USER")
        .filter(|u| !u.is_empty())
        .or_else(|| home.file_name().map(|n| n.to_os_string()))
        .unwrap_or_default();
    Path::new("/run/media").join(user)
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Names shown in a folder drop.
const PEEK: usize = 5;

const APPS_STAY: &str = "Apps stay in Applications";
const TRASH_FIXED: &str = "Things in the Trash can't be changed";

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
    pub trash: Trash,
    /// Where removable drives are mounted (`/run/media/$USER`).
    pub media: PathBuf,
    /// What is carried, in the order it was picked.
    pub selection: Vec<Picked>,
    pub bubble: Option<Bubble>,
    pub typing: Option<Typing>,
    pub ask: Option<Asking>,
    /// A short note shown until the next click.
    pub message: Option<String>,
    /// What the last launch opened, and when it was seen before: put back
    /// if the launch fails.
    opened: Option<(PathBuf, Option<SystemTime>)>,
    pub busy: Option<Busy>,
    /// Picker mode: what the app asked for.
    pub picker: Option<Picking>,
    /// Your own drops in Applications.
    pub groups: Groups,
    /// Where installing puts things, and Safyre's config.
    pub install_paths: Paths,
    /// What Safyre installed.
    pub ledger: Ledger,
    pub settings: Settings,
    /// Read the app list again from here after installing (`.desktop`
    /// folders, and the file of apps seen before). None: never.
    pub apps_source: Option<(Vec<PathBuf>, PathBuf)>,
    /// An install or uninstall under way.
    pub app_busy: Option<AppBusy>,
    /// A question about installing that must be answered.
    pub question: Option<Question>,
    /// What kind of file a name is (Open with).
    pub mime: crate::model::mime::MimeDb,
    /// The `mimeapps.list` files (defaults), most important first.
    pub mime_lists: Vec<PathBuf>,
    /// The user's own `mimeapps.list`, where a new default goes.
    pub user_mimeapps: PathBuf,
    /// The Open with list, while it is open.
    pub open_with: Option<OpenWith>,
    /// Type-anywhere search under way.
    pub search: Option<Search>,
    /// What search flew to, lit until the next move.
    pub found: Option<PathBuf>,
    /// Scroll what search found into view (once).
    pub seek_found: bool,
    /// Peek, while it is open.
    pub peek: Option<PeekView>,
    cache: Option<Cached>,
    /// What the last frame showed: clicks name items by their place in it.
    drawn: Option<(Place, Contents)>,
    /// The disk may have changed: check before using the cache.
    stale: bool,
    /// How many times a place was listed (for tests).
    pub(crate) lists: usize,
}

impl State {
    /// Start at Home, or in `start` (shown with rings back to Home when it
    /// is inside Home).
    pub fn new(
        start: Option<PathBuf>,
        home: PathBuf,
        seen: Seen,
        apps: Vec<App>,
        trash: Trash,
    ) -> State {
        let location = match start.filter(|s| s != &home) {
            Some(start) => Location::to(&home, &start),
            None => Location::home(),
        };
        let media = media_dir(&home);
        let install_paths = Paths::for_home(&home);
        State {
            groups: Groups::load(&install_paths.config.join("app-groups.tsv")),
            ledger: Ledger::load(&install_paths.ledger()),
            settings: Settings::load(&install_paths.settings()),
            install_paths,
            apps_source: None,
            app_busy: None,
            question: None,
            mime: crate::model::mime::MimeDb::default(),
            mime_lists: vec![home.join(".config/mimeapps.list")],
            user_mimeapps: home.join(".config/mimeapps.list"),
            open_with: None,
            search: None,
            found: None,
            seek_found: false,
            peek: None,
            location,
            show_hidden: false,
            scroll: 0.0,
            zoom: None,
            seen,
            home,
            apps,
            trash,
            media,
            selection: Vec::new(),
            bubble: None,
            typing: None,
            ask: None,
            message: None,
            opened: None,
            busy: None,
            picker: None,
            cache: None,
            drawn: None,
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
            Place::Trash => &self.trash.files(),
            // New installers saved into ~/Applications show up.
            Place::Applications => &self.install_paths.installers,
            Place::Recent | Place::AppGroup(_) => return None,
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

    /// The contents to draw now; clicks will be read against them.
    pub fn shown(&mut self, now: SystemTime) -> Contents {
        let c = self.contents(now).clone();
        self.drawn = Some((self.location.current().clone(), c.clone()));
        c
    }

    /// What clicks refer to: what was drawn here, else a fresh listing.
    fn at_hand(&mut self, now: SystemTime) -> Contents {
        match &self.drawn {
            Some((place, c)) if place == self.location.current() => c.clone(),
            _ => self.contents(now).clone(),
        }
    }

    fn list(&self, place: &Place, now: SystemTime) -> Contents {
        let mut c = self.list_place(place, now);
        if self.picker.is_some() {
            if *place == Place::Home {
                self.picker_home(&mut c, now);
            }
            self.picker_keep(&mut c);
        }
        c
    }

    fn list_place(&self, place: &Place, now: SystemTime) -> Contents {
        match place {
            Place::Home => {
                let mut c = self.list_folder(&self.home, now);
                let downloads = self.home.join("Downloads");
                // The real ~/Applications shows inside Applications.
                let installers = &self.install_paths.installers;
                c.folders.retain(|f| {
                    f.path.as_deref() != Some(&*downloads) && f.path.as_ref() != Some(installers)
                });
                let mut special = vec![self.recent_drop(now)];
                if downloads.is_dir() {
                    let mut d = self.folder_shown("Downloads".into(), downloads, now);
                    d.fixed = true;
                    special.push(d);
                }
                special.push(self.apps_drop(now));
                special.push(self.trash_drop());
                special.append(&mut self.computer_drops());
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
                        inside: vec![],
                        place: (item.kind == Kind::Folder)
                            .then(|| Place::Folder(item.path.clone())),
                        path: Some(item.path),
                        app: None,
                        fixed: false,
                        dim: false,
                    };
                    match item.kind {
                        Kind::Folder => c.folders.push(shown),
                        Kind::File => c.files.push(shown),
                    }
                }
                c
            }
            Place::Applications => self.list_apps(None, now),
            Place::AppGroup(g) => self.list_apps(Some(g), now),
            Place::Trash => {
                let mut c = Contents::default();
                for t in self.trash.list() {
                    let folder = std::fs::symlink_metadata(&t.path).is_ok_and(|m| m.is_dir());
                    let from = t
                        .from
                        .parent()
                        .map(|p| format!("from {}", self.trail(p)))
                        .unwrap_or_default();
                    let shown = Shown {
                        name: t.name,
                        glow: 0.0,
                        peek: vec![from],
                        inside: vec![],
                        place: folder.then(|| Place::Folder(t.path.clone())),
                        path: Some(t.path),
                        app: None,
                        fixed: false,
                        dim: false,
                    };
                    if folder {
                        c.folders.push(shown);
                    } else {
                        c.files.push(shown);
                    }
                }
                c
            }
        }
    }

    /// "Home › Documents" for a folder under Home, else its full path.
    fn trail(&self, p: &Path) -> String {
        match p.strip_prefix(&self.home) {
            Ok(rel) => std::iter::once("Home".to_string())
                .chain(
                    rel.components()
                        .map(|c| c.as_os_str().to_string_lossy().into_owned()),
                )
                .collect::<Vec<_>>()
                .join(" › "),
            Err(_) => p.to_string_lossy().into_owned(),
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
                    inside: vec![],
                    place: None,
                    app: None,
                    fixed: false,
                    dim: false,
                }),
            }
        }
        c
    }

    fn folder_shown(&self, name: String, path: PathBuf, now: SystemTime) -> Shown {
        let own = std::fs::metadata(&path)
            .map(|m| {
                glow(
                    crate::model::tree::born(&path, &m),
                    self.seen.get(&path),
                    now,
                )
            })
            .unwrap_or(0.0);
        let inside = peek_inside(&path, self.show_hidden, PEEK);
        Shown {
            name,
            glow: own.max(folder_glow(&path, &self.seen, now)),
            peek: inside.iter().map(|i| i.name.clone()).collect(),
            inside,
            place: Some(Place::Folder(path.clone())),
            path: Some(path),
            app: None,
            fixed: false,
            dim: false,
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
            inside: items
                .iter()
                .take(PEEK)
                .map(|i| Inner {
                    name: file_name(&i.path),
                    folder: i.kind == Kind::Folder,
                    icon: None,
                })
                .collect(),
            place: Some(Place::Recent),
            app: None,
            fixed: true,
            dim: false,
        }
    }

    fn apps_drop(&self, now: SystemTime) -> Shown {
        let c = self.list_apps(None, now);
        let newest = c
            .folders
            .iter()
            .chain(&c.files)
            .map(|s| s.glow)
            .fold(0.0, f32::max);
        Shown {
            name: "Applications".into(),
            path: None,
            glow: newest * 0.5,
            peek: c
                .folders
                .iter()
                .chain(&c.files)
                .take(PEEK)
                .map(|s| s.name.clone())
                .collect(),
            inside: c
                .folders
                .iter()
                .map(|s| (s, true))
                .chain(c.files.iter().map(|s| (s, false)))
                .take(PEEK)
                .map(|(s, folder)| Inner {
                    name: s.name.clone(),
                    folder,
                    icon: s
                        .app
                        .and_then(|i| self.apps.get(i))
                        .and_then(|a| a.icon.clone()),
                })
                .collect(),
            place: Some(Place::Applications),
            app: None,
            fixed: true,
            dim: false,
        }
    }

    /// The whole computer (`/`), then each removable drive. They don't
    /// glow (looking through them could be slow).
    fn computer_drops(&self) -> Vec<Shown> {
        let fixed = |name: String, path: PathBuf| Shown {
            name,
            glow: 0.0,
            peek: vec![],
            inside: peek_inside(&path, self.show_hidden, PEEK),
            place: Some(Place::Folder(path.clone())),
            path: Some(path),
            app: None,
            fixed: true,
            dim: false,
        };
        let mut drops = vec![fixed("Computer".into(), PathBuf::from("/"))];
        if let Ok(entries) = list_dir(&self.media, false) {
            for e in entries.into_iter().filter(|e| e.kind == Kind::Folder) {
                drops.push(fixed(e.name, e.path));
            }
        }
        drops
    }

    fn trash_drop(&self) -> Shown {
        Shown {
            name: "Trash".into(),
            path: None,
            glow: 0.0,
            peek: vec![],
            inside: self.trash.peek(PEEK),
            place: Some(Place::Trash),
            app: None,
            fixed: true,
            dim: false,
        }
    }

    /// Whether `p` is the Trash or somewhere in it.
    /// (The thing itself not followed if it is a link.)
    fn in_trash(&self, p: &Path) -> bool {
        let root = std::fs::canonicalize(self.trash.root())
            .unwrap_or_else(|_| self.trash.root().to_path_buf());
        p.starts_with(self.trash.root()) || ops::real_place(p).starts_with(root)
    }

    /// Whether a folder is the Trash or in it, however it is reached.
    fn folder_in_trash(&self, p: &Path) -> bool {
        let root = std::fs::canonicalize(self.trash.root())
            .unwrap_or_else(|_| self.trash.root().to_path_buf());
        self.in_trash(p) || std::fs::canonicalize(p).is_ok_and(|c| c.starts_with(root))
    }

    /// Whether `p` is something the running job is moving, or in it, or
    /// holds it.
    fn busy_with(&self, p: &Path) -> bool {
        self.busy.as_ref().is_some_and(|b| {
            b.picked
                .iter()
                .any(|q| p.starts_with(&q.path) || q.path.starts_with(p))
        })
    }

    /// The real folder you're in, if you're in one.
    pub fn here(&self) -> Option<PathBuf> {
        match self.location.current() {
            Place::Home => Some(self.home.clone()),
            Place::Folder(p) => Some(p.clone()),
            _ => None,
        }
    }

    /// Where carried things placed into `place` go, or why they can't.
    fn dest(&self, place: &Place) -> Result<Dest, &'static str> {
        match place {
            Place::Home => Ok(Dest::Folder(self.home.clone())),
            Place::Folder(p) if self.folder_in_trash(p) => Err(TRASH_FIXED),
            Place::Folder(p) => Ok(Dest::Folder(p.clone())),
            Place::Trash => Ok(Dest::Trash),
            Place::Recent => Err("Recent isn't a real folder"),
            Place::Applications => Ok(Dest::Apps(None)),
            Place::AppGroup(g) => Ok(Dest::Apps(Some(g.clone()))),
        }
    }

    /// Whether a folder drop takes things put in it (its "put in" spot).
    pub fn accepts(&self, f: &Shown) -> bool {
        // Home's own drops that are real folders (Downloads, the Computer,
        // drives) take things only where we may write.
        let writable = |p: &Path| rustix::fs::access(p, rustix::fs::Access::WRITE_OK).is_ok();
        if f.fixed && f.path.as_deref().is_some_and(|p| !writable(p)) {
            return false;
        }
        let takes = match f.place.as_ref().map(|p| self.dest(p)) {
            Some(Ok(Dest::Apps(g))) => self.carries_for_apps(g.is_some()),
            Some(Ok(_)) => true,
            _ => false,
        };
        takes
            && !f
                .path
                .as_ref()
                .is_some_and(|p| self.selection.iter().any(|s| &s.path == p))
    }

    /// Whether this path is carried.
    pub fn picked(&self, p: &Path) -> bool {
        self.selection.iter().any(|s| s.path == p)
    }

    pub fn is_picked(&self, s: &Shown) -> bool {
        self.pick_of(s).is_some_and(|p| self.picked(&p.path))
    }

    /// What picking `s` up would carry.
    fn pick_of(&self, s: &Shown) -> Option<Picked> {
        if let Some(Place::AppGroup(g)) = &s.place {
            return Some(Picked {
                path: PathBuf::from(g),
                name: g.clone(),
                folder: true,
                app: false,
                group: true,
            });
        }
        if let Some(app) = s.app.and_then(|i| self.apps.get(i)) {
            return Some(Picked {
                path: app.file.clone(),
                name: app.name.clone(),
                folder: false,
                app: true,
                group: false,
            });
        }
        let path = s.path.clone()?;
        Some(Picked {
            folder: s.place.is_some(),
            name: s.name.clone(),
            path,
            app: false,
            group: false,
        })
    }

    fn toggle(&mut self, s: Option<Shown>) -> Effect {
        let Some(s) = s else { return Effect::None };
        if s.fixed {
            self.message = Some(format!("{} stays where it is", s.name));
            return Effect::Redraw;
        }
        let Some(p) = self.pick_of(&s) else {
            return Effect::None;
        };
        if let Some(i) = self.selection.iter().position(|x| x.path == p.path) {
            self.selection.remove(i);
        } else {
            self.selection.push(p);
        }
        Effect::Redraw
    }

    pub fn on_action(&mut self, a: Action, now: SystemTime) -> Effect {
        if !matches!(a, Action::Scroll(_)) {
            self.message = None;
        }
        if let Some(effect) = self.picker_action(&a, now) {
            return effect;
        }
        // Peek is on top of everything while it is open.
        if self.peek.is_some() {
            return self.peeking(&a);
        }
        // The Open with list must be answered first.
        if self.open_with.is_some() {
            return match a {
                Action::With(w) => self.open_with(w, now),
                Action::Escape | Action::Dismiss => {
                    self.open_with = None;
                    Effect::Redraw
                }
                _ => Effect::None,
            };
        }
        // A question about installing must be answered first.
        if self.question.is_some() {
            return match a {
                Action::Reply(r) => self.reply(r, now),
                Action::Escape => {
                    self.question = None;
                    Effect::Redraw
                }
                _ => Effect::None,
            };
        }
        // Search lasts while typing; doing anything else ends it.
        if !matches!(
            a,
            Action::Type(_)
                | Action::Erase
                | Action::Confirm
                | Action::Next(_)
                | Action::Fly(_)
                | Action::Escape
                | Action::Scroll(_)
        ) {
            self.search = None;
        }
        // What search found stays lit until you go somewhere.
        if matches!(
            a,
            Action::Enter(_) | Action::Ring(_) | Action::Up | Action::Type(_) | Action::Fly(_)
        ) {
            self.found = None;
        }
        let searching = self.search.is_some() && self.typing.is_none();
        match a {
            Action::Type(text) if self.typing.is_none() => {
                if self.bubble.is_some() || self.ask.is_some() {
                    Effect::None
                } else {
                    self.search_type(&text, now)
                }
            }
            Action::Erase if searching => self.search_erase(),
            Action::Confirm if searching => {
                let k = self.search.as_ref().map_or(0, |s| s.chosen);
                self.fly(k, now)
            }
            Action::Escape if searching => {
                self.search = None;
                Effect::Redraw
            }
            Action::Next(step) => self.search_next(step),
            Action::Peek(i) => self.start_peek(i, now),
            Action::Fly(k) => self.fly(k, now),
            // Still zooming: a double-click's second click must not fall
            // into whatever is under the pointer now.
            Action::Enter(_) | Action::Ring(_) if self.zoom_progress(now) < 1.0 => Effect::None,
            Action::Enter(i) => {
                let Some(place) = self
                    .at_hand(now)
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
                let Some(file) = self.at_hand(now).files.get(i).cloned() else {
                    return Effect::None;
                };
                // A faint installer in Applications: opening it installs it.
                if file.dim
                    && let Some(path) = &file.path
                    && let Some(kind) = crate::model::install::kind_of(path)
                {
                    return self.install(path.clone(), kind);
                }
                let effect = if let Some(app) = file.app.and_then(|i| self.apps.get(i)) {
                    let file = app.file.clone();
                    let terminal = app.terminal;
                    let Some((program, args)) = exec_command(&app.exec) else {
                        return Effect::None;
                    };
                    let mut args: Vec<std::ffi::OsString> =
                        args.into_iter().map(Into::into).collect();
                    self.mark_opened(&file, now);
                    if terminal {
                        args.insert(0, program.into());
                        Effect::Spawn(TERMINAL.into(), args)
                    } else {
                        Effect::Spawn(program, args)
                    }
                } else if let Some(path) = file.path {
                    self.mark_opened(&path, now);
                    Effect::Spawn("xdg-open".into(), vec![path.into()])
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
            Action::PickFolder(i) => {
                let s = self.at_hand(now).folders.get(i).cloned();
                self.toggle(s)
            }
            Action::PickFile(i) => {
                let s = self.at_hand(now).files.get(i).cloned();
                self.toggle(s)
            }
            Action::Unpick(i) => {
                if i < self.selection.len() {
                    self.selection.remove(i);
                }
                Effect::Redraw
            }
            Action::LetGo => {
                self.selection.clear();
                self.bubble = None;
                Effect::Redraw
            }
            Action::EmptySpot(x, y) => self.empty_spot(x, y),
            Action::Choose(c) => self.choose(c),
            Action::PutIn(i) => {
                let Some(f) = self.at_hand(now).folders.get(i).cloned() else {
                    return Effect::None;
                };
                match f.place.as_ref().map(|p| self.dest(p)) {
                    Some(Ok(dest)) => self.place(dest, Mode::Move, None),
                    Some(Err(why)) => self.say(why),
                    None => Effect::None,
                }
            }
            Action::Answer(c) => self.answer(c),
            Action::ForAll => {
                if let Some(ask) = &mut self.ask {
                    ask.for_all = !ask.for_all;
                }
                Effect::Redraw
            }
            Action::Rename => self.start_rename(),
            Action::TrashIt => self.place(Dest::Trash, Mode::Trash, None),
            Action::PutBack => self.put_back(),
            Action::CopyPath => {
                let paths: Vec<String> = self
                    .selection
                    .iter()
                    .filter(|p| !p.app && !p.group)
                    .map(|p| p.path.to_string_lossy().into_owned())
                    .collect();
                if paths.is_empty() {
                    return self.say("Pick something first");
                }
                self.message = Some(if paths.len() == 1 {
                    "Path copied".into()
                } else {
                    format!("{} paths copied", paths.len())
                });
                Effect::Copy(paths.join("\n"))
            }
            Action::Type(text) => {
                if let Some(t) = &mut self.typing {
                    t.text.extend(text.chars().filter(|c| !c.is_control()));
                }
                Effect::Redraw
            }
            Action::Erase => {
                if let Some(t) = &mut self.typing {
                    t.text.pop();
                }
                Effect::Redraw
            }
            Action::Confirm => self.confirm(now),
            Action::Dismiss => {
                self.bubble = None;
                self.typing = None;
                Effect::Redraw
            }
            Action::Control(_) => Effect::None,
            Action::RemoveDrop => self.remove_drops(),
            Action::Install => match self.installable() {
                Some((path, kind)) => self.install(path, kind),
                None => self.say("Pick one installer: an AppImage, .flatpakref or .rpm"),
            },
            Action::Uninstall => self.ask_uninstall(),
            Action::Reply(_) => Effect::None,
            Action::With(w) => self.open_with(w, now),
            Action::GoTo => {
                self.bubble = None;
                self.typing = Some(Typing {
                    what: Naming::GoTo,
                    text: String::new(),
                    at: None,
                });
                Effect::Redraw
            }
            Action::Escape => {
                if self.typing.take().is_some() || self.bubble.take().is_some() {
                    Effect::Redraw
                } else if self.ask.take().is_some() {
                    self.say("Nothing was moved")
                } else if !self.selection.is_empty() {
                    self.selection.clear();
                    Effect::Redraw
                } else {
                    self.on_action(Action::Up, now)
                }
            }
        }
    }

    /// `p` is being opened: it stops glowing (until a failed launch).
    pub(crate) fn mark_opened(&mut self, p: &Path, now: SystemTime) {
        self.opened = Some((p.to_path_buf(), self.seen.get(p)));
        self.seen.mark(p, now);
    }

    /// How the last [`Effect::Spawn`] went. If `program` couldn't start,
    /// what it was opening glows as before and you are told.
    pub fn launched(&mut self, program: &str, ok: bool) -> Effect {
        let opened = self.opened.take();
        if ok {
            return Effect::None;
        }
        if let Some((p, before)) = opened {
            match before {
                Some(t) => self.seen.mark(&p, t),
                None => self.seen.forget(&p),
            }
            self.cache = None;
        }
        self.say(&format!("Couldn't start {program}"))
    }

    fn say(&mut self, what: &str) -> Effect {
        self.message = Some(what.to_string());
        Effect::Redraw
    }

    fn empty_spot(&mut self, x: f32, y: f32) -> Effect {
        self.bubble = None;
        let dest = self.dest(self.location.current());
        let choices = if self.selection.is_empty() {
            match dest {
                Ok(Dest::Folder(_) | Dest::Apps(None)) => vec![Choice::NewDrop],
                _ => return Effect::Redraw,
            }
        } else {
            match dest {
                Ok(Dest::Folder(_)) => vec![Choice::OneByOne, Choice::AsOneDrop, Choice::CopyHere],
                Ok(Dest::Trash) => vec![Choice::OneByOne],
                Ok(Dest::Apps(g)) if !self.carries_for_apps(g.is_some()) => {
                    return self.say("Only apps live in Applications");
                }
                // Your drops in Applications hold apps, not more drops.
                Ok(Dest::Apps(None)) => vec![Choice::OneByOne, Choice::AsOneDrop],
                Ok(Dest::Apps(Some(_))) => vec![Choice::OneByOne],
                Err(why) => return self.say(why),
            }
        };
        self.bubble = Some(Bubble { x, y, choices });
        Effect::Redraw
    }

    fn choose(&mut self, c: Choice) -> Effect {
        let Some(b) = self.bubble.take_if(|b| b.choices.contains(&c)) else {
            return Effect::None;
        };
        let dest = match self.dest(self.location.current()) {
            Ok(d) => d,
            Err(why) => return self.say(why),
        };
        match (c, dest) {
            (Choice::OneByOne, Dest::Apps(g)) => self.place_apps(g, None),
            (Choice::AsOneDrop, Dest::Apps(None)) => {
                self.typing = Some(Typing {
                    what: Naming::AsOneGroup,
                    text: String::new(),
                    at: Some((b.x, b.y)),
                });
                Effect::Redraw
            }
            (Choice::NewDrop, Dest::Apps(None)) => {
                self.typing = Some(Typing {
                    what: Naming::NewGroup,
                    text: String::new(),
                    at: Some((b.x, b.y)),
                });
                Effect::Redraw
            }
            (Choice::OneByOne, Dest::Trash) => self.place(Dest::Trash, Mode::Trash, None),
            (Choice::OneByOne, d) => self.place(d, Mode::Move, None),
            (Choice::CopyHere, d @ Dest::Folder(_)) => self.place(d, Mode::Copy, None),
            (Choice::AsOneDrop, Dest::Folder(dir)) => {
                self.typing = Some(Typing {
                    what: Naming::AsOneDrop(dir),
                    text: String::new(),
                    at: Some((b.x, b.y)),
                });
                Effect::Redraw
            }
            (Choice::NewDrop, Dest::Folder(dir)) => {
                self.typing = Some(Typing {
                    what: Naming::NewDrop(dir),
                    text: String::new(),
                    at: Some((b.x, b.y)),
                });
                Effect::Redraw
            }
            _ => Effect::Redraw,
        }
    }

    /// Place everything carried (but apps) into `dest`; `wrap` names a new
    /// folder there to hold it all.
    fn place(&mut self, dest: Dest, mode: Mode, wrap: Option<OsString>) -> Effect {
        // Whatever is placed in the Trash is thrown away.
        let mode = if dest == Dest::Trash {
            Mode::Trash
        } else {
            mode
        };
        if let Dest::Apps(g) = dest {
            return self.place_apps(g, wrap.map(|w| w.to_string_lossy().into_owned()));
        }
        if self.busy.is_some() {
            return self.say("One thing at a time: wait for this one to finish");
        }
        if self.selection.is_empty() {
            return self.say("Pick something first");
        }
        let (apps, things): (Vec<Picked>, Vec<Picked>) = self
            .selection
            .iter()
            .cloned()
            .partition(|p| p.app || p.group);
        if things.is_empty() {
            return self.say(APPS_STAY);
        }
        if mode == Mode::Trash && things.iter().any(|p| self.in_trash(&p.path)) {
            return self.say("That's in the Trash already");
        }
        let dir = match &dest {
            Dest::Folder(d) => match &wrap {
                Some(name) => d.join(name),
                None => d.clone(),
            },
            Dest::Trash | Dest::Apps(_) => PathBuf::new(),
        };
        // Things inside another carried folder travel with it.
        let items: Vec<Item> = things
            .iter()
            .filter(|p| {
                !things
                    .iter()
                    .any(|q| q.path != p.path && p.path.starts_with(&q.path))
            })
            .map(|p| {
                let mut item = Item::new(p.path.clone(), dir.clone());
                // Out of the Trash under its own name, not the Trash's.
                if let Some(name) = self
                    .trash
                    .trashed(&p.path)
                    .and_then(|t| t.from.file_name().map(|n| n.to_os_string()))
                {
                    item.name = name;
                }
                item
            })
            .collect();
        let job = Job {
            mode,
            items,
            make_dir: wrap.map(|_| dir.clone()),
            trash: self.trash.clone(),
            force_copy: false,
            make_parents: false,
            stop: crate::model::ops::Stop::default(),
        };
        if let Err(why) = ops::check(&job) {
            return self.say(&why);
        }
        if !apps.is_empty() {
            self.message = Some(APPS_STAY.into());
        }
        self.ask_or_run(job, things)
    }

    fn ask_or_run(&mut self, job: Job, picked: Vec<Picked>) -> Effect {
        let clashes = ops::plan_clashes(job.mode, &job.items);
        if clashes.is_empty() {
            return self.launch(job, picked);
        }
        self.ask = Some(Asking {
            job,
            picked,
            clashes,
            at: 0,
            for_all: false,
        });
        Effect::Redraw
    }

    fn answer(&mut self, c: Clash) -> Effect {
        if c == Clash::Replace && self.ask.as_ref().is_some_and(Asking::among) {
            return Effect::None;
        }
        let Some(mut ask) = self.ask.take() else {
            return Effect::None;
        };
        let upto = if ask.for_all {
            ask.clashes.len()
        } else {
            ask.at + 1
        };
        for k in &ask.clashes[ask.at..upto] {
            // "Replace for all" keeps both where the name is another
            // carried thing's.
            let c = if k.among && c == Clash::Replace {
                Clash::KeepBoth
            } else {
                c
            };
            ask.job.items[k.item].clash = Some(c);
        }
        ask.at = upto;
        if ask.at < ask.clashes.len() {
            self.ask = Some(ask);
            return Effect::Redraw;
        }
        self.launch(ask.job, ask.picked)
    }

    fn launch(&mut self, job: Job, picked: Vec<Picked>) -> Effect {
        self.selection
            .retain(|s| !picked.iter().any(|p| p.path == s.path));
        self.bubble = None;
        self.busy = Some(Busy {
            progress: 0.0,
            verb: match job.mode {
                Mode::Move => "Moving",
                Mode::Copy => "Copying",
                Mode::Trash => "Throwing away",
            },
            picked,
        });
        Effect::Run(job)
    }

    /// The worker reports back.
    pub fn on_report(&mut self, r: Report, now: SystemTime) -> Effect {
        match r {
            Report::AppProgress(_) | Report::AppDone(_) => return self.on_app_report(r, now),
            Report::Indexed {
                roots,
                hidden,
                entries,
            } => return self.indexed(roots, hidden, entries),
            Report::Peeked { path, peek } => return self.peeked(path, peek),
            Report::Progress(f) => {
                if let Some(b) = &mut self.busy {
                    b.progress = f;
                }
            }
            Report::Done(out) => {
                let busy = self.busy.take();
                // Moving something ends its glow.
                for (_, to) in &out.done {
                    self.seen.mark(to, now);
                }
                // What wasn't moved stays where it was, still carried.
                if let Some(b) = busy {
                    for p in b.picked {
                        // (Things inside a carried folder went with it.)
                        let left = out.left.iter().any(|l| p.path.starts_with(l));
                        if left && !self.picked(&p.path) {
                            self.selection.push(p);
                        }
                    }
                }
                if let Some(e) = out.error {
                    self.message = Some(e);
                }
                self.cache = None;
            }
        }
        Effect::Redraw
    }

    /// The one thing carried, when it is right here and can be renamed.
    pub fn renamable(&self) -> Result<Picked, &'static str> {
        let [p] = self.selection.as_slice() else {
            return Err("Pick one thing in this folder to rename");
        };
        if p.group {
            return if *self.location.current() == Place::Applications {
                Ok(p.clone())
            } else {
                Err("Pick one thing in this folder to rename")
            };
        }
        if p.app {
            return Err(APPS_STAY);
        }
        if self.in_trash(&p.path) {
            return Err(TRASH_FIXED);
        }
        if self.busy_with(&p.path) {
            return Err("Wait for the move to finish");
        }
        let here = self.here();
        if p.path.parent().is_none() || p.path.parent() != here.as_deref() {
            return Err("Pick one thing in this folder to rename");
        }
        Ok(p.clone())
    }

    fn start_rename(&mut self) -> Effect {
        match self.renamable() {
            Ok(p) => {
                self.bubble = None;
                self.typing = Some(Typing {
                    what: if p.group {
                        Naming::RenameGroup(p.name.clone())
                    } else {
                        Naming::Rename(p.path.clone())
                    },
                    text: if p.group {
                        p.name.clone()
                    } else {
                        file_name(&p.path)
                    },
                    at: None,
                });
                Effect::Redraw
            }
            Err(why) => self.say(why),
        }
    }

    fn confirm(&mut self, now: SystemTime) -> Effect {
        let Some(t) = self.typing.clone() else {
            return Effect::None;
        };
        if t.what == Naming::GoTo {
            self.typing = None;
            return self.go_to(&t.text, now);
        }
        let name = t.text.clone();
        if name.trim().is_empty() || name == "." || name == ".." {
            return self.say("Type a name");
        }
        if name.contains('/') {
            return self.say("Names can't have / in them");
        }
        match t.what {
            Naming::GoTo => Effect::None,
            Naming::NewGroup | Naming::AsOneGroup | Naming::RenameGroup(_) => {
                self.confirm_group(t.what, name)
            }
            Naming::Rename(path) => {
                let Some(dir) = path.parent() else {
                    return Effect::None;
                };
                if file_name(&path) == name {
                    self.typing = None;
                    return Effect::Redraw;
                }
                let to = dir.join(&name);
                match ops::rename_noreplace(&path, &to) {
                    Ok(()) => {
                        self.typing = None;
                        for s in &mut self.selection {
                            if s.path == path {
                                s.path = to.clone();
                                s.name = name.clone();
                            }
                        }
                        self.cache = None;
                        Effect::Redraw
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                        self.say("That name is taken")
                    }
                    Err(e) => {
                        self.typing = None;
                        self.say(&format!("Couldn't rename it: {e}"))
                    }
                }
            }
            Naming::NewDrop(dir) if self.busy_with(&dir) => {
                self.typing = None;
                self.say("Wait for the move to finish")
            }
            Naming::NewDrop(dir) => match std::fs::create_dir(dir.join(&name)) {
                Ok(()) => {
                    self.typing = None;
                    self.cache = None;
                    Effect::Redraw
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    self.say("That name is taken")
                }
                Err(e) => {
                    self.typing = None;
                    self.say(&format!("Couldn't make it: {e}"))
                }
            },
            Naming::AsOneDrop(dir) => {
                if std::fs::symlink_metadata(dir.join(&name)).is_ok() {
                    return self.say("That name is taken");
                }
                self.typing = None;
                self.place(Dest::Folder(dir), Mode::Move, Some(name.into()))
            }
        }
    }

    /// A typed path: `~` is Home, a relative one starts here.
    pub fn typed_path(&self, text: &str) -> Option<PathBuf> {
        let text = text.trim_end_matches('\n');
        if text.is_empty() {
            return None;
        }
        let p = if text == "~" {
            self.home.clone()
        } else if let Some(rest) = text.strip_prefix("~/") {
            self.home.join(rest)
        } else if text.starts_with('/') {
            PathBuf::from(text)
        } else {
            self.here()?.join(text)
        };
        Some(p)
    }

    /// Go to a typed path (a file: its folder; the picker may choose it).
    fn go_to(&mut self, text: &str, now: SystemTime) -> Effect {
        let Some(path) = self.typed_path(text) else {
            return self.say("Type a path");
        };
        if let Some(e) = self.picker_go_to(&path, now) {
            return e;
        }
        let dir = if path.is_dir() {
            path
        } else if path.exists()
            && let Some(parent) = path.parent()
        {
            parent.to_path_buf()
        } else {
            return self.say("Nothing there");
        };
        self.go_to_dir(&dir, now)
    }

    fn go_to_dir(&mut self, dir: &Path, now: SystemTime) -> Effect {
        let dir = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
        self.location = Location::to(&self.home, &dir);
        self.moved(true, now)
    }

    /// Put carried things from the Trash back where they came from.
    fn put_back(&mut self) -> Effect {
        if self.busy.is_some() {
            return self.say("One thing at a time: wait for this one to finish");
        }
        let mut items = Vec::new();
        let mut picked = Vec::new();
        for p in &self.selection {
            let Some(t) = self.trash.trashed(&p.path) else {
                continue;
            };
            let (Some(dir), Some(name)) = (t.from.parent(), t.from.file_name()) else {
                continue;
            };
            items.push(Item {
                src: p.path.clone(),
                dir: dir.to_path_buf(),
                name: name.to_os_string(),
                clash: None,
            });
            picked.push(p.clone());
        }
        if items.is_empty() {
            return self.say("Pick something in the Trash to put back");
        }
        let job = Job {
            mode: Mode::Move,
            items,
            make_dir: None,
            trash: self.trash.clone(),
            force_copy: false,
            make_parents: true,
            stop: crate::model::ops::Stop::default(),
        };
        self.ask_or_run(job, picked)
    }

    fn moved(&mut self, inward: bool, now: SystemTime) -> Effect {
        self.scroll = 0.0;
        self.cache = None;
        self.bubble = None;
        self.typing = None;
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
    use crate::model::ops::Clash;
    use std::fs;

    pub(crate) struct Fixture {
        pub(crate) home: tempfile::TempDir,
        _state_dir: tempfile::TempDir,
        pub(crate) state: State,
    }

    /// The fixture with these apps (sorted by name, as loaded).
    pub(crate) fn fixture_with_apps(names: &[&str]) -> Fixture {
        let mut f = fixture();
        let mut names = names.to_vec();
        names.sort_by_key(|n| n.to_lowercase());
        f.state.apps = names.iter().map(|n| app(n, n)).collect();
        f
    }

    pub(crate) fn app(name: &str, exec: &str) -> App {
        App {
            id: format!("{name}.desktop"),
            name: name.into(),
            exec: exec.into(),
            icon: None,
            file: PathBuf::from(format!("/usr/share/applications/{name}.desktop")),
            born: SystemTime::UNIX_EPOCH,
            terminal: false,
            flatpak: None,
            mime: vec![],
        }
    }

    pub(crate) fn fixture() -> Fixture {
        let home = tempfile::tempdir().unwrap();
        fs::create_dir_all(home.path().join("Documents/School")).unwrap();
        fs::create_dir_all(home.path().join("Downloads")).unwrap();
        fs::create_dir_all(home.path().join("Music")).unwrap();
        fs::write(home.path().join("Documents/notes.txt"), "").unwrap();
        fs::write(home.path().join("todo.txt"), "").unwrap();
        fs::write(home.path().join(".hidden"), "").unwrap();
        let state_dir = tempfile::tempdir().unwrap();
        let seen = Seen::load(&state_dir.path().join("seen.tsv"));
        let trash = Trash::new(home.path().join(".local/share/Trash"));
        let state = State::new(
            None,
            home.path().to_path_buf(),
            seen,
            vec![app("Firefox", "firefox %u")],
            trash,
        );
        let mut state = state;
        state.media = home.path().join("no-media");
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
        f.state.on_action(Action::Enter(5), now);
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
            [
                "Recent",
                "Downloads",
                "Applications",
                "Trash",
                "Computer",
                "Documents",
                "Music"
            ]
        );
        assert_eq!(names(&c.files), ["todo.txt"]);
        assert_eq!(c.folders[0].place, Some(Place::Recent));
        assert_eq!(c.folders[2].place, Some(Place::Applications));
    }

    #[test]
    fn folder_drop_peeks_inside() {
        let mut f = fixture();
        let c = f.state.contents(SystemTime::now());
        assert_eq!(c.folders[5].peek, ["School", "notes.txt"]);
    }

    #[test]
    fn enter_and_ring_back() {
        let mut f = fixture();
        let now = SystemTime::now();
        assert_eq!(f.state.on_action(Action::Enter(5), now), Effect::Redraw);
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
        f.state.on_action(Action::Enter(5), now);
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
            Effect::Spawn("xdg-open".into(), vec![todo.clone().into()])
        );
        assert_eq!(f.state.seen.get(&todo), Some(now));
        assert_eq!(f.state.contents(now).files[0].glow, 0.0);
    }

    #[test]
    fn a_non_utf8_name_is_opened_as_it_is() {
        use std::os::unix::ffi::OsStrExt;
        let mut f = fixture();
        let now = SystemTime::now();
        let odd = f
            .home
            .path()
            .join(std::ffi::OsStr::from_bytes(b"caf\xe9.txt"));
        fs::write(&odd, "").unwrap();
        f.state.refresh();
        let i = f
            .state
            .contents(now)
            .files
            .iter()
            .position(|s| s.path.as_ref() == Some(&odd))
            .unwrap();
        assert_eq!(
            f.state.on_action(Action::Open(i), now),
            Effect::Spawn("xdg-open".into(), vec![odd.into()])
        );
    }

    #[test]
    fn a_launch_that_fails_leaves_the_glow_and_says_so() {
        let mut f = fixture();
        let now = SystemTime::now();
        let todo = f.home.path().join("todo.txt");
        f.state.on_action(Action::Open(0), now);
        f.state.launched("xdg-open", false);
        assert_eq!(f.state.seen.get(&todo), None);
        assert_eq!(f.state.message.as_deref(), Some("Couldn't start xdg-open"));
        // Seen before: that time comes back.
        let before = now - Duration::from_secs(60);
        f.state.seen.mark(&todo, before);
        f.state.on_action(Action::Open(0), now);
        f.state.launched("xdg-open", false);
        assert_eq!(f.state.seen.get(&todo), Some(before));
        // A launch that works keeps it seen.
        f.state.on_action(Action::Open(0), now);
        assert_eq!(f.state.launched("xdg-open", true), Effect::None);
        assert_eq!(f.state.seen.get(&todo), Some(now));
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
            Trash::new(f.home.path().join("Trash")),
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
        f.state.on_action(Action::Enter(5), now);
        assert_eq!(f.state.zoom_progress(now), 0.0);
        assert_eq!(f.state.zoom_progress(now + ZOOM_TIME), 1.0);
        let half = f.state.zoom_progress(now + ZOOM_TIME / 2);
        assert!(half > 0.0 && half < 1.0);
    }

    // ---- F2: moving things ----

    /// Run a job the state handed out, as the worker would.
    pub(crate) fn finish(
        f: &mut Fixture,
        e: Effect,
        now: SystemTime,
    ) -> crate::model::ops::Outcome {
        let Effect::Run(job) = e else {
            panic!("expected a job, got {e:?}");
        };
        let out = ops::run(&job, &mut |_| {});
        f.state.on_report(Report::Done(out.clone()), now);
        out
    }

    pub(crate) fn file_index(f: &mut Fixture, name: &str) -> usize {
        let now = SystemTime::now();
        f.state
            .contents(now)
            .files
            .iter()
            .position(|s| s.name == name)
            .unwrap_or_else(|| panic!("no {name}"))
    }

    pub(crate) fn folder_index(f: &mut Fixture, name: &str) -> usize {
        let now = SystemTime::now();
        f.state
            .contents(now)
            .folders
            .iter()
            .position(|s| s.name == name)
            .unwrap_or_else(|| panic!("no {name}"))
    }

    pub(crate) fn go_into(f: &mut Fixture, name: &str, now: SystemTime) -> SystemTime {
        let i = folder_index(f, name);
        f.state.on_action(Action::Enter(i), now);
        now + ZOOM_TIME
    }

    pub(crate) fn picked_names(f: &Fixture) -> Vec<&str> {
        f.state.selection.iter().map(|p| p.name.as_str()).collect()
    }

    #[test]
    fn pick_toggles_and_survives_travel() {
        let mut f = fixture();
        let now = SystemTime::now();
        let todo = file_index(&mut f, "todo.txt");
        f.state.on_action(Action::PickFile(todo), now);
        let docs = folder_index(&mut f, "Documents");
        f.state.on_action(Action::PickFolder(docs), now);
        assert_eq!(picked_names(&f), ["todo.txt", "Documents"]);
        let now = go_into(&mut f, "Documents", now);
        let now = go_into(&mut f, "School", now);
        f.state.on_action(Action::Ring(0), now);
        assert_eq!(f.state.selection.len(), 2, "travels with you");
        f.state.on_action(Action::PickFile(todo), now + ZOOM_TIME);
        assert_eq!(picked_names(&f), ["Documents"]);
        f.state.on_action(Action::Unpick(0), now);
        assert!(f.state.selection.is_empty());
    }

    #[test]
    fn special_drops_cant_be_picked() {
        let mut f = fixture();
        let now = SystemTime::now();
        for name in ["Recent", "Downloads", "Applications", "Trash"] {
            let i = folder_index(&mut f, name);
            f.state.on_action(Action::PickFolder(i), now);
            assert!(f.state.selection.is_empty(), "{name}");
            assert!(f.state.message.is_some());
        }
    }

    #[test]
    fn let_go_and_esc_clear() {
        let mut f = fixture();
        let now = SystemTime::now();
        f.state.on_action(Action::PickFile(0), now);
        f.state.on_action(Action::LetGo, now);
        assert!(f.state.selection.is_empty());
        let now = go_into(&mut f, "Documents", now);
        f.state.on_action(Action::PickFile(0), now);
        f.state.on_action(Action::EmptySpot(10.0, 10.0), now);
        // Esc closes the bubble first, then lets go, then goes up.
        f.state.on_action(Action::Escape, now);
        assert!(f.state.bubble.is_none());
        assert_eq!(f.state.selection.len(), 1);
        f.state.on_action(Action::Escape, now);
        assert!(f.state.selection.is_empty());
        assert_eq!(f.state.location.names(), ["Home", "Documents"]);
        f.state.on_action(Action::Escape, now);
        assert_eq!(f.state.location.names(), ["Home"]);
    }

    #[test]
    fn place_one_by_one_runs_a_move_job() {
        let mut f = fixture();
        let now = SystemTime::now();
        let todo = file_index(&mut f, "todo.txt");
        f.state.on_action(Action::PickFile(todo), now);
        let now = go_into(&mut f, "Documents", now);
        f.state.on_action(Action::EmptySpot(50.0, 60.0), now);
        let b = f.state.bubble.clone().unwrap();
        assert_eq!(
            b.choices,
            [Choice::OneByOne, Choice::AsOneDrop, Choice::CopyHere]
        );
        assert_eq!((b.x, b.y), (50.0, 60.0));
        let e = f.state.on_action(Action::Choose(Choice::OneByOne), now);
        assert!(
            f.state.selection.is_empty(),
            "carried things go with the job"
        );
        assert!(f.state.busy.is_some());
        let out = finish(&mut f, e, now);
        assert_eq!(out.error, None);
        let moved = f.home.path().join("Documents/todo.txt");
        assert!(moved.exists());
        assert!(!f.home.path().join("todo.txt").exists());
        assert!(f.state.busy.is_none());
        assert_eq!(f.state.seen.get(&moved), Some(now), "moving ends the glow");
        assert!(names(&f.state.contents(now).files).contains(&"todo.txt"));
    }

    #[test]
    fn copy_here_runs_copy() {
        let mut f = fixture();
        let now = SystemTime::now();
        f.state.on_action(Action::PickFile(0), now);
        let now = go_into(&mut f, "Documents", now);
        f.state.on_action(Action::EmptySpot(0.0, 0.0), now);
        let e = f.state.on_action(Action::Choose(Choice::CopyHere), now);
        finish(&mut f, e, now);
        assert!(f.home.path().join("todo.txt").exists());
        assert!(f.home.path().join("Documents/todo.txt").exists());
    }

    #[test]
    fn as_one_drop_asks_name_then_runs() {
        let mut f = fixture();
        let now = SystemTime::now();
        f.state.on_action(Action::PickFile(0), now);
        let now = go_into(&mut f, "Documents", now);
        let notes = file_index(&mut f, "notes.txt");
        f.state.on_action(Action::PickFile(notes), now);
        f.state.on_action(Action::EmptySpot(5.0, 6.0), now);
        assert_eq!(
            f.state.on_action(Action::Choose(Choice::AsOneDrop), now),
            Effect::Redraw
        );
        let t = f.state.typing.clone().unwrap();
        assert_eq!(t.at, Some((5.0, 6.0)));
        // A taken name keeps the field open.
        f.state.on_action(Action::Type("School".into()), now);
        f.state.on_action(Action::Confirm, now);
        assert!(f.state.typing.is_some());
        assert_eq!(f.state.message.as_deref(), Some("That name is taken"));
        for _ in 0..6 {
            f.state.on_action(Action::Erase, now);
        }
        f.state.on_action(Action::Type("Both".into()), now);
        let e = f.state.on_action(Action::Confirm, now);
        let out = finish(&mut f, e, now);
        assert_eq!(out.error, None);
        let both = f.home.path().join("Documents/Both");
        assert!(both.join("todo.txt").exists());
        assert!(both.join("notes.txt").exists());
    }

    #[test]
    fn put_in_moves_inside_drop() {
        let mut f = fixture();
        let now = SystemTime::now();
        f.state.on_action(Action::PickFile(0), now);
        let docs = folder_index(&mut f, "Documents");
        let c = f.state.contents(now).clone();
        assert!(f.state.accepts(&c.folders[docs]));
        let (trash, recent) = (
            folder_index(&mut f, "Trash"),
            folder_index(&mut f, "Recent"),
        );
        assert!(f.state.accepts(&c.folders[trash]));
        assert!(!f.state.accepts(&c.folders[recent]));
        let e = f.state.on_action(Action::PutIn(docs), now);
        finish(&mut f, e, now);
        assert!(f.home.path().join("Documents/todo.txt").exists());
    }

    #[test]
    fn picked_folder_has_no_put_in_and_cant_go_in_itself() {
        let mut f = fixture();
        let now = SystemTime::now();
        let docs = folder_index(&mut f, "Documents");
        f.state.on_action(Action::PickFolder(docs), now);
        let c = f.state.contents(now).clone();
        assert!(!f.state.accepts(&c.folders[docs]));
        let now = go_into(&mut f, "Documents", now);
        let e = f.state.on_action(Action::PutIn(0), now); // School
        assert_eq!(e, Effect::Redraw);
        assert!(
            f.state
                .message
                .as_deref()
                .unwrap()
                .contains("inside itself")
        );
        assert_eq!(f.state.selection.len(), 1);
        assert!(f.home.path().join("Documents/School").is_dir());
    }

    #[test]
    fn recent_and_applications_refuse() {
        let mut f = fixture();
        let now = SystemTime::now();
        f.state.on_action(Action::PickFile(0), now);
        let now = go_into(&mut f, "Recent", now);
        f.state.on_action(Action::EmptySpot(0.0, 0.0), now);
        assert!(f.state.bubble.is_none());
        assert_eq!(
            f.state.message.as_deref(),
            Some("Recent isn't a real folder")
        );
        f.state.on_action(Action::Up, now);
        let now = go_into(&mut f, "Applications", now + ZOOM_TIME);
        f.state.on_action(Action::EmptySpot(0.0, 0.0), now);
        assert_eq!(
            f.state.message.as_deref(),
            Some("Only apps live in Applications")
        );
        f.state.on_action(Action::Ring(0), now);
        let i = folder_index(&mut f, "Recent");
        f.state.on_action(Action::PutIn(i), now + ZOOM_TIME);
        assert_eq!(
            f.state.message.as_deref(),
            Some("Recent isn't a real folder")
        );
        assert!(f.home.path().join("todo.txt").exists());
    }

    #[test]
    fn apps_stay_in_applications() {
        let mut f = fixture();
        let now = SystemTime::now();
        let now = go_into(&mut f, "Applications", now);
        f.state.on_action(Action::PickFile(0), now);
        assert_eq!(picked_names(&f), ["Firefox"]);
        f.state.on_action(Action::Ring(0), now);
        let now = now + ZOOM_TIME;
        let e = {
            let i = folder_index(&mut f, "Documents");
            f.state.on_action(Action::PutIn(i), now)
        };
        assert_eq!(e, Effect::Redraw);
        assert_eq!(
            f.state.message.as_deref(),
            Some("Apps stay in Applications")
        );
        assert_eq!(f.state.on_action(Action::TrashIt, now), Effect::Redraw);
        assert_eq!(
            f.state.message.as_deref(),
            Some("Apps stay in Applications")
        );
        // With a file too: the file goes, the app stays carried.
        {
            let i = file_index(&mut f, "todo.txt");
            f.state.on_action(Action::PickFile(i), now)
        };
        let e = {
            let i = folder_index(&mut f, "Documents");
            f.state.on_action(Action::PutIn(i), now)
        };
        assert_eq!(
            f.state.message.as_deref(),
            Some("Apps stay in Applications")
        );
        finish(&mut f, e, now);
        assert!(f.home.path().join("Documents/todo.txt").exists());
        assert_eq!(picked_names(&f), ["Firefox"]);
    }

    #[test]
    fn clash_asks_then_runs_with_answers() {
        let mut f = fixture();
        let now = SystemTime::now();
        fs::write(f.home.path().join("notes.txt"), "home").unwrap();
        fs::write(f.home.path().join("a.txt"), "home a").unwrap();
        fs::write(f.home.path().join("Documents/a.txt"), "docs a").unwrap();
        f.state.refresh();
        {
            let i = file_index(&mut f, "notes.txt");
            f.state.on_action(Action::PickFile(i), now)
        };
        {
            let i = file_index(&mut f, "a.txt");
            f.state.on_action(Action::PickFile(i), now)
        };
        {
            let i = file_index(&mut f, "todo.txt");
            f.state.on_action(Action::PickFile(i), now)
        };
        let docs = folder_index(&mut f, "Documents");
        assert_eq!(f.state.on_action(Action::PutIn(docs), now), Effect::Redraw);
        let ask = f.state.ask.as_ref().unwrap();
        assert_eq!((ask.name(), ask.left()), ("notes.txt".into(), 2));
        assert!(f.state.busy.is_none(), "nothing runs before the answers");
        f.state.on_action(Action::Answer(Clash::KeepBoth), now);
        assert_eq!(f.state.ask.as_ref().unwrap().name(), "a.txt");
        let e = f.state.on_action(Action::Answer(Clash::Skip), now);
        assert!(f.state.ask.is_none());
        let out = finish(&mut f, e, now);
        assert_eq!(out.error, None);
        let d = f.home.path().join("Documents");
        assert_eq!(fs::read_to_string(d.join("notes (2).txt")).unwrap(), "home");
        assert_eq!(fs::read_to_string(d.join("a.txt")).unwrap(), "docs a");
        assert!(f.home.path().join("a.txt").exists(), "skipped stays");
        assert!(d.join("todo.txt").exists());
    }

    #[test]
    fn clash_for_all() {
        let mut f = fixture();
        let now = SystemTime::now();
        for n in ["x", "y", "z"] {
            fs::write(f.home.path().join(n), "new").unwrap();
            fs::write(f.home.path().join("Documents").join(n), "old").unwrap();
        }
        f.state.refresh();
        for n in ["x", "y", "z"] {
            {
                let i = file_index(&mut f, n);
                f.state.on_action(Action::PickFile(i), now)
            };
        }
        {
            let i = folder_index(&mut f, "Documents");
            f.state.on_action(Action::PutIn(i), now)
        };
        f.state.on_action(Action::Answer(Clash::Skip), now);
        f.state.on_action(Action::ForAll, now);
        assert!(f.state.ask.as_ref().unwrap().for_all);
        let e = f.state.on_action(Action::Answer(Clash::Replace), now);
        finish(&mut f, e, now);
        let d = f.home.path().join("Documents");
        assert_eq!(fs::read_to_string(d.join("x")).unwrap(), "old");
        assert_eq!(fs::read_to_string(d.join("y")).unwrap(), "new");
        assert_eq!(fs::read_to_string(d.join("z")).unwrap(), "new");
        // The replaced ones went to the Trash.
        let trashed: Vec<String> = f.state.trash.list().into_iter().map(|t| t.name).collect();
        assert!(trashed.contains(&"y".to_string()) && trashed.contains(&"z".to_string()));
    }

    #[test]
    fn esc_on_clash_cancels_all() {
        let mut f = fixture();
        let now = SystemTime::now();
        fs::write(f.home.path().join("Documents/todo.txt"), "old").unwrap();
        f.state.on_action(Action::PickFile(0), now);
        {
            let i = folder_index(&mut f, "Documents");
            f.state.on_action(Action::PutIn(i), now)
        };
        assert!(f.state.ask.is_some());
        f.state.on_action(Action::Escape, now);
        assert!(f.state.ask.is_none());
        assert_eq!(f.state.selection.len(), 1, "still carried");
        assert!(f.home.path().join("todo.txt").exists());
    }

    #[test]
    fn one_job_at_a_time() {
        let mut f = fixture();
        let now = SystemTime::now();
        f.state.on_action(Action::PickFile(0), now);
        let docs = folder_index(&mut f, "Documents");
        let e = f.state.on_action(Action::PutIn(docs), now);
        assert!(matches!(e, Effect::Run(_)));
        f.state.on_action(Action::PickFolder(docs), now);
        let downloads = folder_index(&mut f, "Downloads");
        assert_eq!(
            f.state.on_action(Action::PutIn(downloads), now),
            Effect::Redraw
        );
        assert!(
            f.state
                .message
                .as_deref()
                .unwrap()
                .contains("One thing at a time")
        );
        f.state.on_report(Report::Progress(0.5), now);
        assert_eq!(f.state.busy.as_ref().unwrap().progress, 0.5);
    }

    #[test]
    fn report_done_unpicks_and_keeps_left() {
        let mut f = fixture();
        let now = SystemTime::now();
        f.state.on_action(Action::PickFile(0), now);
        fs::write(f.home.path().join("b.txt"), "").unwrap();
        f.state.refresh();
        {
            let i = file_index(&mut f, "b.txt");
            f.state.on_action(Action::PickFile(i), now)
        };
        let e = {
            let i = folder_index(&mut f, "Documents");
            f.state.on_action(Action::PutIn(i), now)
        };
        let Effect::Run(job) = e else { panic!() };
        let left = job.items[1].src.clone();
        f.state.on_report(
            Report::Done(crate::model::ops::Outcome {
                done: vec![(job.items[0].src.clone(), PathBuf::from("/x"))],
                skipped: vec![],
                left: vec![left.clone()],
                error: Some("Couldn't move b.txt: no".into()),
            }),
            now,
        );
        assert_eq!(f.state.selection.len(), 1);
        assert_eq!(f.state.selection[0].path, left);
        assert_eq!(f.state.message.as_deref(), Some("Couldn't move b.txt: no"));
    }

    #[test]
    fn rename_in_place() {
        let mut f = fixture();
        let now = SystemTime::now();
        f.state.on_action(Action::PickFile(0), now);
        f.state.on_action(Action::Rename, now);
        let t = f.state.typing.clone().unwrap();
        assert_eq!(t.text, "todo.txt");
        assert_eq!(t.at, None, "typed over the item itself");
        for _ in 0..4 {
            f.state.on_action(Action::Erase, now);
        }
        f.state.on_action(Action::Type("/x".into()), now);
        f.state.on_action(Action::Confirm, now);
        assert!(f.state.typing.is_some(), "a / keeps the field open");
        f.state.on_action(Action::Erase, now);
        f.state.on_action(Action::Erase, now);
        f.state.on_action(Action::Type(".md".into()), now);
        f.state.on_action(Action::Confirm, now);
        assert!(f.state.typing.is_none());
        assert!(f.home.path().join("todo.md").exists());
        assert_eq!(f.state.selection[0].path, f.home.path().join("todo.md"));
        // Renaming onto an existing name is refused, field stays.
        f.state.on_action(Action::Rename, now);
        f.state.typing.as_mut().unwrap().text = "Documents".into();
        f.state.on_action(Action::Confirm, now);
        assert_eq!(f.state.message.as_deref(), Some("That name is taken"));
        assert!(f.home.path().join("todo.md").exists());
        f.state.on_action(Action::Escape, now);
        assert!(f.state.typing.is_none());
    }

    #[test]
    fn rename_needs_one_here() {
        let mut f = fixture();
        let now = SystemTime::now();
        f.state.on_action(Action::Rename, now);
        assert!(f.state.typing.is_none());
        f.state.on_action(Action::PickFile(0), now);
        let now = go_into(&mut f, "Documents", now);
        f.state.on_action(Action::Rename, now);
        assert!(f.state.typing.is_none(), "not in this folder");
        assert!(f.state.message.is_some());
    }

    #[test]
    fn new_drop() {
        let mut f = fixture();
        let now = SystemTime::now();
        f.state.on_action(Action::EmptySpot(1.0, 2.0), now);
        assert_eq!(f.state.bubble.as_ref().unwrap().choices, [Choice::NewDrop]);
        f.state.on_action(Action::Choose(Choice::NewDrop), now);
        f.state.on_action(Action::Type("Ideas".into()), now);
        assert_eq!(f.state.on_action(Action::Confirm, now), Effect::Redraw);
        assert!(f.home.path().join("Ideas").is_dir());
        assert!(names(&f.state.contents(now).folders).contains(&"Ideas"));
    }

    #[test]
    fn trash_and_put_back() {
        let mut f = fixture();
        let now = SystemTime::now();
        let now = go_into(&mut f, "Documents", now);
        f.state.on_action(Action::PickFile(0), now);
        let e = f.state.on_action(Action::TrashIt, now);
        finish(&mut f, e, now);
        let notes = f.home.path().join("Documents/notes.txt");
        assert!(!notes.exists());
        f.state.on_action(Action::Ring(0), now);
        let now = go_into(&mut f, "Trash", now + ZOOM_TIME);
        let c = f.state.contents(now);
        assert_eq!(names(&c.files), ["notes.txt"]);
        assert_eq!(c.files[0].peek, ["from Home › Documents"]);
        // Inside the Trash nothing is placed or renamed, only put back.
        f.state.on_action(Action::PickFile(0), now);
        f.state.on_action(Action::Rename, now);
        assert!(f.state.typing.is_none());
        let e = f.state.on_action(Action::PutBack, now);
        finish(&mut f, e, now);
        assert!(notes.exists());
        assert!(f.state.trash.list().is_empty());
    }

    #[test]
    fn placing_in_trash_throws_away() {
        let mut f = fixture();
        let now = SystemTime::now();
        f.state.on_action(Action::PickFile(0), now);
        let now = go_into(&mut f, "Trash", now);
        f.state.on_action(Action::EmptySpot(0.0, 0.0), now);
        assert_eq!(f.state.bubble.as_ref().unwrap().choices, [Choice::OneByOne]);
        let e = f.state.on_action(Action::Choose(Choice::OneByOne), now);
        finish(&mut f, e, now);
        assert!(!f.home.path().join("todo.txt").exists());
        assert_eq!(names(&f.state.contents(now).files), ["todo.txt"]);
    }

    #[test]
    fn put_back_onto_existing_asks() {
        let mut f = fixture();
        let now = SystemTime::now();
        f.state.on_action(Action::PickFile(0), now);
        let e = f.state.on_action(Action::TrashIt, now);
        finish(&mut f, e, now);
        fs::write(f.home.path().join("todo.txt"), "new one").unwrap();
        let now = go_into(&mut f, "Trash", now);
        f.state.on_action(Action::PickFile(0), now);
        f.state.on_action(Action::PutBack, now);
        assert_eq!(f.state.ask.as_ref().unwrap().name(), "todo.txt");
        let e = f.state.on_action(Action::Answer(Clash::KeepBoth), now);
        finish(&mut f, e, now);
        assert_eq!(
            fs::read_to_string(f.home.path().join("todo.txt")).unwrap(),
            "new one"
        );
        assert!(f.home.path().join("todo (2).txt").exists());
    }

    #[test]
    fn copy_path_joins_lines() {
        let mut f = fixture();
        let now = SystemTime::now();
        f.state.on_action(Action::PickFile(0), now);
        {
            let i = folder_index(&mut f, "Documents");
            f.state.on_action(Action::PickFolder(i), now)
        };
        let e = f.state.on_action(Action::CopyPath, now);
        let h = f.home.path();
        assert_eq!(
            e,
            Effect::Copy(format!(
                "{}\n{}",
                h.join("todo.txt").display(),
                h.join("Documents").display()
            ))
        );
    }

    #[test]
    fn double_click_keeps_selection() {
        // The app sends Pick, Pick, Open for a double-click.
        let mut f = fixture();
        let now = SystemTime::now();
        f.state.on_action(Action::PickFile(0), now);
        f.state.on_action(Action::PickFile(0), now);
        assert!(matches!(
            f.state.on_action(Action::Open(0), now),
            Effect::Spawn(..)
        ));
        assert!(f.state.selection.is_empty());
    }

    #[test]
    fn carried_folder_takes_its_carried_children_along() {
        let mut f = fixture();
        let now = SystemTime::now();
        {
            let i = folder_index(&mut f, "Documents");
            f.state.on_action(Action::PickFolder(i), now)
        };
        let now = go_into(&mut f, "Documents", now);
        f.state.on_action(Action::PickFile(0), now); // notes.txt
        f.state.on_action(Action::Ring(0), now);
        let now = now + ZOOM_TIME;
        let e = {
            let i = folder_index(&mut f, "Downloads");
            f.state.on_action(Action::PutIn(i), now)
        };
        let out = finish(&mut f, e, now);
        assert_eq!(out.error, None);
        assert!(f.home.path().join("Downloads/Documents/notes.txt").exists());
        assert!(f.state.selection.is_empty());
    }

    #[test]
    fn choose_only_what_the_bubble_offers() {
        let mut f = fixture();
        let now = SystemTime::now();
        f.state.on_action(Action::EmptySpot(1.0, 1.0), now);
        f.state.on_action(Action::Choose(Choice::AsOneDrop), now);
        assert!(f.state.typing.is_none());
        assert_eq!(
            f.state.on_action(Action::Choose(Choice::CopyHere), now),
            Effect::None
        );
    }

    #[test]
    fn put_in_on_trash_drop_throws_away() {
        let mut f = fixture();
        let now = SystemTime::now();
        f.state.on_action(Action::PickFile(0), now);
        let i = folder_index(&mut f, "Trash");
        let e = f.state.on_action(Action::PutIn(i), now);
        let Effect::Run(job) = &e else {
            panic!("{e:?}")
        };
        assert_eq!(job.mode, Mode::Trash);
        finish(&mut f, e, now);
        assert!(!f.home.path().join("todo.txt").exists());
        assert_eq!(f.state.trash.list()[0].name, "todo.txt");
    }

    #[test]
    fn rename_refused_inside_a_trashed_folder() {
        let mut f = fixture();
        let now = SystemTime::now();
        let i = folder_index(&mut f, "Documents");
        f.state.on_action(Action::PickFolder(i), now);
        let e = f.state.on_action(Action::TrashIt, now);
        finish(&mut f, e, now);
        let now = go_into(&mut f, "Trash", now);
        let now = go_into(&mut f, "Documents", now);
        f.state.on_action(Action::PickFile(0), now);
        assert_eq!(f.state.renamable(), Err(TRASH_FIXED));
    }

    #[test]
    fn things_inside_a_left_folder_stay_carried() {
        let mut f = fixture();
        let now = SystemTime::now();
        let i = folder_index(&mut f, "Documents");
        f.state.on_action(Action::PickFolder(i), now);
        let now = go_into(&mut f, "Documents", now);
        f.state.on_action(Action::PickFile(0), now);
        f.state.on_action(Action::Ring(0), now);
        let now = now + ZOOM_TIME;
        let i = folder_index(&mut f, "Downloads");
        let e = f.state.on_action(Action::PutIn(i), now);
        let Effect::Run(job) = e else { panic!() };
        assert_eq!(job.items.len(), 1, "notes.txt travels inside Documents");
        f.state.on_report(
            Report::Done(crate::model::ops::Outcome {
                left: vec![job.items[0].src.clone()],
                error: Some("no".into()),
                ..Default::default()
            }),
            now,
        );
        assert_eq!(picked_names(&f), ["Documents", "notes.txt"]);
    }

    #[test]
    fn clicks_mean_what_was_drawn() {
        // A refresh or a finished job between drawing and the click must
        // not shift which item an index means.
        let mut f = fixture();
        let now = SystemTime::now();
        let drawn = f.state.shown(now);
        assert_eq!(names(&drawn.files), ["todo.txt"]);
        let i = folder_index(&mut f, "Documents");
        std::thread::sleep(Duration::from_millis(20));
        fs::write(f.home.path().join("a.txt"), "").unwrap();
        fs::create_dir(f.home.path().join("AAA")).unwrap();
        f.state.refresh();
        f.state.on_report(Report::Done(Default::default()), now);
        f.state.on_action(Action::PickFile(0), now);
        f.state.on_action(Action::PickFolder(i), now);
        assert_eq!(picked_names(&f), ["todo.txt", "Documents"]);
        f.state.on_action(Action::Unpick(1), now);
        let e = f.state.on_action(Action::PutIn(i), now);
        let Effect::Run(job) = e else { panic!("{e:?}") };
        assert_eq!(job.items[0].dir, f.home.path().join("Documents"));
    }

    #[test]
    fn same_names_among_carried_offer_no_replace() {
        let mut f = fixture();
        let now = SystemTime::now();
        fs::write(f.home.path().join("notes.txt"), "home").unwrap();
        fs::write(f.home.path().join("Downloads/notes.txt"), "dl").unwrap();
        f.state.refresh();
        let i = file_index(&mut f, "notes.txt");
        f.state.on_action(Action::PickFile(i), now);
        let now = go_into(&mut f, "Downloads", now);
        f.state.on_action(Action::PickFile(0), now);
        f.state.on_action(Action::Ring(0), now);
        let now = now + ZOOM_TIME;
        let i = folder_index(&mut f, "Music");
        f.state.on_action(Action::PutIn(i), now);
        let ask = f.state.ask.as_ref().unwrap();
        assert!(ask.among());
        assert_eq!(
            f.state.on_action(Action::Answer(Clash::Replace), now),
            Effect::None
        );
        assert!(f.state.ask.is_some(), "Replace isn't offered here");
        let e = f.state.on_action(Action::Answer(Clash::KeepBoth), now);
        finish(&mut f, e, now);
        let m = f.home.path().join("Music");
        assert_eq!(fs::read_to_string(m.join("notes.txt")).unwrap(), "home");
        assert_eq!(fs::read_to_string(m.join("notes (2).txt")).unwrap(), "dl");
    }

    #[test]
    fn leaving_the_trash_takes_the_original_name() {
        let mut f = fixture();
        let now = SystemTime::now();
        fs::write(f.home.path().join("Music/todo.txt"), "music").unwrap();
        f.state.on_action(Action::PickFile(0), now);
        let e = f.state.on_action(Action::TrashIt, now);
        finish(&mut f, e, now);
        let now = go_into(&mut f, "Music", now);
        f.state.on_action(Action::PickFile(0), now);
        let e = f.state.on_action(Action::TrashIt, now);
        finish(&mut f, e, now);
        f.state.on_action(Action::Ring(0), now);
        let now = go_into(&mut f, "Trash", now + ZOOM_TIME);
        f.state.on_action(Action::PickFile(0), now);
        f.state.on_action(Action::PickFile(1), now);
        f.state.on_action(Action::Ring(0), now);
        let now = now + ZOOM_TIME;
        let i = folder_index(&mut f, "Documents");
        let e = f.state.on_action(Action::PutIn(i), now);
        assert!(f.state.ask.as_ref().unwrap().among());
        let _ = e;
        let e = f.state.on_action(Action::Answer(Clash::KeepBoth), now);
        finish(&mut f, e, now);
        let d = f.home.path().join("Documents");
        assert!(d.join("todo.txt").exists());
        assert!(d.join("todo (2).txt").exists());
        assert!(!d.join("todo.2.txt").exists());
        assert!(f.state.trash.list().is_empty());
    }

    #[test]
    fn rename_keeps_spaces_but_not_only_spaces() {
        let mut f = fixture();
        let now = SystemTime::now();
        f.state.on_action(Action::PickFile(0), now);
        f.state.on_action(Action::Rename, now);
        f.state.typing.as_mut().unwrap().text = "   ".into();
        f.state.on_action(Action::Confirm, now);
        assert!(f.state.typing.is_some());
        f.state.typing.as_mut().unwrap().text = " a b ".into();
        f.state.on_action(Action::Confirm, now);
        assert!(f.home.path().join(" a b ").exists());
    }

    #[test]
    fn no_rename_or_new_drop_in_what_is_being_moved() {
        let mut f = fixture();
        let now = SystemTime::now();
        let docs = f.home.path().join("Documents");
        let now = go_into(&mut f, "Documents", now);
        f.state.on_action(Action::PickFile(0), now);
        f.state.busy = Some(Busy {
            progress: 0.1,
            verb: "Moving",
            picked: vec![Picked {
                path: docs.clone(),
                name: "Documents".into(),
                folder: true,
                app: false,
                group: false,
            }],
        });
        f.state.on_action(Action::Rename, now);
        assert!(f.state.typing.is_none());
        assert!(f.state.message.is_some());
        f.state.selection.clear();
        f.state.on_action(Action::EmptySpot(1.0, 1.0), now);
        f.state.on_action(Action::Choose(Choice::NewDrop), now);
        f.state.on_action(Action::Type("X".into()), now);
        f.state.on_action(Action::Confirm, now);
        assert!(!docs.join("X").exists());
    }

    #[test]
    fn the_trash_reached_through_a_link_is_still_the_trash() {
        let mut f = fixture();
        let now = SystemTime::now();
        fs::create_dir_all(f.state.trash.files()).unwrap();
        std::os::unix::fs::symlink(f.state.trash.files(), f.home.path().join("T")).unwrap();
        f.state.on_action(Action::PickFile(0), now);
        f.state
            .location
            .enter(Place::Folder(f.home.path().join("T")));
        f.state.refresh();
        f.state.on_action(Action::EmptySpot(1.0, 1.0), now);
        assert_eq!(f.state.message.as_deref(), Some(TRASH_FIXED));
    }
}
