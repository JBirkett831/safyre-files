//! Applications: your own drops in it, installers waiting in
//! `~/Applications`, Install and Uninstall.

use std::{
    path::{Path, PathBuf},
    time::SystemTime,
};

use super::{Contents, Effect, Naming, PEEK, Picked, Shown, State};
use crate::model::{
    apps::App,
    glow::glow,
    install::{Record, kind_of},
    ops::{self, Item, Job, Mode},
    place::Place,
    tree::{Kind, list_dir},
};

/// An install or uninstall under way: shown on its bead.
#[derive(Debug, Clone, PartialEq)]
pub struct AppBusy {
    pub verb: &'static str,
    /// 0..=1 when the installer says how far it is.
    pub progress: Option<f32>,
    /// The installer, or the app's `.desktop` file.
    pub path: PathBuf,
}

/// A question about installing.
#[derive(Debug, Clone, PartialEq)]
pub enum Question {
    /// "Uninstall “X”?"
    Uninstall {
        name: String,
        record: Record,
        file: PathBuf,
    },
    /// After the first install: throw installers away once installed?
    RemoveInstallers { installer: PathBuf },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    Yes,
    No,
}

impl Question {
    pub fn text(&self) -> String {
        match self {
            Question::Uninstall { name, .. } => format!("Uninstall “{name}”?"),
            Question::RemoveInstallers { .. } => {
                "Installed. Throw installers away once installed?".into()
            }
        }
    }

    pub fn answers(&self) -> [(Reply, &'static str); 2] {
        match self {
            Question::Uninstall { .. } => [(Reply::Yes, "Uninstall"), (Reply::No, "Keep it")],
            Question::RemoveInstallers { .. } => {
                [(Reply::Yes, "Yes, always"), (Reply::No, "No, keep them")]
            }
        }
    }
}

const ONLY_APPS: &str = "Only apps live in Applications";

impl State {
    fn app_shown(&self, i: usize, a: &App, now: SystemTime) -> Shown {
        Shown {
            name: a.name.clone(),
            path: None,
            glow: glow(a.born, self.seen.get(&a.file), now),
            peek: vec![],
            place: None,
            app: Some(i),
            fixed: false,
            dim: false,
        }
    }

    /// Applications itself (`group` None) or one of your drops in it.
    pub(super) fn list_apps(&self, group: Option<&str>, now: SystemTime) -> Contents {
        let mut c = Contents::default();
        let in_group = |a: &App, g: Option<&str>| self.groups.group_of(&a.id) == g;
        match group {
            None => {
                for g in &self.groups.groups {
                    let apps: Vec<(usize, &App)> = self
                        .apps
                        .iter()
                        .enumerate()
                        .filter(|(_, a)| in_group(a, Some(&g.name)))
                        .collect();
                    c.folders.push(Shown {
                        name: g.name.clone(),
                        path: None,
                        glow: apps
                            .iter()
                            .map(|(i, a)| self.app_shown(*i, a, now).glow)
                            .fold(0.0, f32::max),
                        peek: apps
                            .iter()
                            .take(PEEK)
                            .map(|(_, a)| a.name.clone())
                            .collect(),
                        place: Some(Place::AppGroup(g.name.clone())),
                        app: None,
                        fixed: false,
                        dim: false,
                    });
                }
            }
            Some(g) if self.groups.get(g).is_none() => {
                c.error = Some("That drop is gone".into());
                return c;
            }
            Some(_) => {}
        }
        c.files = self
            .apps
            .iter()
            .enumerate()
            .filter(|(_, a)| in_group(a, group))
            .map(|(i, a)| self.app_shown(i, a, now))
            .collect();
        if group.is_none() {
            c.files.extend(self.installers(now));
        }
        c
    }

    /// Installers saved in `~/Applications` that aren't installed: faint
    /// beads with Install.
    fn installers(&self, now: SystemTime) -> Vec<Shown> {
        let Ok(entries) = list_dir(&self.install_paths.installers, false) else {
            return Vec::new();
        };
        entries
            .into_iter()
            .filter(|e| e.kind == Kind::File && kind_of(&e.path).is_some())
            .filter(|e| {
                let real = std::fs::canonicalize(&e.path).unwrap_or_else(|_| e.path.clone());
                !self.ledger.installed_from(&real)
            })
            .map(|e| Shown {
                glow: glow(e.born, self.seen.get(&e.path), now),
                name: e.name,
                path: Some(e.path),
                peek: vec![],
                place: None,
                app: None,
                fixed: false,
                dim: true,
            })
            .collect()
    }

