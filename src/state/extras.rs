//! The extras: Open with…, type-anywhere search and Peek.

use std::{path::PathBuf, sync::Arc, time::SystemTime};

use super::{Effect, State};
use crate::model::{
    apps::{TERMINAL, exec_with},
    openwith,
    peek::Peek,
    place::Location,
    search::{self, Entry},
};

/// "Open with…": the apps offered for one file.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenWith {
    pub path: PathBuf,
    pub name: String,
    /// The file's type (None: not known, so it can't get a default).
    pub mime: Option<String>,
    /// The apps that say they open it (desktop ids: the app list can be
    /// read again while this is open).
    pub suited: Vec<String>,
    /// Every app is offered, not just the suited ones.
    pub all: bool,
    /// The first row shown (paging through a long list).
    pub first: usize,
    /// Make the chosen app the default for this type.
    pub make_default: bool,
    /// The current default's desktop id.
    pub default: Option<String>,
}

impl OpenWith {
    /// The apps offered, in order (indices into `apps` as it is now).
    pub fn offered(&self, apps: &[crate::model::apps::App]) -> Vec<usize> {
        if self.all {
            (0..apps.len()).collect()
        } else {
            self.suited
                .iter()
                .filter_map(|id| apps.iter().position(|a| &a.id == id))
                .collect()
        }
    }
}

/// What can be done in the Open with list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum With {
    /// Open the list for the one carried file.
    Start,
    /// Open the file with this app (index into the app list).
    App(usize),
    /// Show the next rows (this many were shown).
    More(usize),
    /// Every app / just the suited ones.
    All,
    /// Toggle "always use it for this type".
    Default,
}

/// Type-anywhere search, while letters are typed.
#[derive(Debug, Clone, PartialEq)]
pub struct Search {
    pub query: String,
    /// Where it flies to, best first.
    pub hits: Vec<Hit>,
    /// The hit Enter flies to.
    pub chosen: usize,
    /// The names to search (None: still being gathered).
    pub index: Option<Arc<Vec<Entry>>>,
    /// What the index covers: these folders, hidden names or not.
    pub roots: Vec<PathBuf>,
    pub hidden: bool,
    /// Every folder that holds a match somewhere inside (they light too).
    pub holding: std::collections::HashSet<PathBuf>,
}

/// Something search found.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub name: String,
    pub path: PathBuf,
    pub folder: bool,
    /// Where it is ("Home › Documents").
    pub trail: String,
}

/// Peek: a quick look inside one file.
#[derive(Debug, Clone, PartialEq)]
pub struct PeekView {
    pub path: PathBuf,
    pub name: String,
    /// None while it is being read.
    pub content: Option<Peek>,
    /// Text: the first line shown.
    pub line: usize,
}

/// A line of peeked text is this high (scrolling moves by lines).
pub const PEEK_LINE: f32 = 15.0;

/// How brightly a drop holding a match lights.
pub const HOLDS: f32 = 0.6;
/// Matches whose folders light, at most.
const HOLDING: usize = 5000;

/// Results shown at most.
pub const HITS: usize = 5;

impl State {
    /// Peek at file `i` here, or (None) at the one carried file.
    pub(super) fn start_peek(&mut self, i: Option<usize>, now: SystemTime) -> Effect {
        let _ = now;
        let (path, name) = match i {
            Some(i) => {
                let Some(f) = self.at_hand(now).files.get(i).cloned() else {
                    return Effect::None;
                };
                // Apps are launched, not looked inside.
                match (f.app, f.path) {
                    (None, Some(path)) => (path, f.name),
                    _ => return Effect::None,
                }
            }
            None if self.can_peek() => {
                let p = &self.selection[0];
                (p.path.clone(), p.name.clone())
            }
            None => return self.say("Pick one file to peek at"),
        };
        self.bubble = None;
        self.search = None;
        self.peek = Some(PeekView {
            path: path.clone(),
            name,
            content: None,
            line: 0,
        });
        Effect::Peek(path)
    }

