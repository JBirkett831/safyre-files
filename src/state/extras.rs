//! The extras: Open with…, type-anywhere search and Peek.

use std::{path::PathBuf, time::SystemTime};

use super::{Effect, State};
use crate::model::{
    apps::{TERMINAL, exec_with},
    openwith,
};

/// "Open with…": the apps offered for one file.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenWith {
    pub path: PathBuf,
    pub name: String,
    /// The file's type (None: not known, so it can't get a default).
    pub mime: Option<String>,
    /// The apps that say they open it (indices into the app list).
    pub suited: Vec<usize>,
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
    /// The apps offered, in order.
    pub fn offered(&self, apps: usize) -> Vec<usize> {
        if self.all {
            (0..apps).collect()
        } else {
            self.suited.clone()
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

impl State {
    /// Whether Open with… is offered: one file carried.
    pub fn can_open_with(&self) -> bool {
        matches!(&self.selection[..], [p] if !p.folder && !p.app && !p.group)
    }

    pub(super) fn open_with(&mut self, w: With, now: SystemTime) -> Effect {
        let n = self.apps.len();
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
                let suited = mime.as_deref().map_or_else(Vec::new, |m| {
                    openwith::apps_for(&self.apps, &self.mime, m, default.as_deref())
                });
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
                    let len = o.offered(n).len();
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
                if !o.offered(n).contains(&i) {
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
    use crate::model::mime::MimeDb;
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
            .offered(f.state.apps.len())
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
        assert_eq!(w.offered(4)[0], eog);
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
}