    fn say_saved(&mut self, r: std::io::Result<()>) {
        if let Err(e) = r {
            self.message = Some(format!("Couldn't save your drops: {e}"));
        }
    }

    /// Put carried apps into Applications (`group` None) or one of your
    /// drops; `wrap` makes a new drop for them. Carried installers go to
    /// the real `~/Applications` folder; nothing else can go in.
    pub(super) fn place_apps(&mut self, group: Option<String>, wrap: Option<String>) -> Effect {
        if self.selection.is_empty() {
            return self.say("Pick something first");
        }
        let ids: Vec<String> = self
            .selection
            .iter()
            .filter(|p| p.app)
            .filter_map(|p| self.apps.iter().find(|a| a.file == p.path))
            .map(|a| a.id.clone())
            .collect();
        let dir = self.install_paths.installers.clone();
        let installers: Vec<Picked> = self
            .selection
            .iter()
            .filter(|p| !p.app && !p.group && !p.folder)
            .filter(|p| kind_of(&p.path).is_some() && !self.in_trash(&p.path))
            .cloned()
            .collect();
        let others = self.selection.len() - ids.len() - installers.len();
        if ids.is_empty() && installers.is_empty() {
            return self.say(ONLY_APPS);
        }
        let target = match wrap {
            Some(name) => match self.groups.add(&name) {
                Ok(()) => Some(name),
                Err(why) => return self.say(why),
            },
            None => group,
        };
        if !ids.is_empty() {
            if let Err(why) = self.groups.put(&ids, target.as_deref()) {
                return self.say(why);
            }
            let saved = self.groups.save();
            self.say_saved(saved);
            let apps = &self.apps;
            self.selection
                .retain(|p| !(p.app && apps.iter().any(|a| a.file == p.path)));
        }
        if target.is_some() && self.message.is_none() && !installers.is_empty() {
            self.message = Some("Installers stay in Applications itself".into());
        }
        if others > 0 && self.message.is_none() {
            self.message = Some(ONLY_APPS.into());
        }
        self.cache = None;
        // Installers already in ~/Applications: just put down.
        let (here, moving): (Vec<Picked>, Vec<Picked>) = installers
            .into_iter()
            .partition(|p| p.path.parent() == Some(&*dir));
        self.selection
            .retain(|s| !here.iter().any(|p| p.path == s.path));
        if moving.is_empty() {
            return Effect::Redraw;
        }
        if self.busy.is_some() {
            return self.say("One thing at a time: wait for this one to finish");
        }
        if let Err(e) = std::fs::create_dir_all(&dir) {
            return self.say(&format!("Couldn't make the Applications folder: {e}"));
        }
        let job = Job {
            mode: Mode::Move,
            items: moving
                .iter()
                .map(|p| Item::new(p.path.clone(), dir.clone()))
                .collect(),
            make_dir: None,
            trash: self.trash.clone(),
            force_copy: false,
            make_parents: false,
            stop: crate::model::ops::Stop::default(),
        };
        if let Err(why) = ops::check(&job) {
            return self.say(&why);
        }
        self.ask_or_run(job, moving)
    }

    /// A name typed for one of your drops.
    pub(super) fn confirm_group(&mut self, what: Naming, name: String) -> Effect {
        match what {
            Naming::NewGroup => {
                if let Err(why) = self.groups.add(&name) {
                    return self.say(why);
                }
                self.typing = None;
                let saved = self.groups.save();
                self.say_saved(saved);
            }
            Naming::AsOneGroup => {
                if self.groups.get(&name).is_some() {
                    return self.say("That name is taken");
                }
                if let Err(why) = crate::model::groups::check_name(&name) {
                    return self.say(why);
                }
                self.typing = None;
                return self.place_apps(None, Some(name));
            }
            Naming::RenameGroup(old) => {
                if let Err(why) = self.groups.rename(&old, &name) {
                    return self.say(why);
                }
                self.typing = None;
                let saved = self.groups.save();
                self.say_saved(saved);
                for s in &mut self.selection {
                    if s.group && s.name == old {
                        s.name = name.clone();
                        s.path = PathBuf::from(&name);
                    }
                }
            }
            _ => return Effect::None,
        }
        self.cache = None;
        Effect::Redraw
    }

