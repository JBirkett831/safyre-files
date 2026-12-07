//! Picker mode: the same drops, but what you pick is what the app gets.
//! Nothing moves here: no bubble, no put-in, no rename or Trash.

use std::{
    path::{Path, PathBuf},
    time::SystemTime,
};

use super::{Action, Contents, Effect, Place, Shown, State, file_name};
use crate::{
    model::{mime::MimeDb, place::Location, seen::Seen, trash::Trash},
    portal::pick::{Answer, Kind, Pick, suggest_save},
};

/// The picker's own controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    /// Choose / Save.
    Accept,
    Cancel,
    /// The next filter.
    Filter,
    /// "It's already there": replace it.
    Replace,
    /// "It's already there": don't.
    Keep,
}

#[derive(Debug, Clone)]
pub struct Picking {
    pub pick: Pick,
    /// Save: the name being typed.
    pub name: String,
    /// The filter in use (index into the request's filters).
    pub filter: Option<usize>,
    /// Save: asking whether to replace this existing file.
    pub overwrite: Option<PathBuf>,
    mime: MimeDb,
}

impl Picking {
    pub fn kind(&self) -> Kind {
        self.pick.kind
    }

    /// The filter's name, if there is one to show.
    pub fn filter_name(&self) -> Option<&str> {
        self.filter
            .and_then(|i| self.pick.filters.get(i))
            .map(|f| f.name.as_str())
    }

    /// What the confirm control says.
    pub fn accept_label(&self) -> String {
        match &self.pick.accept_label {
            // GTK-style mnemonics ("_Open") are not shown.
            Some(l) => l.replace('_', ""),
            None => match self.pick.kind {
                Kind::Save | Kind::SaveFiles => "Save".into(),
                Kind::Open | Kind::Folder => "Choose".into(),
            },
        }
    }

    /// Leave out what can't be chosen: files when choosing a folder, files
    /// outside the filter.
    fn keep(&self, c: &mut Contents) {
        match self.pick.kind {
            Kind::Folder | Kind::SaveFiles => c.files.clear(),
            Kind::Open | Kind::Save => {
                if let Some(f) = self.filter.and_then(|i| self.pick.filters.get(i)) {
                    c.files.retain(|s| f.matches(&s.name, &self.mime));
                }
            }
        }
    }
}

/// Whether this process may create files in `dir`.
fn writable(dir: &Path) -> bool {
    rustix::fs::access(dir, rustix::fs::Access::WRITE_OK).is_ok()
}

impl State {
    /// A picker for `pick`: Open and folders start on Recent, Save on the
    /// suggested drop with the name filled in.
    pub fn picker(pick: Pick, home: PathBuf, seen: Seen, trash: Trash, mime: MimeDb) -> State {
        let folder = pick.folder.as_deref();
        let (start, name) = match pick.kind {
            // The app's folder, if it is one; else Recent.
            Kind::Open | Kind::Folder => (
                folder
                    .filter(|d| d.is_absolute() && d.is_dir())
                    .map(Path::to_path_buf),
                String::new(),
            ),
            Kind::Save => {
                let (dir, name) = suggest_save(&home, &pick.name, pick.file.as_deref(), folder);
                (Some(dir), name)
            }
            Kind::SaveFiles => {
                let first = pick
                    .files
                    .first()
                    .map(|f| f.to_string_lossy().into_owned())
                    .unwrap_or_default();
                (
                    Some(suggest_save(&home, &first, None, folder).0),
                    String::new(),
                )
            }
        };
        // "Save into Applications" means the real ~/Applications folder.
        if let Some(dir) = &start
            && *dir == home.join("Applications")
        {
            let _ = std::fs::create_dir_all(dir);
        }
        let location = match &start {
            Some(dir) => Location::to(&home, dir),
            None => {
                let mut l = Location::home();
                l.enter(Place::Recent);
                l
            }
        };
        let mut state = State::new(None, home, seen, Vec::new(), trash);
        state.location = location;
        state.picker = Some(Picking {
            filter: pick.filter,
            pick,
            name,
            overwrite: None,
            mime,
        });
        state
    }

    /// Apply the picker's rules to a listing.
    pub(super) fn picker_keep(&self, c: &mut Contents) {
        if let Some(p) = &self.picker {
            p.keep(c);
        }
    }

    /// Home's drops in the picker: Recent, Downloads, and Applications as
    /// the real ~/Applications (installers) when it exists; no Trash.
    pub(super) fn picker_home(&self, c: &mut Contents, now: SystemTime) {
        let apps = self.home.join("Applications");
        c.folders.retain(|f| f.path.as_deref() != Some(&*apps));
        let mut special: Vec<Shown> = std::mem::take(&mut c.folders);
        // `special` is [Recent, Downloads?, Applications, Trash, folders…].
        special.retain(|f| !matches!(f.place, Some(Place::Applications | Place::Trash)));
        if apps.is_dir() {
            let mut a = self.folder_shown("Applications".into(), apps, now);
            a.fixed = true;
            // After Recent and Downloads.
            let downloads = self.home.join("Downloads");
            let at = special
                .iter()
                .position(|f| f.path.as_deref() == Some(&*downloads))
                .map_or(1, |i| i + 1);
            special.insert(at, a);
        }
        c.folders = special;
    }