    /// While peeking: what an action does (it is modal).
    pub(super) fn peeking(&mut self, a: &super::Action) -> Effect {
        use super::Action;
        match a {
            Action::Escape | Action::Dismiss | Action::Peek(_) => {
                self.peek = None;
                Effect::Redraw
            }
            Action::Scroll(dy) => {
                if let Some(p) = &mut self.peek
                    && let Some(Peek::Text { lines, .. }) = &p.content
                {
                    let step = (dy / PEEK_LINE).round() as i64;
                    let last = lines.len().saturating_sub(1) as i64;
                    p.line = (p.line as i64 + step).clamp(0, last) as usize;
                }
                Effect::Redraw
            }
            _ => Effect::None,
        }
    }

    pub(super) fn peeked(&mut self, path: PathBuf, peek: Peek) -> Effect {
        match &mut self.peek {
            Some(p) if p.path == path && p.content.is_none() => {
                p.content = Some(peek);
                Effect::Redraw
            }
            _ => Effect::None,
        }
    }

    /// How the search under way lights `s`: 1 when its name matches,
    /// `HOLDS` when something inside it does, 0 (dimmed) otherwise; None
    /// when there is no search.
    pub fn light(&self, s: &super::Shown) -> Option<f32> {
        let search = self.search.as_ref()?;
        let q = search.query.trim().to_lowercase();
        Some(if search::how_well(&s.name, &q).is_some() {
            1.0
        } else if s.path.as_ref().is_some_and(|p| search.holding.contains(p)) {
            HOLDS
        } else {
            0.0
        })
    }

    pub(super) fn search_type(&mut self, text: &str, now: SystemTime) -> Effect {
        let text: String = text.chars().filter(|c| !c.is_control()).collect();
        if let Some(s) = &mut self.search {
            s.query.push_str(&text);
            self.rehit(now);
            return Effect::Redraw;
        }
        if text.trim().is_empty() {
            return Effect::None;
        }
        let mut roots = vec![self.home.clone()];
        if let Some(here) = self.here()
            && !here.starts_with(&self.home)
        {
            roots.push(here);
        }
        let hidden = self.show_hidden;
        self.search = Some(Search {
            query: text,
            hits: Vec::new(),
            chosen: 0,
            index: None,
            roots: roots.clone(),
            hidden,
            holding: Default::default(),
        });
        self.rehit(now);
        Effect::Index { roots, hidden }
    }

    pub(super) fn search_erase(&mut self) -> Effect {
        if let Some(s) = &mut self.search {
            s.query.pop();
            if s.query.trim().is_empty() {
                self.search = None;
            } else {
                self.rehit(SystemTime::now());
            }
        }
        Effect::Redraw
    }

    pub(super) fn search_next(&mut self, step: i32) -> Effect {
        if let Some(s) = &mut self.search
            && !s.hits.is_empty()
        {
            let n = s.hits.len() as i32;
            s.chosen = (s.chosen as i32 + step).rem_euclid(n) as usize;
        }
        Effect::Redraw
    }

    /// Work out the hits again for the query as it is now: from the index
    /// once it is there, else from what is in view.
    fn rehit(&mut self, now: SystemTime) {
        let Some(s) = &self.search else { return };
        let q = s.query.trim().to_lowercase();
        let (index, roots) = (s.index.clone(), s.roots.clone());
        let here = self.here();
        let found: Vec<(String, PathBuf, bool)> = match &index {
            Some(index) => search::rank(index, &q, here.as_deref(), HITS)
                .into_iter()
                .map(|i| {
                    (
                        index[i].name.clone(),
                        index[i].path.clone(),
                        index[i].folder,
                    )
                })
                .collect(),
            None => {
                let c = self.at_hand(now);
                let mut v: Vec<(u8, bool, String, PathBuf)> = c
                    .folders
                    .iter()
                    .map(|f| (f, true))
                    .chain(c.files.iter().map(|f| (f, false)))
                    .filter(|(f, _)| f.app.is_none())
                    .filter_map(|(f, folder)| {
                        let path = f.path.clone()?;
                        let how = search::how_well(&f.name, &q)?;
                        Some((how, !folder, f.name.clone(), path))
                    })
                    .collect();
                v.sort();
                v.into_iter()
                    .take(HITS)
                    .map(|(_, file, name, path)| (name, path, !file))
                    .collect()
            }
        };
        let mut holding = std::collections::HashSet::new();
        if let Some(index) = &index {
            for i in search::rank(index, &q, None, HOLDING) {
                let mut p = index[i].path.parent();
                while let Some(dir) = p {
                    if !holding.insert(dir.to_path_buf()) || roots.iter().any(|r| r == dir) {
                        break;
                    }
                    p = dir.parent();
                }
            }
        }
        let hits: Vec<Hit> = found
            .into_iter()
            .map(|(name, path, folder)| Hit {
                trail: path.parent().map(|p| self.trail(p)).unwrap_or_default(),
                name,
                path,
                folder,
            })
            .collect();
        if let Some(s) = &mut self.search {
            s.chosen = s.chosen.min(hits.len().saturating_sub(1));
            s.hits = hits;
            s.holding = holding;
        }
    }