    /// Remove the carried drops of Applications: their apps stay in
    /// Applications itself.
    pub(super) fn remove_drops(&mut self) -> Effect {
        let names: Vec<String> = self
            .selection
            .iter()
            .filter(|p| p.group)
            .map(|p| p.name.clone())
            .collect();
        if names.is_empty() {
            return self.say("Pick one of your drops in Applications");
        }
        for n in &names {
            self.groups.remove(n);
        }
        let saved = self.groups.save();
        self.selection.retain(|p| !p.group);
        self.cache = None;
        if let Place::AppGroup(g) = self.location.current()
            && names.contains(g)
        {
            self.location.up();
        }
        self.message = Some(if names.len() == 1 {
            "The drop is gone; its apps stay in Applications".into()
        } else {
            "The drops are gone; their apps stay in Applications".into()
        });
        self.say_saved(saved);
        Effect::Redraw
    }

    /// Whether something carried can go into Applications: an app, or
    /// (into Applications itself) an installer.
    pub(super) fn carries_for_apps(&self, into_group: bool) -> bool {
        self.selection.iter().any(|p| {
            p.app
                || (!into_group
                    && !p.group
                    && !p.folder
                    && kind_of(&p.path).is_some()
                    && !self.in_trash(&p.path))
        })
    }