    /// The folder Save would put the file in.
    fn save_dir(&self) -> Option<PathBuf> {
        match self.location.current() {
            Place::Home => Some(self.home.clone()),
            Place::Folder(p) if !self.folder_in_trash(p) => Some(p.clone()),
            _ => None,
        }
    }

    fn finish(&mut self, paths: Vec<PathBuf>, now: SystemTime) -> Effect {
        // Choosing something ends its glow.
        for p in &paths {
            if p.exists() {
                self.seen.mark(p, now);
            }
        }
        let filter = self.picker.as_ref().and_then(|p| p.filter);
        Effect::Finish(Answer::Chosen { paths, filter })
    }

    /// The picker's answer to an action, or None to treat it as usual
    /// (looking around).
    pub(super) fn picker_action(&mut self, a: &Action, now: SystemTime) -> Option<Effect> {
        let kind = self.picker.as_ref()?.kind();
        let multiple = self.picker.as_ref()?.pick.multiple;
        // A field being typed in (a path) takes the keys.
        if self.typing.is_some()
            && matches!(
                a,
                Action::Type(_)
                    | Action::Erase
                    | Action::Confirm
                    | Action::Escape
                    | Action::Dismiss
            )
        {
            return None;
        }
        // Peek is on top while open; search keeps its keys (Enter flies,
        // Esc ends it). Plain typing searches, except in Save, where it is
        // the name.
        if self.peek.is_some()
            || matches!(a, Action::Peek(_) | Action::Next(_) | Action::Fly(_))
            || (kind != Kind::Save && matches!(a, Action::Type(_)))
            || (self.search.is_some()
                && matches!(a, Action::Confirm | Action::Escape | Action::Erase))
        {
            return None;
        }
        // While asking about replacing, only the answer counts.
        if self.picker.as_ref()?.overwrite.is_some() {
            return Some(match a {
                // Enter answers the question: replace.
                Action::Control(Control::Replace) | Action::Confirm => {
                    let p = self.picker.as_mut()?.overwrite.take()?;
                    self.finish(vec![p], now)
                }
                Action::Control(Control::Keep) | Action::Escape | Action::Dismiss => {
                    self.picker.as_mut()?.overwrite = None;
                    Effect::Redraw
                }
                Action::Control(Control::Cancel) => Effect::Finish(Answer::Cancelled),
                _ => Effect::None,
            });
        }
        Some(match a {
            Action::Control(Control::Accept) | Action::Confirm => self.accept(now),
            Action::Control(Control::Cancel) => Effect::Finish(Answer::Cancelled),
            Action::Control(Control::Filter) => {
                let p = self.picker.as_mut()?;
                let n = p.pick.filters.len();
                if n == 0 {
                    return Some(Effect::None);
                }
                p.filter = Some(p.filter.map_or(0, |i| (i + 1) % n));
                self.cache = None;
                self.selection.clear();
                Effect::Redraw
            }
            Action::Control(Control::Replace | Control::Keep) => Effect::None,
            Action::Escape => {
                if self.selection.is_empty() {
                    Effect::Finish(Answer::Cancelled)
                } else {
                    self.selection.clear();
                    Effect::Redraw
                }
            }
            Action::PickFile(i) => {
                let s = self.at_hand(now).files.get(*i).cloned()?;
                match kind {
                    Kind::Save => {
                        self.picker.as_mut()?.name = s.name.clone();
                        Effect::Redraw
                    }
                    Kind::Open => self.choose_one(s, multiple),
                    Kind::Folder | Kind::SaveFiles => Effect::None,
                }
            }
            Action::PickFolder(i) => match kind {
                Kind::Folder | Kind::SaveFiles => {
                    let s = self.at_hand(now).folders.get(*i).cloned()?;
                    self.choose_one(s, multiple && kind == Kind::Folder)
                }
                // Folders aren't chosen here: their name takes you in.
                Kind::Open | Kind::Save => self.on_enter(*i, now),
            },
            Action::Open(i) => {
                let s = self.at_hand(now).files.get(*i).cloned()?;
                match kind {
                    Kind::Open => {
                        let mut paths: Vec<PathBuf> =
                            self.selection.iter().map(|p| p.path.clone()).collect();
                        let p = s.path?;
                        if !paths.contains(&p) {
                            paths.push(p);
                        }
                        if !multiple {
                            paths = paths.split_off(paths.len() - 1);
                        }
                        self.finish(paths, now)
                    }
                    Kind::Save => {
                        self.picker.as_mut()?.name = s.name.clone();
                        self.accept(now)
                    }
                    Kind::Folder | Kind::SaveFiles => Effect::None,
                }
            }
            Action::Type(text) if kind == Kind::Save => {
                let p = self.picker.as_mut()?;
                p.name.extend(text.chars().filter(|c| !c.is_control()));
                Effect::Redraw
            }
            Action::Erase if kind == Kind::Save => {
                self.picker.as_mut()?.name.pop();
                Effect::Redraw
            }
            // Nothing moves in the picker.
            Action::EmptySpot(..)
            | Action::Choose(_)
            | Action::PutIn(_)
            | Action::Answer(_)
            | Action::ForAll
            | Action::Rename
            | Action::TrashIt
            | Action::PutBack
            | Action::CopyPath
            | Action::Type(_)
            | Action::Erase => Effect::None,
            _ => return None,
        })
    }