    /// Fly to hit `k` (Enter: the chosen one).
    pub(super) fn fly(&mut self, k: usize, now: SystemTime) -> Effect {
        let Some(hit) = self.search.as_ref().and_then(|s| s.hits.get(k)).cloned() else {
            return Effect::None;
        };
        self.search = None;
        let folder = if hit.folder {
            self.seen.mark(&hit.path, now);
            hit.path.clone()
        } else {
            let Some(parent) = hit.path.parent() else {
                return Effect::None;
            };
            self.found = Some(hit.path.clone());
            self.seek_found = true;
            parent.to_path_buf()
        };
        self.location = Location::to(&self.home, &folder);
        self.moved(true, now)
    }

    pub(super) fn indexed(
        &mut self,
        roots: Vec<PathBuf>,
        hidden: bool,
        entries: Arc<Vec<Entry>>,
    ) -> Effect {
        let Some(s) = &mut self.search else {
            return Effect::None;
        };
        if s.roots != roots || s.hidden != hidden {
            return Effect::None;
        }
        s.index = Some(entries);
        self.rehit(SystemTime::now());
        Effect::Redraw
    }

    /// Whether Peek is offered: one file carried.
    pub fn can_peek(&self) -> bool {
        self.can_open_with()
    }

    /// Whether Open with… is offered: one file carried.
    pub fn can_open_with(&self) -> bool {
        matches!(&self.selection[..], [p] if !p.folder && !p.app && !p.group)
    }