    /// Whether `p` is in the real `~/Applications`.
    pub fn in_installers(&self, p: &Path) -> bool {
        p.parent() == Some(&*self.install_paths.installers)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::*;
    use super::super::{Action, Choice, ZOOM_TIME};
    use super::*;
    use std::fs;

    fn apps_fixture() -> Fixture {
        let mut f = fixture_with_apps(&["Firefox", "Steam", "Krita", "GIMP"]);
        fs::create_dir_all(f.home.path().join("Applications")).unwrap();
        fs::write(f.home.path().join("Applications/Tool-1.AppImage"), "x").unwrap();
        fs::write(f.home.path().join("Applications/notes.txt"), "x").unwrap();
        f.state.refresh();
        f
    }

    fn in_apps(f: &mut Fixture, now: SystemTime) -> SystemTime {
        go_into(f, "Applications", now)
    }

    fn shown(f: &mut Fixture, now: SystemTime) -> (Vec<String>, Vec<String>) {
        let c = f.state.contents(now).clone();
        (
            c.folders.iter().map(|s| s.name.clone()).collect(),
            c.files.iter().map(|s| s.name.clone()).collect(),
        )
    }

    fn pick_app(f: &mut Fixture, name: &str, now: SystemTime) {
        let i = file_index(f, name);
        f.state.on_action(Action::PickFile(i), now);
    }

    #[test]
    fn applications_show_groups_then_apps() {
        let mut f = apps_fixture();
        f.state.groups.add("Games").unwrap();
        f.state
            .groups
            .put(&["Steam.desktop".to_string()], Some("Games"))
            .unwrap();
        let now = in_apps(&mut f, SystemTime::now());
        let (folders, files) = shown(&mut f, now);
        assert_eq!(folders, ["Games"]);
        assert_eq!(files, ["Firefox", "GIMP", "Krita", "Tool-1.AppImage"]);
        let c = f.state.contents(now).clone();
        assert_eq!(c.folders[0].peek, ["Steam"]);
        let now = go_into(&mut f, "Games", now + ZOOM_TIME);
        assert_eq!(shown(&mut f, now).1, ["Steam"]);
        assert_eq!(f.state.location.names(), ["Home", "Applications", "Games"]);
    }

    #[test]
    fn installers_in_applications_are_dim() {
        let mut f = apps_fixture();
        let now = in_apps(&mut f, SystemTime::now());
        let c = f.state.contents(now).clone();
        let tool = c
            .files
            .iter()
            .find(|s| s.name == "Tool-1.AppImage")
            .unwrap();
        assert!(tool.dim);
        assert!(c.files.iter().filter(|s| s.app.is_some()).all(|s| !s.dim));
        assert!(!c.files.iter().any(|s| s.name == "notes.txt"));
    }

    #[test]
    fn installed_installers_are_not_shown() {
        let mut f = apps_fixture();
        let tool = f.home.path().join("Applications/Tool-1.AppImage");
        f.state.ledger.add(Record {
            kind: crate::model::install::Kind::AppImage,
            key: "tool-1".into(),
            desktops: vec!["safyre-appimage-tool-1.desktop".into()],
            from: fs::canonicalize(&tool).unwrap(),
        });
        let now = in_apps(&mut f, SystemTime::now());
        assert!(
            !shown(&mut f, now)
                .1
                .contains(&"Tool-1.AppImage".to_string())
        );
    }

    #[test]
    fn group_apps_as_one_drop() {
        let mut f = apps_fixture();
        let now = in_apps(&mut f, SystemTime::now());
        pick_app(&mut f, "Steam", now);
        pick_app(&mut f, "GIMP", now);
        f.state.on_action(Action::EmptySpot(10.0, 10.0), now);
        assert_eq!(
            f.state.bubble.as_ref().unwrap().choices,
            [Choice::OneByOne, Choice::AsOneDrop]
        );
        f.state.on_action(Action::Choose(Choice::AsOneDrop), now);
        f.state.on_action(Action::Type("Fun".into()), now);
        assert_eq!(f.state.on_action(Action::Confirm, now), Effect::Redraw);
        assert!(f.state.selection.is_empty());
        assert_eq!(
            shown(&mut f, now),
            (
                vec!["Fun".into()],
                vec!["Firefox".into(), "Krita".into(), "Tool-1.AppImage".into()]
            )
        );
        // Kept in the config file.
        let back = crate::model::groups::Groups::load(
            &f.home.path().join(".config/safyre-files/app-groups.tsv"),
        );
        assert_eq!(
            back.get("Fun").unwrap().apps,
            ["Steam.desktop", "GIMP.desktop"]
        );
    }

    #[test]
    fn put_apps_in_a_group_and_back_out() {
        let mut f = apps_fixture();
        f.state.groups.add("Games").unwrap();
        let now = in_apps(&mut f, SystemTime::now());
        pick_app(&mut f, "Steam", now);
        let i = folder_index(&mut f, "Games");
        let games = f.state.contents(now).folders[i].clone();
        assert!(f.state.accepts(&games));
        f.state.on_action(Action::PutIn(i), now);
        assert_eq!(f.state.groups.group_of("Steam.desktop"), Some("Games"));
        assert!(f.state.selection.is_empty());
        // Back out: into the drop, pick it, out to Applications, one by one.
        let now = go_into(&mut f, "Games", now + ZOOM_TIME);
        pick_app(&mut f, "Steam", now);
        f.state.on_action(Action::Up, now);
        let now = now + ZOOM_TIME;
        f.state.on_action(Action::EmptySpot(5.0, 5.0), now);
        f.state.on_action(Action::Choose(Choice::OneByOne), now);
        assert_eq!(f.state.groups.group_of("Steam.desktop"), None);
        assert!(shown(&mut f, now).1.contains(&"Steam".to_string()));
    }

    #[test]
    fn new_empty_group() {
        let mut f = apps_fixture();
        let now = in_apps(&mut f, SystemTime::now());
        f.state.on_action(Action::EmptySpot(1.0, 1.0), now);
        assert_eq!(f.state.bubble.as_ref().unwrap().choices, [Choice::NewDrop]);
        f.state.on_action(Action::Choose(Choice::NewDrop), now);
        f.state.on_action(Action::Type("Art".into()), now);
        f.state.on_action(Action::Confirm, now);
        assert_eq!(shown(&mut f, now).0, ["Art"]);
        // Inside a drop: no drops in drops.
        let now = go_into(&mut f, "Art", now + ZOOM_TIME);
        f.state.on_action(Action::EmptySpot(1.0, 1.0), now);
        assert!(f.state.bubble.is_none());
        assert_eq!(shown(&mut f, now), (vec![], vec![]));
    }

    #[test]
    fn rename_and_remove_a_group() {
        let mut f = apps_fixture();
        f.state.groups.add("Games").unwrap();
        f.state
            .groups
            .put(&["Steam.desktop".to_string()], Some("Games"))
            .unwrap();
        let now = in_apps(&mut f, SystemTime::now());
        let i = folder_index(&mut f, "Games");
        f.state.on_action(Action::PickFolder(i), now);
        assert!(f.state.selection[0].group);
        assert!(f.state.renamable().is_ok());
        f.state.on_action(Action::Rename, now);
        assert_eq!(f.state.typing.as_ref().unwrap().text, "Games");
        f.state.typing.as_mut().unwrap().text = "Play".into();
        f.state.on_action(Action::Confirm, now);
        assert_eq!(f.state.groups.group_of("Steam.desktop"), Some("Play"));
        assert_eq!(f.state.selection[0].name, "Play");
        // Trash leaves a drop alone; Remove drop removes it, apps stay.
        f.state.on_action(Action::TrashIt, now);
        assert!(f.state.groups.get("Play").is_some());
        f.state.on_action(Action::RemoveDrop, now);
        assert!(f.state.groups.get("Play").is_none());
        assert!(f.state.selection.is_empty());
        assert!(shown(&mut f, now).1.contains(&"Steam".to_string()));
        assert_eq!(
            f.state.message.as_deref(),
            Some("The drop is gone; its apps stay in Applications")
        );
    }

    #[test]
    fn uninstalled_app_leaves_its_group_quietly() {
        let mut f = apps_fixture();
        f.state.groups.add("Games").unwrap();
        f.state
            .groups
            .put(
                &["Gone.desktop".to_string(), "Steam.desktop".to_string()],
                Some("Games"),
            )
            .unwrap();
        let now = in_apps(&mut f, SystemTime::now());
        assert_eq!(f.state.contents(now).folders[0].peek, ["Steam"]);
        let now = go_into(&mut f, "Games", now + ZOOM_TIME);
        assert_eq!(shown(&mut f, now).1, ["Steam"]);
        // A drop removed from under you: says so.
        f.state.groups.remove("Games");
        f.state.refresh();
        f.state.cache = None;
        assert_eq!(
            f.state.contents(now).error.as_deref(),
            Some("That drop is gone")
        );
    }

    #[test]
    fn apps_still_stay_in_applications() {
        let mut f = apps_fixture();
        f.state.groups.add("Games").unwrap();
        let now = in_apps(&mut f, SystemTime::now());
        pick_app(&mut f, "Steam", now);
        let g = folder_index(&mut f, "Games");
        f.state.on_action(Action::PickFolder(g), now);
        f.state.on_action(Action::Ring(0), now);
        let now = now + ZOOM_TIME;
        let i = folder_index(&mut f, "Documents");
        f.state.on_action(Action::PutIn(i), now);
        assert_eq!(
            f.state.message.as_deref(),
            Some("Apps stay in Applications")
        );
        assert_eq!(f.state.selection.len(), 2);
        f.state.on_action(Action::CopyPath, now);
        assert_eq!(f.state.message.as_deref(), Some("Pick something first"));
        // A file can't go into Applications.
        f.state.on_action(Action::LetGo, now);
        let t = file_index(&mut f, "todo.txt");
        f.state.on_action(Action::PickFile(t), now);
        let now = in_apps(&mut f, now);
        f.state.on_action(Action::EmptySpot(1.0, 1.0), now);
        assert_eq!(f.state.message.as_deref(), Some(ONLY_APPS));
        assert!(f.state.bubble.is_none());
        let a = folder_index(&mut f, "Games");
        f.state.on_action(Action::PutIn(a), now);
        assert_eq!(f.state.message.as_deref(), Some(ONLY_APPS));
        assert!(f.home.path().join("todo.txt").exists());
    }

    #[test]
    fn installers_placed_in_applications_go_to_the_folder() {
        let mut f = apps_fixture();
        fs::write(f.home.path().join("Downloads/Game.AppImage"), "x").unwrap();
        let now = go_into(&mut f, "Downloads", SystemTime::now());
        let i = file_index(&mut f, "Game.AppImage");
        f.state.on_action(Action::PickFile(i), now);
        f.state.on_action(Action::Ring(0), now);
        let now = in_apps(&mut f, now + ZOOM_TIME);
        f.state.on_action(Action::EmptySpot(1.0, 1.0), now);
        let e = f.state.on_action(Action::Choose(Choice::OneByOne), now);
        finish(&mut f, e, now);
        assert!(f.home.path().join("Applications/Game.AppImage").exists());
        assert!(shown(&mut f, now).1.contains(&"Game.AppImage".to_string()));
    }

    #[test]
    fn real_applications_folder_not_doubled_at_home() {
        let mut f = apps_fixture();
        let (folders, _) = shown(&mut f, SystemTime::now());
        assert_eq!(folders.iter().filter(|n| *n == "Applications").count(), 1);
    }
}