    /// A typed path in the picker: Open chooses a file, Save saves at a
    /// full path. None: just go there.
    pub(super) fn picker_go_to(&mut self, path: &Path, now: SystemTime) -> Option<Effect> {
        let kind = self.picker.as_ref()?.kind();
        if path.is_dir() {
            return None;
        }
        match kind {
            Kind::Open if path.exists() => Some(self.finish(vec![path.to_path_buf()], now)),
            Kind::Save => {
                let (dir, name) = (path.parent()?, path.file_name()?);
                if !dir.is_dir() {
                    return Some(self.say("Nothing there"));
                }
                self.go_to_dir(dir, now);
                self.zoom = None;
                self.picker.as_mut()?.name = name.to_string_lossy().into_owned();
                Some(self.accept(now))
            }
            _ => None,
        }
    }

    fn on_enter(&mut self, i: usize, now: SystemTime) -> Effect {
        self.on_action(Action::Enter(i), now)
    }

    /// Pick `s` (only it, unless several are allowed); again: put it down.
    fn choose_one(&mut self, s: Shown, multiple: bool) -> Effect {
        let Some(path) = s.path.clone() else {
            return Effect::None;
        };
        if let Some(i) = self.selection.iter().position(|p| p.path == path) {
            self.selection.remove(i);
            return Effect::Redraw;
        }
        if !multiple {
            self.selection.clear();
        }
        self.selection.push(super::Picked {
            folder: s.place.is_some(),
            name: s.name,
            path,
            app: false,
            group: false,
        });
        Effect::Redraw
    }

    fn accept(&mut self, now: SystemTime) -> Effect {
        let Some(p) = &self.picker else {
            return Effect::None;
        };
        let picked: Vec<PathBuf> = self.selection.iter().map(|p| p.path.clone()).collect();
        match p.kind() {
            Kind::Open if picked.is_empty() => self.say("Pick a file first"),
            Kind::Open => self.finish(picked, now),
            Kind::Folder if picked.is_empty() => match self.save_dir() {
                Some(here) => self.finish(vec![here], now),
                None => self.say("Pick a drop first"),
            },
            Kind::Folder => self.finish(picked, now),
            Kind::SaveFiles => {
                let Some(dir) = picked.into_iter().next().or_else(|| self.save_dir()) else {
                    return self.say("Pick a drop to save in");
                };
                if !writable(&dir) {
                    return self.say("Can't save in this folder");
                }
                self.finish(vec![dir], now)
            }
            Kind::Save => {
                let name = p.name.clone();
                if name.trim().is_empty() || name == "." || name == ".." {
                    return self.say("Type a name");
                }
                if name.contains('/') {
                    return self.say("Names can't have / in them");
                }
                let Some(dir) = self.save_dir() else {
                    return self.say("Pick a drop to save in");
                };
                let path = dir.join(&name);
                if path.is_dir() {
                    return self.say("That's a drop: pick another name");
                }
                if !writable(&dir) {
                    return self.say("Can't save in this folder");
                }
                if std::fs::symlink_metadata(&path).is_ok() {
                    self.picker.as_mut().expect("checked").overwrite = Some(path);
                    return Effect::Redraw;
                }
                self.finish(vec![path], now)
            }
        }
    }

    /// The name of the one thing picked, or how many.
    pub fn picked_label(&self) -> String {
        match self.selection.as_slice() {
            [] => String::new(),
            [p] => p.name.clone(),
            many => format!("{} chosen", many.len()),
        }
    }