    pub(super) fn open_with(&mut self, w: With, now: SystemTime) -> Effect {
        match w {
            With::Start => {
                if !self.can_open_with() {
                    return self.say("Pick one file to open with an app");
                }
                let p = self.selection[0].clone();
                let mime = openwith::file_type(&self.mime, &p.name);
                let default = mime
                    .as_deref()
                    .and_then(|m| openwith::default_for(&self.mime_lists, m, &self.apps));
                let suited: Vec<String> = mime
                    .as_deref()
                    .map_or_else(Vec::new, |m| {
                        openwith::apps_for(&self.apps, &self.mime, m, default.as_deref())
                    })
                    .into_iter()
                    .map(|i| self.apps[i].id.clone())
                    .collect();
                self.bubble = None;
                self.open_with = Some(OpenWith {
                    all: suited.is_empty(),
                    path: p.path,
                    name: p.name,
                    mime,
                    suited,
                    first: 0,
                    make_default: false,
                    default,
                });
                Effect::Redraw
            }
            With::More(shown) => {
                if let Some(o) = &mut self.open_with {
                    let len = o.offered(&self.apps).len();
                    o.first = if o.first + shown.max(1) >= len {
                        0
                    } else {
                        o.first + shown.max(1)
                    };
                }
                Effect::Redraw
            }
            With::All => {
                if let Some(o) = &mut self.open_with {
                    // With nothing suited, every app stays offered.
                    o.all = !o.all || o.suited.is_empty();
                    o.first = 0;
                }
                Effect::Redraw
            }
            With::Default => {
                if let Some(o) = &mut self.open_with
                    && o.mime.is_some()
                {
                    o.make_default = !o.make_default;
                }
                Effect::Redraw
            }
            With::App(i) => {
                let Some(o) = self.open_with.clone() else {
                    return Effect::None;
                };
                if !o.offered(&self.apps).contains(&i) {
                    return Effect::None;
                }
                let app = self.apps[i].clone();
                let Some((program, mut args)) = exec_with(&app.exec, &o.path) else {
                    return self.say("That app can't be started");
                };
                self.open_with = None;
                self.seen.mark(&o.path, now);
                self.selection.retain(|p| p.path != o.path);
                self.cache = None;
                if o.make_default
                    && let Some(mime) = &o.mime
                {
                    self.message = Some(
                        match openwith::set_default(&self.user_mimeapps, mime, &app.id) {
                            Ok(()) => format!("{} opens these from now on", app.name),
                            Err(_) => "Couldn't make it the default".into(),
                        },
                    );
                }
                if app.terminal {
                    args.insert(0, program);
                    Effect::Spawn(TERMINAL.into(), args)
                } else {
                    Effect::Spawn(program, args)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::*;
    use super::super::{Action, Effect};
    use super::*;
    use crate::model::{mime::MimeDb, place::Place};
    use std::fs;

    fn with_fixture() -> Fixture {
        let mut f = fixture_with_apps(&["Image Viewer", "GIMP", "Text Editor", "Shell"]);
        for a in &mut f.state.apps {
            match a.name.as_str() {
                "Image Viewer" => {
                    a.mime = vec!["image/png".into()];
                    a.exec = "eog %U".into();
                }
                "GIMP" => {
                    a.mime = vec!["image/png".into()];
                    a.exec = "gimp %f".into();
                }
                "Text Editor" => a.mime = vec!["text/plain".into()],
                _ => {
                    a.exec = "htop".into();
                    a.terminal = true;
                }
            }
        }
        let db = f.home.path().join("mime");
        fs::create_dir_all(&db).unwrap();
        fs::write(
            db.join("globs2"),
            "50:image/png:*.png\n50:text/plain:*.txt\n",
        )
        .unwrap();
        f.state.mime = MimeDb::load(&[db]);
        fs::write(f.home.path().join("cat pic.png"), "x").unwrap();
        f.state.refresh();
        f
    }

    fn carry(f: &mut Fixture, name: &str, now: SystemTime) {
        let i = file_index(f, name);
        f.state.on_action(Action::PickFile(i), now);
    }

    fn app_index(f: &Fixture, name: &str) -> usize {
        f.state.apps.iter().position(|a| a.name == name).unwrap()
    }

    #[test]
    fn open_with_offered_for_one_file() {
        let mut f = with_fixture();
        let now = SystemTime::now();
        assert!(!f.state.can_open_with());
        carry(&mut f, "cat pic.png", now);
        assert!(f.state.can_open_with());
        carry(&mut f, "todo.txt", now);
        assert!(!f.state.can_open_with(), "one file only");
        let e = f.state.on_action(Action::With(With::Start), now);
        assert_eq!(e, Effect::Redraw);
        assert!(f.state.open_with.is_none());
        assert!(f.state.message.is_some());
    }

    #[test]
    fn open_with_lists_apps_and_opens() {
        let mut f = with_fixture();
        let now = SystemTime::now();
        carry(&mut f, "cat pic.png", now);
        f.state.on_action(Action::With(With::Start), now);
        let w = f.state.open_with.clone().unwrap();
        assert_eq!(w.mime.as_deref(), Some("image/png"));
        let names: Vec<_> = w
            .offered(&f.state.apps)
            .iter()
            .map(|&i| f.state.apps[i].name.clone())
            .collect();
        assert_eq!(names, ["GIMP", "Image Viewer"]);
        // Anything else waits for an answer.
        assert_eq!(f.state.on_action(Action::Up, now), Effect::None);
        let gimp = app_index(&f, "GIMP");
        let path = f.home.path().join("cat pic.png");
        let e = f.state.on_action(Action::With(With::App(gimp)), now);
        assert_eq!(
            e,
            Effect::Spawn("gimp".into(), vec![path.to_string_lossy().into_owned()])
        );
        assert!(f.state.open_with.is_none());
        assert!(f.state.selection.is_empty(), "put back down once opened");
        assert!(f.state.seen.get(&path).is_some(), "opening ends its glow");
        assert!(!f.home.path().join(".config/mimeapps.list").exists());
    }

    #[test]
    fn open_with_can_make_default() {
        let mut f = with_fixture();
        let now = SystemTime::now();
        carry(&mut f, "cat pic.png", now);
        f.state.on_action(Action::With(With::Start), now);
        f.state.on_action(Action::With(With::Default), now);
        assert!(f.state.open_with.as_ref().unwrap().make_default);
        let eog = app_index(&f, "Image Viewer");
        let e = f.state.on_action(Action::With(With::App(eog)), now);
        assert!(matches!(e, Effect::Spawn(p, _) if p == "eog"));
        let list = f.home.path().join(".config/mimeapps.list");
        assert_eq!(
            fs::read_to_string(&list).unwrap(),
            "[Default Applications]\nimage/png=Image Viewer.desktop;\n"
        );
        assert!(f.state.message.as_deref().unwrap().contains("Image Viewer"));
        // Next time it is marked and comes first.
        carry(&mut f, "cat pic.png", now);
        f.state.on_action(Action::With(With::Start), now);
        let w = f.state.open_with.clone().unwrap();
        assert_eq!(w.default.as_deref(), Some("Image Viewer.desktop"));
        assert_eq!(w.offered(&f.state.apps)[0], eog);
    }

    #[test]
    fn open_with_all_apps_and_more() {
        let mut f = with_fixture();
        let now = SystemTime::now();
        fs::write(f.home.path().join("data.xyz"), "x").unwrap();
        f.state.refresh();
        carry(&mut f, "data.xyz", now);
        f.state.on_action(Action::With(With::Start), now);
        let w = f.state.open_with.clone().unwrap();
        assert_eq!(w.mime, None);
        assert!(w.all, "nothing suits it: every app is offered");
        // No default for an unknown type.
        f.state.on_action(Action::With(With::Default), now);
        assert!(!f.state.open_with.as_ref().unwrap().make_default);
        f.state.on_action(Action::With(With::More(3)), now);
        assert_eq!(f.state.open_with.as_ref().unwrap().first, 3);
        f.state.on_action(Action::With(With::More(3)), now);
        assert_eq!(f.state.open_with.as_ref().unwrap().first, 0, "wraps round");
        // An app not offered can't be chosen.
        f.state.on_action(Action::With(With::All), now);
        f.state.on_action(Action::Escape, now);
        assert!(f.state.open_with.is_none());
    }

    #[test]
    fn open_with_terminal_app() {
        let mut f = with_fixture();
        let now = SystemTime::now();
        carry(&mut f, "todo.txt", now);
        f.state.on_action(Action::With(With::Start), now);
        f.state.on_action(Action::With(With::All), now);
        let shell = app_index(&f, "Shell");
        let path = f.home.path().join("todo.txt");
        let e = f.state.on_action(Action::With(With::App(shell)), now);
        assert_eq!(
            e,
            Effect::Spawn(
                TERMINAL.into(),
                vec!["htop".into(), path.to_string_lossy().into_owned()]
            )
        );
    }

    #[test]
    fn open_with_refuses_an_app_not_offered() {
        let mut f = with_fixture();
        let now = SystemTime::now();
        carry(&mut f, "cat pic.png", now);
        f.state.on_action(Action::With(With::Start), now);
        let shell = app_index(&f, "Shell");
        assert_eq!(
            f.state.on_action(Action::With(With::App(shell)), now),
            Effect::None
        );
        assert!(f.state.open_with.is_some());
    }

    /// Type `text` letter by letter; hand over the index it asks for.
    fn type_in(f: &mut Fixture, text: &str, now: SystemTime) {
        for c in text.chars() {
            let e = f.state.on_action(Action::Type(c.to_string()), now);
            if let Effect::Index { roots, hidden } = e {
                let entries = crate::model::search::index(&roots, hidden, 1000);
                f.state.on_report(
                    crate::worker::Report::Indexed {
                        roots,
                        hidden,
                        entries: Arc::new(entries),
                    },
                    now,
                );
            }
        }
    }

    fn hit_names(f: &Fixture) -> Vec<String> {
        f.state
            .search
            .as_ref()
            .map(|s| s.hits.iter().map(|h| h.name.clone()).collect())
            .unwrap_or_default()
    }

    #[test]
    fn typing_starts_search_and_asks_for_index() {
        let mut f = fixture();
        let now = SystemTime::now();
        let e = f.state.on_action(Action::Type("s".into()), now);
        assert_eq!(
            e,
            Effect::Index {
                roots: vec![f.home.path().to_path_buf()],
                hidden: false,
            }
        );
        let s = f.state.search.clone().unwrap();
        assert_eq!(s.query, "s");
        assert!(s.index.is_none());
        // A second letter while it is gathered: no second index.
        assert_eq!(
            f.state.on_action(Action::Type("c".into()), now),
            Effect::Redraw
        );
        // A stale index (other roots) is ignored.
        f.state.on_report(
            crate::worker::Report::Indexed {
                roots: vec![PathBuf::from("/elsewhere")],
                hidden: false,
                entries: Arc::new(vec![]),
            },
            now,
        );
        assert!(f.state.search.as_ref().unwrap().index.is_none());
        f.state.search = None;
        type_in(&mut f, "school", now);
        assert_eq!(hit_names(&f), ["School"]);
        assert_eq!(
            f.state.search.as_ref().unwrap().hits[0].trail,
            "Home › Documents"
        );
        // A space alone never starts a search.
        f.state.search = None;
        assert_eq!(
            f.state.on_action(Action::Type(" ".into()), now),
            Effect::None
        );
        assert!(f.state.search.is_none());
    }

    #[test]
    fn matches_light_and_others_dim() {
        let mut f = fixture();
        let now = SystemTime::now();
        let shown = |f: &mut Fixture, name: &str| {
            let c = f.state.contents(now).clone();
            c.folders
                .iter()
                .chain(&c.files)
                .find(|s| s.name == name)
                .unwrap()
                .clone()
        };
        let music = shown(&mut f, "Music");
        assert_eq!(
            f.state.light(&music),
            None,
            "no search: nothing lit or dimmed"
        );
        type_in(&mut f, "MUS", now);
        assert_eq!(f.state.light(&music), Some(1.0));
        let docs = shown(&mut f, "Documents");
        assert_eq!(f.state.light(&docs), Some(0.0));
        assert_eq!(hit_names(&f), ["Music"]);
        // A drop holding a match deeper in lights too, more softly.
        f.state.search = None;
        type_in(&mut f, "notes", now);
        assert_eq!(f.state.light(&docs), Some(HOLDS));
        assert_eq!(f.state.light(&music), Some(0.0));
    }

    #[test]
    fn enter_flies_to_folder() {
        let mut f = fixture();
        let now = SystemTime::now();
        type_in(&mut f, "scho", now);
        f.state.on_action(Action::Confirm, now);
        assert!(f.state.search.is_none());
        assert_eq!(
            f.state.location.current(),
            &Place::Folder(f.home.path().join("Documents/School"))
        );
        assert_eq!(f.state.location.names(), ["Home", "Documents", "School"]);
    }

    #[test]
    fn enter_flies_to_file_s_folder_and_lights_it() {
        let mut f = fixture();
        let now = SystemTime::now();
        type_in(&mut f, "notes", now);
        assert_eq!(hit_names(&f), ["notes.txt"]);
        f.state.on_action(Action::Confirm, now);
        assert_eq!(
            f.state.location.current(),
            &Place::Folder(f.home.path().join("Documents"))
        );
        assert_eq!(
            f.state.found,
            Some(f.home.path().join("Documents/notes.txt"))
        );
        assert!(f.state.selection.is_empty(), "found, not picked up");
        assert!(
            f.state
                .seen
                .get(&f.home.path().join("Documents/notes.txt"))
                .is_none()
        );
        // The next thing done lets the light go.
        f.state.on_action(Action::Scroll(1.0), now);
        assert!(f.state.found.is_some());
        f.state.on_action(Action::Up, now + crate::state::ZOOM_TIME);
        assert_eq!(f.state.found, None);
    }

    #[test]
    fn arrows_choose_and_a_click_flies() {
        let mut f = fixture();
        let now = SystemTime::now();
        fs::write(f.home.path().join("Music/todo list.md"), "").unwrap();
        type_in(&mut f, "todo", now);
        assert_eq!(hit_names(&f), ["todo.txt", "todo list.md"]);
        f.state.on_action(Action::Next(1), now);
        assert_eq!(f.state.search.as_ref().unwrap().chosen, 1);
        f.state.on_action(Action::Next(1), now);
        assert_eq!(f.state.search.as_ref().unwrap().chosen, 0, "wraps");
        f.state.on_action(Action::Next(-1), now);
        assert_eq!(f.state.search.as_ref().unwrap().chosen, 1);
        f.state.on_action(Action::Fly(0), now);
        assert_eq!(f.state.location.current(), &Place::Home);
        assert_eq!(f.state.found, Some(f.home.path().join("todo.txt")));
    }

    #[test]
    fn erase_and_escape() {
        let mut f = fixture();
        let now = SystemTime::now();
        type_in(&mut f, "mu", now);
        f.state.on_action(Action::Erase, now);
        assert_eq!(f.state.search.as_ref().unwrap().query, "m");
        f.state.on_action(Action::Erase, now);
        assert!(f.state.search.is_none(), "nothing left: search ends");
        type_in(&mut f, "mu", now);
        f.state.on_action(Action::Escape, now);
        assert!(f.state.search.is_none());
        assert_eq!(
            f.state.location.current(),
            &Place::Home,
            "Escape only ended it"
        );
        // Going somewhere else ends it too.
        type_in(&mut f, "mu", now);
        let i = folder_index(&mut f, "Downloads");
        f.state.on_action(Action::Enter(i), now);
        assert!(f.state.search.is_none());
    }

    #[test]
    fn search_never_while_a_field_or_question_is_open() {
        let mut f = fixture();
        let now = SystemTime::now();
        f.state.on_action(Action::EmptySpot(10.0, 10.0), now);
        assert!(f.state.bubble.is_some());
        assert_eq!(
            f.state.on_action(Action::Type("m".into()), now),
            Effect::None
        );
        assert!(f.state.search.is_none());
        f.state
            .on_action(Action::Choose(crate::state::Choice::NewDrop), now);
        f.state.on_action(Action::Type("m".into()), now);
        assert!(f.state.search.is_none(), "the name field has the keyboard");
        assert_eq!(f.state.typing.as_ref().unwrap().text, "m");
    }

    #[test]
    fn hidden_shown_searches_hidden_names() {
        let mut f = fixture();
        let now = SystemTime::now();
        f.state.on_action(Action::ToggleHidden, now);
        type_in(&mut f, ".hid", now);
        assert_eq!(hit_names(&f), [".hidden"]);
    }

    #[test]
    fn space_peeks_bead_under_pointer() {
        let mut f = fixture();
        let now = SystemTime::now();
        let i = file_index(&mut f, "todo.txt");
        let path = f.home.path().join("todo.txt");
        assert_eq!(
            f.state.on_action(Action::Peek(Some(i)), now),
            Effect::Peek(path.clone())
        );
        let p = f.state.peek.clone().unwrap();
        assert_eq!((p.name.as_str(), p.content.as_ref()), ("todo.txt", None));
        // Another file's answer (an older peek) is ignored.
        f.state.on_report(
            crate::worker::Report::Peeked {
                path: f.home.path().join("other"),
                peek: Peek::Nothing("x".into()),
            },
            now,
        );
        assert_eq!(f.state.peek.as_ref().unwrap().content, None);
        let text = Peek::Text {
            lines: vec!["hello".into()],
            cut: false,
        };
        f.state.on_report(
            crate::worker::Report::Peeked {
                path: path.clone(),
                peek: text.clone(),
            },
            now,
        );
        assert_eq!(f.state.peek.as_ref().unwrap().content, Some(text));
        assert!(
            f.state.seen.get(&path).is_none(),
            "looking doesn't end the glow"
        );
        assert!(f.state.selection.is_empty(), "nor pick it up");
    }

    #[test]
    fn peek_from_the_menu() {
        let mut f = fixture();
        let now = SystemTime::now();
        f.state.on_action(Action::Peek(None), now);
        assert!(f.state.peek.is_none());
        assert!(f.state.message.is_some());
        let i = file_index(&mut f, "todo.txt");
        f.state.on_action(Action::PickFile(i), now);
        assert!(f.state.can_peek());
        let e = f.state.on_action(Action::Peek(None), now);
        assert_eq!(e, Effect::Peek(f.home.path().join("todo.txt")));
        assert_eq!(f.state.selection.len(), 1, "still carried");
    }

    #[test]
    fn any_click_or_escape_closes_peek() {
        let mut f = fixture();
        let now = SystemTime::now();
        let i = file_index(&mut f, "todo.txt");
        for close in [
            Action::Escape,
            Action::Dismiss,
            Action::Peek(None),
            Action::Peek(Some(0)),
        ] {
            f.state.on_action(Action::Peek(Some(i)), now);
            assert!(f.state.peek.is_some());
            // Nothing else happens meanwhile.
            assert_eq!(f.state.on_action(Action::Up, now), Effect::None);
            assert_eq!(
                f.state.on_action(Action::Type("a".into()), now),
                Effect::None
            );
            assert!(f.state.search.is_none());
            f.state.on_action(close, now);
            assert!(f.state.peek.is_none());
        }
        // Scrolling moves through text.
        f.state.on_action(Action::Peek(Some(i)), now);
        f.state.peek.as_mut().unwrap().content = Some(Peek::Text {
            lines: (0..100).map(|n| n.to_string()).collect(),
            cut: false,
        });
        f.state.on_action(Action::Scroll(45.0), now);
        assert_eq!(f.state.peek.as_ref().unwrap().line, 3);
        f.state.on_action(Action::Scroll(-1000.0), now);
        assert_eq!(f.state.peek.as_ref().unwrap().line, 0);
        f.state.on_action(Action::Scroll(100000.0), now);
        assert_eq!(f.state.peek.as_ref().unwrap().line, 99);
    }

    #[test]
    fn apps_and_folders_are_not_peeked() {
        let mut f = fixture_with_apps(&["Firefox"]);
        let now = go_into(&mut f, "Applications", SystemTime::now());
        let i = file_index(&mut f, "Firefox");
        assert_eq!(f.state.on_action(Action::Peek(Some(i)), now), Effect::None);
        assert!(f.state.peek.is_none());
    }

    #[test]
    fn open_with_survives_the_app_list_changing() {
        let mut f = with_fixture();
        let now = SystemTime::now();
        carry(&mut f, "cat pic.png", now);
        f.state.on_action(Action::With(With::Start), now);
        // An install finishing meanwhile reloads the apps: GIMP moves.
        let gimp = f.state.apps.iter().position(|a| a.name == "GIMP").unwrap();
        let moved = f.state.apps.remove(gimp);
        f.state
            .apps
            .insert(0, crate::state::tests::app("Aardvark", "aardvark %f"));
        f.state.apps.push(moved);
        let offered = f.state.open_with.as_ref().unwrap().offered(&f.state.apps);
        let names: Vec<_> = offered
            .iter()
            .map(|&i| f.state.apps[i].name.as_str())
            .collect();
        assert_eq!(names, ["GIMP", "Image Viewer"]);
        let gimp = app_index(&f, "GIMP");
        let e = f.state.on_action(Action::With(With::App(gimp)), now);
        assert!(matches!(e, Effect::Spawn(p, _) if p == "gimp"));
        // An app gone altogether is simply not offered.
        carry(&mut f, "cat pic.png", now);
        f.state.on_action(Action::With(With::Start), now);
        f.state.apps.retain(|a| a.name != "GIMP");
        let offered = f.state.open_with.as_ref().unwrap().offered(&f.state.apps);
        assert_eq!(offered.len(), 1);
    }
}
