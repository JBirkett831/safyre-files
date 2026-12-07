//! Applications: your own drops in it, installers waiting in
//! `~/Applications`, Install and Uninstall.

use std::{path::PathBuf, time::SystemTime};

use super::{Contents, Effect, Naming, PEEK, Picked, Shown, State};
use crate::model::{
    glow::glow,
    install::{Record, kind_of},
    ops::{self, Item, Job, Mode},
    place::Place,
    tree::{Kind, list_dir},
};
use crate::{
    model::{
        apps::{App, Known, load_apps},
        install::{Kind as Installer, Removal, removal},
    },
    worker::{AppJob, AppWork, Report},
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
            inside: vec![],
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
                        inside: apps
                            .iter()
                            .take(PEEK)
                            .map(|(_, a)| crate::model::tree::Inner {
                                name: a.name.clone(),
                                folder: false,
                                icon: a.icon.clone(),
                            })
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
                inside: vec![],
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
        // Every change is saved at once, so the file is the truth: another
        // window's changes are kept.
        self.groups.reload();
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
        self.groups.reload();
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
        self.groups.reload();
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

    /// Install into (and keep Safyre's config in) these folders.
    pub fn set_install_paths(&mut self, paths: crate::model::install::Paths) {
        self.groups = crate::model::groups::Groups::load(&paths.config.join("app-groups.tsv"));
        self.ledger = crate::model::install::Ledger::load(&paths.ledger());
        self.settings = crate::model::install::Settings::load(&paths.settings());
        self.install_paths = paths;
        self.cache = None;
    }

    /// The one carried installer, if that is what is carried.
    pub fn installable(&self) -> Option<(PathBuf, Installer)> {
        let [p] = self.selection.as_slice() else {
            return None;
        };
        if p.app || p.group || p.folder || self.in_trash(&p.path) {
            return None;
        }
        Some((p.path.clone(), kind_of(&p.path)?))
    }

    /// The one carried app and what Uninstall may do with it.
    pub fn uninstallable(&self) -> Option<(App, Removal)> {
        let [p] = self.selection.as_slice() else {
            return None;
        };
        let app = self.apps.iter().find(|a| p.app && a.file == p.path)?;
        Some((app.clone(), removal(app, &self.ledger, &self.install_paths)))
    }

    pub(super) fn install(&mut self, path: PathBuf, kind: Installer) -> Effect {
        if self.app_busy.is_some() {
            return self.say("One install at a time: wait for this one to finish");
        }
        if self.busy_with(&path) {
            return self.say("Wait for the move to finish");
        }
        self.selection.retain(|s| s.path != path);
        self.bubble = None;
        self.app_busy = Some(AppBusy {
            verb: "Installing",
            progress: None,
            path: path.clone(),
        });
        Effect::App(AppJob {
            work: AppWork::Install { file: path, kind },
            paths: self.install_paths.clone(),
        })
    }

    pub(super) fn ask_uninstall(&mut self) -> Effect {
        match self.uninstallable() {
            Some((app, Removal::Remove(record))) => {
                if self.app_busy.is_some() {
                    return self.say("One install at a time: wait for this one to finish");
                }
                self.bubble = None;
                self.question = Some(Question::Uninstall {
                    name: app.name,
                    record,
                    file: app.file,
                });
                Effect::Redraw
            }
            Some((app, Removal::System)) => {
                self.say(&format!("“{}” is part of the system", app.name))
            }
            None => self.say("Pick one app to uninstall"),
        }
    }

    pub(super) fn reply(&mut self, r: super::Reply, now: SystemTime) -> Effect {
        match self.question.take() {
            Some(Question::Uninstall { name, record, file }) => {
                if r == Reply::No {
                    return Effect::Redraw;
                }
                if self.app_busy.is_some() {
                    return self.say("One install at a time: wait for this one to finish");
                }
                self.selection.retain(|s| s.path != file);
                self.app_busy = Some(AppBusy {
                    verb: "Uninstalling",
                    progress: None,
                    path: file,
                });
                Effect::App(AppJob {
                    work: AppWork::Uninstall { name, record },
                    paths: self.install_paths.clone(),
                })
            }
            Some(Question::RemoveInstallers { installer }) => {
                self.settings.remove_installers = Some(r == Reply::Yes);
                if let Err(e) = self.settings.save() {
                    self.message = Some(format!("Couldn't remember that: {e}"));
                }
                if r == Reply::Yes {
                    self.throw_away(installer, now)
                } else {
                    Effect::Redraw
                }
            }
            None => Effect::None,
        }
    }

    /// Put a used installer in the Trash (30 days to change your mind).
    fn throw_away(&mut self, installer: PathBuf, _now: SystemTime) -> Effect {
        if std::fs::symlink_metadata(&installer).is_err() || self.in_trash(&installer) {
            return Effect::Redraw;
        }
        if self.busy.is_some() {
            self.message = Some("The installer stays: something else is moving".into());
            return Effect::Redraw;
        }
        let job = Job {
            mode: Mode::Trash,
            items: vec![Item::new(installer.clone(), PathBuf::new())],
            make_dir: None,
            trash: self.trash.clone(),
            force_copy: false,
            make_parents: false,
            stop: crate::model::ops::Stop::default(),
        };
        if ops::check(&job).is_err() {
            return Effect::Redraw;
        }
        self.selection.retain(|s| s.path != installer);
        self.launch(job, Vec::new())
    }

    /// Read the app list again (after installing or uninstalling): new
    /// apps glow.
    pub fn reload_apps(&mut self, now: SystemTime) {
        let Some((dirs, known)) = &self.apps_source else {
            return;
        };
        let mut apps = load_apps(dirs);
        let mut known = Known::load(known);
        known.stamp(&mut apps, now);
        if let Err(e) = known.save() {
            eprintln!("safyre-files: can't save the app list: {e}");
        }
        self.apps = apps;
        let apps = &self.apps;
        self.selection
            .retain(|p| !p.app || apps.iter().any(|a| a.file == p.path));
        self.cache = None;
    }

    pub(super) fn on_app_report(&mut self, r: Report, now: SystemTime) -> Effect {
        let done = match r {
            Report::AppProgress(f) => {
                if let Some(b) = &mut self.app_busy {
                    b.progress = Some(f.clamp(0.0, 1.0));
                }
                return Effect::Redraw;
            }
            Report::AppDone(d) => *d,
            _ => return Effect::None,
        };
        self.app_busy = None;
        self.cache = None;
        let mut effect = Effect::Redraw;
        match (done.job.work, done.result) {
            (AppWork::Install { file, .. }, Ok(Some(installed))) => {
                if let Some(r) = installed.record {
                    self.ledger.reload();
                    self.ledger.add(r);
                    if let Err(e) = self.ledger.save() {
                        eprintln!("safyre-files: can't write down what was installed: {e}");
                    }
                }
                self.reload_apps(now);
                let name = self
                    .apps
                    .iter()
                    .find(|a| installed.desktops.contains(&a.id))
                    .map(|a| a.name.clone());
                self.message = Some(match name {
                    Some(n) => format!("“{n}” is in Applications"),
                    None => "Installed".into(),
                });
                if std::fs::symlink_metadata(&file).is_ok() {
                    match self.settings.remove_installers {
                        Some(true) => effect = self.throw_away(file, now),
                        Some(false) => {}
                        None => {
                            self.question = Some(Question::RemoveInstallers { installer: file })
                        }
                    }
                }
            }
            (AppWork::Install { .. }, Ok(None)) => self.message = Some("Installed".into()),
            (AppWork::Uninstall { name, record }, Ok(_)) => {
                self.ledger.reload();
                self.ledger.remove(record.kind, &record.key);
                if let Err(e) = self.ledger.save() {
                    eprintln!("safyre-files: can't write down what was uninstalled: {e}");
                }
                self.reload_apps(now);
                self.message = Some(format!("“{name}” was uninstalled"));
            }
            (_, Err(why)) => self.message = Some(why),
        }
        effect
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
        f.state.groups.save().unwrap();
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
            tid: String::new(),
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
        f.state.groups.save().unwrap();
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
        f.state.groups.save().unwrap();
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
        f.state.groups.save().unwrap();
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
        f.state.groups.save().unwrap();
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

    fn installer_in_downloads(
        f: &mut Fixture,
        name: &str,
        now: SystemTime,
    ) -> (PathBuf, SystemTime) {
        let p = f.home.path().join("Downloads").join(name);
        fs::write(&p, "x").unwrap();
        let now = go_into(f, "Downloads", now);
        let i = file_index(f, name);
        f.state.on_action(Action::PickFile(i), now);
        (p, now)
    }

    fn done(
        job: AppJob,
        result: Result<Option<crate::model::install::Installed>, String>,
    ) -> Report {
        Report::AppDone(Box::new(crate::worker::AppDone { job, result }))
    }

    #[test]
    fn install_offered_for_one_installer() {
        let mut f = apps_fixture();
        let (p, now) = installer_in_downloads(&mut f, "Krita 5.AppImage", SystemTime::now());
        assert_eq!(
            f.state.installable(),
            Some((p.clone(), Installer::AppImage))
        );
        fs::write(f.home.path().join("Downloads/a.txt"), "").unwrap();
        f.state.refresh();
        let i = file_index(&mut f, "a.txt");
        f.state.on_action(Action::PickFile(i), now);
        assert_eq!(f.state.installable(), None, "two carried");
        f.state.on_action(Action::LetGo, now);
        f.state.on_action(Action::PickFile(i), now);
        assert_eq!(f.state.installable(), None, "not an installer");
        f.state.on_action(Action::Install, now);
        assert!(
            f.state
                .message
                .as_deref()
                .unwrap()
                .starts_with("Pick one installer")
        );
    }

    #[test]
    fn install_runs_off_thread_and_marks_busy() {
        let mut f = apps_fixture();
        let (p, now) = installer_in_downloads(&mut f, "gimp.flatpakref", SystemTime::now());
        let e = f.state.on_action(Action::Install, now);
        assert_eq!(
            e,
            Effect::App(AppJob {
                work: AppWork::Install {
                    file: p.clone(),
                    kind: Installer::FlatpakRef
                },
                paths: f.state.install_paths.clone(),
            })
        );
        assert!(
            f.state
                .install_paths
                .applications
                .starts_with(f.home.path())
        );
        assert_eq!(f.state.app_busy.as_ref().unwrap().path, p);
        assert!(f.state.selection.is_empty());
        f.state.on_report(Report::AppProgress(0.4), now);
        assert_eq!(f.state.app_busy.as_ref().unwrap().progress, Some(0.4));
        // One at a time.
        let i = file_index(&mut f, "gimp.flatpakref");
        f.state.on_action(Action::PickFile(i), now);
        assert_eq!(f.state.on_action(Action::Install, now), Effect::Redraw);
        assert_eq!(
            f.state.message.as_deref(),
            Some("One install at a time: wait for this one to finish")
        );
    }

    /// Point the app list at a folder in the test's home.
    fn app_dir(f: &mut Fixture) -> PathBuf {
        let dir = f.home.path().join("apps");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("old.desktop"),
            "[Desktop Entry]\nType=Application\nName=Old\nExec=old\n",
        )
        .unwrap();
        let known = f.home.path().join("known.tsv");
        // Not the first run: what appears later is new.
        let mut k = Known::load(&known);
        let mut apps = load_apps(std::slice::from_ref(&dir));
        k.stamp(&mut apps, SystemTime::now());
        k.save().unwrap();
        f.state.apps_source = Some((vec![dir.clone()], known));
        f.state.reload_apps(SystemTime::now());
        dir
    }

    fn installed(id: &str, from: &std::path::Path) -> crate::model::install::Installed {
        crate::model::install::Installed {
            record: Some(Record {
                tid: String::new(),
                kind: Installer::AppImage,
                key: "krita".into(),
                desktops: vec![id.into()],
                from: from.to_path_buf(),
            }),
            desktops: vec![id.into()],
        }
    }

    #[test]
    fn installed_app_glows_and_installer_question_asked_once() {
        let mut f = apps_fixture();
        let dir = app_dir(&mut f);
        let (p, now) = installer_in_downloads(&mut f, "Krita.AppImage", SystemTime::now());
        let Effect::App(job) = f.state.on_action(Action::Install, now) else {
            panic!("an install job");
        };
        // What the worker would have done.
        fs::write(
            dir.join("safyre-appimage-krita.desktop"),
            "[Desktop Entry]\nType=Application\nName=Krita\nExec=k\n",
        )
        .unwrap();
        let id = "safyre-appimage-krita.desktop";
        f.state
            .on_report(done(job.clone(), Ok(Some(installed(id, &p)))), now);
        assert!(f.state.app_busy.is_none());
        assert_eq!(
            f.state.message.as_deref(),
            Some("“Krita” is in Applications")
        );
        assert!(f.state.ledger.by_desktop(id).is_some());
        let saved = crate::model::install::Ledger::load(&f.state.install_paths.ledger());
        assert!(saved.by_desktop(id).is_some(), "written down");
        // Asked about the installer; nothing else can be done meanwhile.
        assert!(matches!(
            f.state.question,
            Some(Question::RemoveInstallers { .. })
        ));
        assert_eq!(f.state.on_action(Action::LetGo, now), Effect::None);
        f.state.on_action(Action::Reply(Reply::No), now);
        assert!(f.state.question.is_none());
        assert!(p.exists());
        assert_eq!(
            crate::model::install::Settings::load(&f.state.install_paths.settings())
                .remove_installers,
            Some(false)
        );
        // It glows in Applications.
        f.state.on_action(Action::Ring(0), now);
        let now = in_apps(&mut f, now + ZOOM_TIME);
        let c = f.state.contents(now).clone();
        let krita = c.files.iter().find(|s| s.name == "Krita").unwrap();
        assert!(krita.glow > 0.9, "{}", krita.glow);
        let old = c.files.iter().find(|s| s.name == "Old").unwrap();
        assert_eq!(old.glow, 0.0);
        // Next time: not asked again.
        f.state
            .on_report(done(job, Ok(Some(installed(id, &p)))), now);
        assert!(f.state.question.is_none());
        assert!(p.exists());
    }

    #[test]
    fn remembered_answer_throws_installer_away() {
        let mut f = apps_fixture();
        f.state.settings.remove_installers = Some(true);
        let (p, now) = installer_in_downloads(&mut f, "tree.rpm", SystemTime::now());
        let Effect::App(job) = f.state.on_action(Action::Install, now) else {
            panic!("an install job");
        };
        let e = f
            .state
            .on_report(done(job, Ok(Some(installed("tree.desktop", &p)))), now);
        assert!(f.state.question.is_none());
        finish(&mut f, e, now);
        assert!(!p.exists());
        assert_eq!(
            f.state.trash.list().len(),
            1,
            "in the Trash, not gone for good"
        );
        // First time, answered Yes: thrown away too, and remembered.
        let mut f = apps_fixture();
        let (p, now) = installer_in_downloads(&mut f, "tree.rpm", SystemTime::now());
        let Effect::App(job) = f.state.on_action(Action::Install, now) else {
            panic!("an install job");
        };
        f.state
            .on_report(done(job, Ok(Some(installed("tree.desktop", &p)))), now);
        let e = f.state.on_action(Action::Reply(Reply::Yes), now);
        finish(&mut f, e, now);
        assert!(!p.exists());
        assert_eq!(f.state.settings.remove_installers, Some(true));
    }

    #[test]
    fn uninstall_asks_first() {
        let mut f = fixture_with_apps(&["tree", "Firefox"]);
        let record = Record {
            tid: "1765100000".into(),
            kind: Installer::Rpm,
            key: "tree".into(),
            desktops: vec!["tree.desktop".into()],
            from: PathBuf::new(),
        };
        f.state.ledger.add(record.clone());
        let now = in_apps(&mut f, SystemTime::now());
        pick_app(&mut f, "tree", now);
        f.state.on_action(Action::Uninstall, now);
        assert_eq!(
            f.state.question.as_ref().unwrap().text(),
            "Uninstall “tree”?"
        );
        assert_eq!(
            f.state.on_action(Action::Reply(Reply::No), now),
            Effect::Redraw
        );
        assert!(f.state.question.is_none());
        assert!(f.state.app_busy.is_none());
        f.state.on_action(Action::Uninstall, now);
        let e = f.state.on_action(Action::Reply(Reply::Yes), now);
        let Effect::App(job) = e else {
            panic!("an uninstall job, got {e:?}");
        };
        assert_eq!(
            job.work,
            AppWork::Uninstall {
                name: "tree".into(),
                record: record.clone()
            }
        );
        assert_eq!(f.state.app_busy.as_ref().unwrap().verb, "Uninstalling");
        f.state.on_report(done(job, Ok(None)), now);
        assert!(f.state.ledger.records.is_empty());
        assert_eq!(f.state.message.as_deref(), Some("“tree” was uninstalled"));
        // Escape closes the question without uninstalling.
        f.state.ledger.add(record);
        pick_app(&mut f, "tree", now);
        f.state.on_action(Action::Uninstall, now);
        assert_eq!(f.state.on_action(Action::Escape, now), Effect::Redraw);
        assert!(f.state.question.is_none() && f.state.app_busy.is_none());
    }

    #[test]
    fn system_app_says_part_of_the_system() {
        let mut f = apps_fixture();
        let now = in_apps(&mut f, SystemTime::now());
        pick_app(&mut f, "Firefox", now);
        assert_eq!(f.state.uninstallable().unwrap().1, Removal::System);
        assert_eq!(f.state.on_action(Action::Uninstall, now), Effect::Redraw);
        assert_eq!(
            f.state.message.as_deref(),
            Some("“Firefox” is part of the system")
        );
        assert!(f.state.question.is_none());
        assert!(f.state.app_busy.is_none());
        // A reply with no question does nothing.
        assert_eq!(
            f.state.on_action(Action::Reply(Reply::Yes), now),
            Effect::None
        );
    }

    #[test]
    fn failed_install_says_why() {
        let mut f = apps_fixture();
        let (_p, now) = installer_in_downloads(&mut f, "x.rpm", SystemTime::now());
        let Effect::App(job) = f.state.on_action(Action::Install, now) else {
            panic!("an install job");
        };
        f.state
            .on_report(done(job, Err("Installing was cancelled".into())), now);
        assert_eq!(f.state.message.as_deref(), Some("Installing was cancelled"));
        assert!(f.state.app_busy.is_none());
        assert!(f.state.question.is_none());
        assert!(f.state.ledger.records.is_empty());
    }

    #[test]
    fn double_click_dim_installer_installs() {
        let mut f = apps_fixture();
        let now = in_apps(&mut f, SystemTime::now());
        let i = file_index(&mut f, "Tool-1.AppImage");
        let e = f.state.on_action(Action::Open(i), now);
        let Effect::App(job) = e else {
            panic!("an install job, got {e:?}");
        };
        assert_eq!(
            job.work,
            AppWork::Install {
                file: f.home.path().join("Applications/Tool-1.AppImage"),
                kind: Installer::AppImage
            }
        );
    }

    #[test]
    fn another_windows_changes_are_kept() {
        let mut f = apps_fixture();
        let paths = f.state.install_paths.clone();
        // Another window installs something and makes a drop meanwhile.
        let mut other = crate::model::install::Ledger::load(&paths.ledger());
        other.add(Record {
            tid: "1765100000".into(),
            kind: Installer::Rpm,
            key: "tree".into(),
            desktops: vec!["tree.desktop".into()],
            from: PathBuf::new(),
        });
        other.save().unwrap();
        let mut groups = crate::model::groups::Groups::load(&paths.config.join("app-groups.tsv"));
        groups.add("Theirs").unwrap();
        groups.save().unwrap();
        // This window installs, and makes a drop.
        let (p, now) = installer_in_downloads(&mut f, "k.AppImage", SystemTime::now());
        let Effect::App(job) = f.state.on_action(Action::Install, now) else {
            panic!("an install job");
        };
        f.state
            .on_report(done(job, Ok(Some(installed("k.desktop", &p)))), now);
        f.state.on_action(Action::Reply(Reply::No), now);
        let saved = crate::model::install::Ledger::load(&paths.ledger());
        assert!(
            saved.by_desktop("tree.desktop").is_some(),
            "the other's record kept"
        );
        assert!(saved.by_desktop("k.desktop").is_some());
        f.state.on_action(Action::Ring(0), now);
        let now = in_apps(&mut f, now + ZOOM_TIME);
        f.state.on_action(Action::EmptySpot(1.0, 1.0), now);
        f.state.on_action(Action::Choose(Choice::NewDrop), now);
        f.state.on_action(Action::Type("Mine".into()), now);
        f.state.on_action(Action::Confirm, now);
        let g = crate::model::groups::Groups::load(&paths.config.join("app-groups.tsv"));
        assert!(g.get("Theirs").is_some() && g.get("Mine").is_some());
    }
}