    /// What the picker would choose with nothing picked (folders: here).
    pub fn here_label(&self) -> Option<String> {
        self.save_dir().map(|d| {
            if d == self.home {
                "Home".to_string()
            } else {
                file_name(&d)
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::mime::{Filter, Rule};
    use std::fs;

    struct Fx {
        home: tempfile::TempDir,
        _state_dir: tempfile::TempDir,
        state: State,
    }

    fn fx(pick: Pick) -> Fx {
        let home = tempfile::tempdir().unwrap();
        let h = home.path();
        fs::create_dir_all(h.join("Documents/School")).unwrap();
        fs::create_dir_all(h.join("Downloads")).unwrap();
        fs::write(h.join("Documents/notes.txt"), "").unwrap();
        fs::write(h.join("Documents/photo.png"), "").unwrap();
        fs::write(h.join("Documents/essay.odt"), "").unwrap();
        fs::write(h.join("Downloads/old.pdf"), "").unwrap();
        let state_dir = tempfile::tempdir().unwrap();
        let seen = Seen::load(&state_dir.path().join("seen.tsv"));
        let trash = Trash::new(h.join(".local/share/Trash"));
        let mut state = State::picker(pick, h.to_path_buf(), seen, trash, MimeDb::default());
        state.media = h.join("no-media");
        Fx {
            home,
            _state_dir: state_dir,
            state,
        }
    }

    /// A picker in an existing home (no fixture files).
    fn fx_in(home: &Path, pick: Pick) -> Fx {
        let state_dir = tempfile::tempdir().unwrap();
        let seen = Seen::load(&state_dir.path().join("seen.tsv"));
        let trash = Trash::new(home.join(".local/share/Trash"));
        let mut state = State::picker(pick, home.to_path_buf(), seen, trash, MimeDb::default());
        state.media = home.join("no-media");
        Fx {
            home: tempfile::tempdir().unwrap(),
            _state_dir: state_dir,
            state,
        }
    }

    fn pick(kind: Kind) -> Pick {
        Pick {
            kind,
            ..Pick::default()
        }
    }

    fn now() -> SystemTime {
        SystemTime::now()
    }

    fn act(f: &mut Fx, a: Action) -> Effect {
        // Any zoom has finished.
        f.state.zoom = None;
        f.state.on_action(a, now())
    }

    fn go(f: &mut Fx, folder: &str) {
        let i = idx(f, folder, true);
        act(f, Action::Enter(i));
        f.state.zoom = None;
    }

    fn idx(f: &mut Fx, name: &str, folder: bool) -> usize {
        let c = f.state.contents(now());
        let v = if folder { &c.folders } else { &c.files };
        v.iter().position(|s| s.name == name).unwrap_or_else(|| {
            panic!(
                "no {name} in {:?}",
                v.iter().map(|s| &s.name).collect::<Vec<_>>()
            )
        })
    }

    fn names(f: &mut Fx, folders: bool) -> Vec<String> {
        let c = f.state.contents(now());
        let v = if folders { &c.folders } else { &c.files };
        v.iter().map(|s| s.name.clone()).collect()
    }

    fn chosen(e: Effect) -> Vec<PathBuf> {
        match e {
            Effect::Finish(Answer::Chosen { paths, .. }) => paths,
            other => panic!("expected a choice, got {other:?}"),
        }
    }

    #[test]
    fn open_starts_on_recent() {
        let mut f = fx(pick(Kind::Open));
        assert_eq!(f.state.location.current(), &Place::Recent);
        assert_eq!(f.state.location.names(), ["Home", "Recent"]);
        // New things show in Recent (files roll up to their top folder).
        assert!(names(&mut f, true).contains(&"Documents".to_string()));
        let f = fx(pick(Kind::Folder));
        assert_eq!(f.state.location.current(), &Place::Recent);
    }

    #[test]
    fn save_starts_on_suggestion_with_name() {
        let mut p = pick(Kind::Save);
        p.name = "report.pdf".into();
        let f = fx(p.clone());
        let home = f.home.path().to_path_buf();
        assert_eq!(
            f.state.location.current(),
            &Place::Folder(home.join("Downloads"))
        );
        assert_eq!(f.state.location.names(), ["Home", "Downloads"]);
        assert_eq!(f.state.picker.as_ref().unwrap().name, "report.pdf");
        p.name = "Krita.AppImage".into();
        let f = fx(p);
        let apps = f.home.path().join("Applications");
        assert!(apps.is_dir(), "the real Applications folder is made");
        assert_eq!(f.state.location.current(), &Place::Folder(apps));
    }

    #[test]
    fn the_apps_folder_is_where_it_starts() {
        let home = tempfile::tempdir().unwrap();
        let docs = home.path().join("Documents");
        fs::create_dir(&docs).unwrap();
        for kind in [Kind::Open, Kind::Folder, Kind::Save, Kind::SaveFiles] {
            let mut p = pick(kind);
            p.folder = Some(docs.clone());
            p.name = "a.rpm".into();
            let f = fx_in(home.path(), p);
            assert_eq!(
                f.state.location.current(),
                &Place::Folder(docs.clone()),
                "{kind:?}"
            );
            assert_eq!(f.state.location.names(), ["Home", "Documents"]);
        }
        // Not a folder: as before.
        let mut p = pick(Kind::Open);
        p.folder = Some(home.path().join("nope"));
        assert_eq!(
            fx_in(home.path(), p).state.location.current(),
            &Place::Recent
        );
    }

    #[test]
    fn home_in_the_picker_has_no_trash_and_real_applications() {
        let mut f = fx(pick(Kind::Open));
        act(&mut f, Action::Up);
        assert_eq!(
            names(&mut f, true),
            ["Recent", "Downloads", "Computer", "Documents"]
        );
        fs::create_dir(f.home.path().join("Applications")).unwrap();
        f.state.cache = None;
        assert_eq!(
            names(&mut f, true),
            [
                "Recent",
                "Downloads",
                "Applications",
                "Computer",
                "Documents"
            ]
        );
        let c = f.state.contents(now()).clone();
        assert_eq!(
            c.folders[2].place,
            Some(Place::Folder(f.home.path().join("Applications")))
        );
    }

    #[test]
    fn drives_and_the_computer_can_be_chosen() {
        let mut f = fx(pick(Kind::Folder));
        let media = tempfile::tempdir().unwrap();
        let media = media.path().to_path_buf();
        fs::create_dir_all(media.join("USB stick")).unwrap();
        f.state.media = media.clone();
        act(&mut f, Action::Up);
        f.state.cache = None;
        assert_eq!(
            names(&mut f, true),
            ["Recent", "Downloads", "Computer", "USB stick", "Documents"]
        );
        let u = idx(&mut f, "USB stick", true);
        act(&mut f, Action::PickFolder(u));
        assert_eq!(
            chosen(act(&mut f, Action::Confirm)),
            [media.join("USB stick")]
        );
        let mut f = fx(pick(Kind::Folder));
        act(&mut f, Action::Up);
        go(&mut f, "Computer");
        assert_eq!(f.state.location.current(), &Place::Folder("/".into()));
        assert_eq!(chosen(act(&mut f, Action::Confirm)), [PathBuf::from("/")]);
    }

    fn type_path(f: &mut Fx, path: &str) -> Effect {
        act(f, Action::GoTo);
        act(f, Action::Type(path.into()));
        act(f, Action::Confirm)
    }

    #[test]
    fn typed_paths_go_there() {
        let mut f = fx(pick(Kind::Folder));
        let tmp = tempfile::tempdir().unwrap();
        type_path(&mut f, tmp.path().to_str().unwrap());
        assert_eq!(
            f.state.location.current(),
            &Place::Folder(tmp.path().to_path_buf())
        );
        assert_eq!(f.state.location.names()[1], "Computer");
        assert_eq!(
            chosen(act(&mut f, Action::Confirm)),
            [tmp.path().to_path_buf()]
        );
        // ~ is Home; relative is from here.
        let mut f = fx(pick(Kind::Folder));
        type_path(&mut f, "~/Documents");
        assert_eq!(f.state.location.names(), ["Home", "Documents"]);
        type_path(&mut f, "School");
        assert_eq!(f.state.location.names(), ["Home", "Documents", "School"]);
        type_path(&mut f, "/nonexistent/x");
        assert_eq!(f.state.message.as_deref(), Some("Nothing there"));
    }

    #[test]
    fn typed_paths_in_open_and_save() {
        // Open: a file is chosen.
        let mut f = fx(pick(Kind::Open));
        let notes = f.home.path().join("Documents/notes.txt");
        assert_eq!(chosen(type_path(&mut f, notes.to_str().unwrap())), [notes]);
        // Save: a full path saves there (asking first if it exists).
        let mut p = pick(Kind::Save);
        p.name = "x.txt".into();
        let mut f = fx(p);
        let tmp = tempfile::tempdir().unwrap();
        let new = tmp.path().join("new name.txt");
        assert_eq!(chosen(type_path(&mut f, new.to_str().unwrap())), [new]);
        let mut p = pick(Kind::Save);
        p.name = "x.txt".into();
        let mut f = fx(p);
        let old = f.home.path().join("Documents/notes.txt");
        type_path(&mut f, old.to_str().unwrap());
        assert_eq!(
            f.state.picker.as_ref().unwrap().overwrite.as_ref(),
            Some(&old)
        );
        // While the path field is open, typing goes to it, not the name.
        let mut p = pick(Kind::Save);
        p.name = "x.txt".into();
        let mut f = fx(p);
        act(&mut f, Action::GoTo);
        act(&mut f, Action::Type("abc".into()));
        assert_eq!(f.state.picker.as_ref().unwrap().name, "x.txt");
        act(&mut f, Action::Escape);
        assert!(f.state.typing.is_none());
        assert!(
            f.state.picker.is_some(),
            "Esc closes the field, not the picker"
        );
    }

    #[test]
    fn single_pick_replaces() {
        let mut f = fx(pick(Kind::Open));
        act(&mut f, Action::Up);
        go(&mut f, "Documents");
        let a = idx(&mut f, "notes.txt", false);
        let b = idx(&mut f, "photo.png", false);
        act(&mut f, Action::PickFile(a));
        act(&mut f, Action::PickFile(b));
        assert_eq!(f.state.picked_label(), "photo.png");
        act(&mut f, Action::PickFile(b));
        assert!(f.state.selection.is_empty(), "again: put down");
        act(&mut f, Action::PickFile(a));
        let got = chosen(act(&mut f, Action::Control(Control::Accept)));
        assert_eq!(got, [f.home.path().join("Documents/notes.txt")]);
    }

    #[test]
    fn multiple_picks() {
        let mut p = pick(Kind::Open);
        p.multiple = true;
        let mut f = fx(p);
        act(&mut f, Action::Up);
        go(&mut f, "Documents");
        let a = idx(&mut f, "notes.txt", false);
        let b = idx(&mut f, "photo.png", false);
        act(&mut f, Action::PickFile(a));
        act(&mut f, Action::PickFile(b));
        assert_eq!(f.state.picked_label(), "2 chosen");
        let got = chosen(act(&mut f, Action::Confirm));
        assert_eq!(got.len(), 2);
    }

    #[test]
    fn folder_mode_hides_files_and_picks_drops() {
        let mut f = fx(pick(Kind::Folder));
        act(&mut f, Action::Up);
        assert!(
            names(&mut f, false).is_empty(),
            "no beads when choosing a folder"
        );
        // Downloads is one of Home's own drops, but can be chosen.
        let d = idx(&mut f, "Downloads", true);
        act(&mut f, Action::PickFolder(d));
        let s = idx(&mut f, "Documents", true);
        act(&mut f, Action::PickFolder(s));
        assert_eq!(f.state.picked_label(), "Documents");
        let got = chosen(act(&mut f, Action::Control(Control::Accept)));
        assert_eq!(got, [f.home.path().join("Documents")]);
        // Recent can't be chosen.
        let mut f = fx(pick(Kind::Folder));
        act(&mut f, Action::Up);
        let r = idx(&mut f, "Recent", true);
        act(&mut f, Action::PickFolder(r));
        assert!(f.state.selection.is_empty());
    }

    #[test]
    fn choose_folder_with_nothing_picked_is_here() {
        let mut f = fx(pick(Kind::Folder));
        // On Recent: nothing to choose.
        let e = act(&mut f, Action::Control(Control::Accept));
        assert_eq!(e, Effect::Redraw);
        assert!(f.state.message.is_some());
        act(&mut f, Action::Up);
        go(&mut f, "Documents");
        assert_eq!(f.state.here_label().as_deref(), Some("Documents"));
        let got = chosen(act(&mut f, Action::Control(Control::Accept)));
        assert_eq!(got, [f.home.path().join("Documents")]);
    }

    #[test]
    fn accept_needs_a_pick() {
        let mut f = fx(pick(Kind::Open));
        assert_eq!(act(&mut f, Action::Confirm), Effect::Redraw);
        assert_eq!(f.state.message.as_deref(), Some("Pick a file first"));
    }

    #[test]
    fn save_asks_before_existing() {
        let mut p = pick(Kind::Save);
        p.name = "old.pdf".into();
        let mut f = fx(p);
        let target = f.home.path().join("Downloads/old.pdf");
        assert_eq!(act(&mut f, Action::Confirm), Effect::Redraw);
        assert_eq!(
            f.state.picker.as_ref().unwrap().overwrite.as_ref(),
            Some(&target)
        );
        // Other clicks and keys don't get past the question.
        assert_eq!(act(&mut f, Action::Up), Effect::None);
        assert_eq!(act(&mut f, Action::Type("x".into())), Effect::None);
        // Don't: back to the name.
        act(&mut f, Action::Control(Control::Keep));
        assert!(f.state.picker.as_ref().unwrap().overwrite.is_none());
        act(&mut f, Action::Confirm);
        act(&mut f, Action::Escape);
        assert!(f.state.picker.as_ref().unwrap().overwrite.is_none());
        act(&mut f, Action::Confirm);
        assert_eq!(
            chosen(act(&mut f, Action::Control(Control::Replace))),
            std::slice::from_ref(&target)
        );
        // Enter while asking: replace.
        act(&mut f, Action::Confirm);
        assert_eq!(
            chosen(act(&mut f, Action::Confirm)),
            std::slice::from_ref(&target)
        );
        // The file itself is never touched by the picker.
        assert!(target.exists());
        // A link to a file asks too.
        let mut p = pick(Kind::Save);
        p.name = "link.pdf".into();
        let mut f = fx(p);
        std::os::unix::fs::symlink("/nonexistent", f.home.path().join("Downloads/link.pdf"))
            .unwrap();
        act(&mut f, Action::Confirm);
        assert!(f.state.picker.as_ref().unwrap().overwrite.is_some());
    }

    #[test]
    fn save_new_name_and_typing() {
        let mut p = pick(Kind::Save);
        p.name = "a.txt".into();
        let mut f = fx(p);
        act(&mut f, Action::Erase);
        act(&mut f, Action::Erase);
        act(&mut f, Action::Erase);
        act(&mut f, Action::Type("md\n".into()));
        assert_eq!(f.state.picker.as_ref().unwrap().name, "a.md");
        let got = chosen(act(&mut f, Action::Confirm));
        assert_eq!(got, [f.home.path().join("Downloads/a.md")]);
        assert!(!got[0].exists());
    }

    #[test]
    fn save_refuses_folder_name_and_bad_names() {
        let mut f = fx(pick(Kind::Save));
        act(&mut f, Action::Up);
        for (name, why) in [
            ("Documents", "That's a drop: pick another name"),
            ("", "Type a name"),
            ("  ", "Type a name"),
            ("..", "Type a name"),
            ("a/b", "Names can't have / in them"),
        ] {
            f.state.picker.as_mut().unwrap().name = name.into();
            assert_eq!(act(&mut f, Action::Confirm), Effect::Redraw, "{name}");
            assert_eq!(f.state.message.as_deref(), Some(why), "{name}");
        }
    }

    #[test]
    fn save_in_recent_refused() {
        let mut p = pick(Kind::Save);
        p.name = "x.txt".into();
        let mut f = fx(p);
        act(&mut f, Action::Up);
        let r = idx(&mut f, "Recent", true);
        act(&mut f, Action::Enter(r));
        act(&mut f, Action::Confirm);
        assert_eq!(f.state.message.as_deref(), Some("Pick a drop to save in"));
    }

    #[test]
    fn save_click_on_a_bead_takes_its_name() {
        let mut f = fx(pick(Kind::Save));
        let i = idx(&mut f, "old.pdf", false);
        act(&mut f, Action::PickFile(i));
        assert_eq!(f.state.picker.as_ref().unwrap().name, "old.pdf");
        assert!(f.state.selection.is_empty());
        // Double-click: save over it, after asking.
        act(&mut f, Action::Open(i));
        assert!(f.state.picker.as_ref().unwrap().overwrite.is_some());
    }

    #[test]
    fn save_files_chooses_a_folder() {
        let mut p = pick(Kind::SaveFiles);
        p.files = vec!["a.rpm".into(), "b.txt".into()];
        let mut f = fx(p);
        let apps = f.home.path().join("Applications");
        assert_eq!(f.state.location.current(), &Place::Folder(apps.clone()));
        assert_eq!(chosen(act(&mut f, Action::Confirm)), [apps]);
    }

    #[test]
    fn filter_hides_files_and_cycles() {
        let mut p = pick(Kind::Open);
        p.filters = vec![
            Filter {
                name: "Images".into(),
                rules: vec![Rule::Glob("*.PNG".into())],
            },
            Filter {
                name: "Text".into(),
                rules: vec![Rule::Glob("*.txt".into()), Rule::Mime("text/plain".into())],
            },
        ];
        p.filter = Some(0);
        let mut f = fx(p);
        act(&mut f, Action::Up);
        go(&mut f, "Documents");
        assert_eq!(names(&mut f, false), ["photo.png"]);
        assert_eq!(names(&mut f, true), ["School"], "folders always show");
        act(&mut f, Action::PickFile(0));
        act(&mut f, Action::Control(Control::Filter));
        assert_eq!(f.state.picker.as_ref().unwrap().filter_name(), Some("Text"));
        assert!(f.state.selection.is_empty(), "a new filter starts afresh");
        assert_eq!(names(&mut f, false), ["notes.txt"]);
        act(&mut f, Action::PickFile(0));
        match act(&mut f, Action::Confirm) {
            Effect::Finish(Answer::Chosen { filter, .. }) => assert_eq!(filter, Some(1)),
            e => panic!("{e:?}"),
        }
        act(&mut f, Action::Control(Control::Filter));
        assert_eq!(
            f.state.picker.as_ref().unwrap().filter_name(),
            Some("Images"),
            "round again"
        );
    }

    #[test]
    fn cancel_and_escape() {
        let mut f = fx(pick(Kind::Open));
        assert_eq!(
            act(&mut f, Action::Control(Control::Cancel)),
            Effect::Finish(Answer::Cancelled)
        );
        act(&mut f, Action::Up);
        go(&mut f, "Documents");
        act(&mut f, Action::PickFile(0));
        assert_eq!(act(&mut f, Action::Escape), Effect::Redraw, "first lets go");
        assert_eq!(
            act(&mut f, Action::Escape),
            Effect::Finish(Answer::Cancelled)
        );
    }

    #[test]
    fn nothing_moves_in_the_picker() {
        let mut f = fx(pick(Kind::Open));
        act(&mut f, Action::Up);
        go(&mut f, "Documents");
        act(&mut f, Action::PickFile(0));
        for a in [
            Action::EmptySpot(10.0, 10.0),
            Action::PutIn(0),
            Action::Rename,
            Action::TrashIt,
            Action::PutBack,
            Action::CopyPath,
        ] {
            assert_eq!(act(&mut f, a.clone()), Effect::None, "{a:?}");
        }
        assert!(f.state.bubble.is_none() && f.state.typing.is_none());
        assert!(f.home.path().join("Documents/essay.odt").exists());
    }

    #[test]
    fn double_click_chooses() {
        let mut f = fx(pick(Kind::Open));
        act(&mut f, Action::Up);
        go(&mut f, "Documents");
        let i = idx(&mut f, "essay.odt", false);
        // The app's double-click: the first click picks, the second puts
        // it down, then opens.
        act(&mut f, Action::PickFile(i));
        act(&mut f, Action::PickFile(i));
        let got = chosen(act(&mut f, Action::Open(i)));
        assert_eq!(got, [f.home.path().join("Documents/essay.odt")]);
    }

    #[test]
    fn folder_names_take_you_in_when_opening_files() {
        let mut f = fx(pick(Kind::Open));
        act(&mut f, Action::Up);
        let i = idx(&mut f, "Documents", true);
        act(&mut f, Action::PickFolder(i));
        assert!(f.state.selection.is_empty());
        assert_eq!(f.state.location.names(), ["Home", "Documents"]);
    }

    #[test]
    fn choosing_ends_the_glow() {
        let mut f = fx(pick(Kind::Open));
        act(&mut f, Action::Up);
        go(&mut f, "Documents");
        let i = idx(&mut f, "notes.txt", false);
        let p = f.home.path().join("Documents/notes.txt");
        assert!(f.state.seen.get(&p).is_none());
        act(&mut f, Action::PickFile(i));
        act(&mut f, Action::Confirm);
        assert!(f.state.seen.get(&p).is_some());
    }

    /// Type `text` into the picker, handing over the index it asks for.
    fn type_in(f: &mut Fx, text: &str) {
        for c in text.chars() {
            if let Effect::Index { roots, hidden } = act(f, Action::Type(c.to_string())) {
                let entries = crate::model::search::index(&roots, hidden, 1000);
                f.state.on_report(
                    crate::worker::Report::Indexed {
                        roots,
                        hidden,
                        entries: std::sync::Arc::new(entries),
                    },
                    now(),
                );
            }
        }
    }

    #[test]
    fn folder_picker_search_flies_and_esc_only_ends_it() {
        let mut f = fx(pick(Kind::Folder));
        type_in(&mut f, "scho");
        assert_eq!(f.state.search.as_ref().unwrap().hits[0].name, "School");
        // Esc ends the search, not the picker.
        assert_eq!(act(&mut f, Action::Escape), Effect::Redraw);
        assert!(f.state.search.is_none());
        type_in(&mut f, "scho");
        act(&mut f, Action::Erase);
        assert_eq!(f.state.search.as_ref().unwrap().query, "sch");
        // Enter flies there; a second Enter chooses it.
        assert_eq!(act(&mut f, Action::Confirm), Effect::Redraw);
        let school = f.home.path().join("Documents/School");
        assert_eq!(f.state.location.current(), &Place::Folder(school.clone()));
        assert!(matches!(
            act(&mut f, Action::Confirm),
            Effect::Finish(Answer::Chosen { paths, .. }) if paths == [school]
        ));
    }

    #[test]
    fn open_picker_peeks_and_save_picker_types_the_name() {
        let mut f = fx(pick(Kind::Open));
        act(&mut f, Action::Next(0));
        let path = f.home.path().join("Documents/notes.txt");
        type_in(&mut f, "notes");
        act(&mut f, Action::Confirm);
        assert_eq!(f.state.found, Some(path.clone()));
        let i = f
            .state
            .contents(now())
            .files
            .iter()
            .position(|s| s.name == "notes.txt")
            .unwrap();
        assert_eq!(act(&mut f, Action::Peek(Some(i))), Effect::Peek(path));
        // Esc closes the peek, not the picker.
        assert_eq!(act(&mut f, Action::Escape), Effect::Redraw);
        assert!(f.state.peek.is_none());
        let mut f = fx(pick(Kind::Save));
        act(&mut f, Action::Type("x".into()));
        assert!(f.state.search.is_none());
        assert!(f.state.picker.as_ref().unwrap().name.ends_with('x'));
    }
}
