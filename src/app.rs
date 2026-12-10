//! The window's event loop: input → state, state → scene → screen.

use std::{
    path::PathBuf,
    process::{Command, Stdio},
    time::{Duration, Instant, SystemTime},
};

use winit::{
    application::ApplicationHandler,
    dpi::LogicalSize,
    event::{ElementState, MouseButton, MouseScrollDelta, StartCause, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    keyboard::{Key, ModifiersState, NamedKey},
    platform::wayland::WindowAttributesExtWayland,
    window::{Window, WindowId},
};

use crate::{
    model::{
        apps,
        mime::{MimeDb, mime_dirs},
        seen::Seen,
        trash::Trash,
    },
    portal::pick::{Answer, Kind, Pick},
    render::{Renderer, gpu::Gpu},
    scene::{self, Menu, Scene, Target},
    state::{Action, Effect, State},
    worker::Worker,
};

/// The worker has something to report.
#[derive(Debug, Clone, Copy)]
struct Wake;

/// Two clicks on the same bead within this time open it.
const DOUBLE_CLICK: Duration = Duration::from_millis(400);
/// Read the folder again this often, to see new files arrive.
const REFRESH: Duration = Duration::from_secs(2);
/// Frame interval while a strong glow breathes (no need for 60 fps).
const PULSE_FRAME: Duration = Duration::from_millis(50);
/// One wheel notch scrolls this far.
const LINE: f32 = 40.0;

pub fn run(start: Option<PathBuf>) -> anyhow::Result<()> {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    // Apps glow when new to this computer, not after every update.
    let mut app_list = apps::load_apps(&apps::app_dirs());
    let mut known = apps::Known::load(&apps::Known::default_path());
    known.stamp(&mut app_list, SystemTime::now());
    if let Err(e) = known.save() {
        eprintln!("safyre-files: can't save the app list: {e}");
    }
    let trash = Trash::new(Trash::default_root());
    let mut state = State::new(
        start,
        home.clone(),
        Seen::load(&Seen::default_path()),
        app_list,
        trash.clone(),
    );
    state.set_install_paths(crate::model::install::Paths::from_env(&home));
    state.apps_source = Some((apps::app_dirs(), apps::Known::default_path()));
    state.mime = MimeDb::load(&mime_dirs());
    state.mime_lists = crate::model::openwith::lists(&home);
    state.user_mimeapps = crate::model::openwith::user_list(&home);
    run_window(state, "Files", Some(trash), None).map(|_| ())
}

/// `safyre-files --pick`: one picker window. The request comes on stdin;
/// the answer goes to stdout (closing the window cancels).
pub fn run_picker() -> anyhow::Result<()> {
    // The answer gets its own copy of stdout; anything else written there
    // (a graphics driver's chatter) goes to stderr instead.
    let answer_fd = rustix::io::fcntl_dupfd_cloexec(std::io::stdout(), 3)?;
    rustix::stdio::dup2_stdout(std::io::stderr())?;
    let out = std::fs::File::from(answer_fd);
    let mut text = String::new();
    std::io::Read::read_to_string(&mut std::io::stdin(), &mut text)?;
    let pick = Pick::decode(&text).map_err(|e| anyhow::anyhow!("bad request: {e}"))?;
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let title = if pick.title.is_empty() {
        match pick.kind {
            Kind::Open => "Open",
            Kind::Folder => "Choose a folder",
            Kind::Save | Kind::SaveFiles => "Save",
        }
        .to_string()
    } else {
        pick.title.clone()
    };
    let state = State::picker(
        pick,
        home,
        Seen::load(&Seen::default_path()),
        Trash::new(Trash::default_root()),
        MimeDb::load(&mime_dirs()),
    );
    run_window(state, &title, None, Some(out))?;
    Ok(())
}

/// Write `answer` to `out` (once) and close it, so the app gets it at once.
fn send_answer(out: &mut Option<std::fs::File>, answer: &Answer) {
    use std::io::Write;
    if let Some(mut f) = out.take()
        && let Err(e) = f
            .write_all(answer.encode().as_bytes())
            .and_then(|()| f.flush())
    {
        eprintln!("safyre-files: can't send the answer: {e}");
    }
}

/// Run a window on `state` until it closes; the picker's answer, if any.
/// `purge`: empty this Trash of old things meanwhile.
/// `out`: where the picker's answer goes, as soon as there is one (a
/// window closed without one: Cancelled).
fn run_window(
    state: State,
    title: &str,
    purge: Option<Trash>,
    out: Option<std::fs::File>,
) -> anyhow::Result<Option<Answer>> {
    let el = EventLoop::<Wake>::with_user_event().build()?;
    let proxy = el.create_proxy();
    let worker = Worker::start(move || {
        let _ = proxy.send_event(Wake);
    });
    if let Some(trash) = purge {
        worker.purge(trash);
    }
    let mut app = App {
        title: title.to_string(),
        answer: None,
        out,
        state,
        gpu: None,
        renderer: None,
        scene: Scene::default(),
        pointer: (0.0, 0.0),
        mods: ModifiersState::empty(),
        last_click: None,
        started: Instant::now(),
        last_refresh: Instant::now(),
        error: None,
        worker,
    };
    el.run_app(&mut app)?;
    // Closing mid-copy: stop it cleanly rather than leave a partial copy.
    app.worker.finish();
    // Closing mid-install: the install goes on (dnf is never stopped
    // half way), so wait for it and write down what it installed.
    if app.state.app_busy.is_some() {
        eprintln!("safyre-files: finishing the install before leaving");
    }
    while app.state.app_busy.is_some() {
        if let Some(r) = app.worker.recv_timeout(Duration::from_secs(1)) {
            // Its follow-ups (throwing the installer away, the question)
            // wait for next time.
            let _ = app.state.on_report(r, SystemTime::now());
            app.state.question = None;
        }
    }
    if app.state.picker.is_some() && app.error.is_none() {
        // Closed without an answer: cancelled.
        app.finish(Answer::Cancelled);
    }
    match app.error {
        Some(e) => Err(e),
        None => Ok(app.answer),
    }
}

struct App {
    title: String,
    /// The picker is done.
    answer: Option<Answer>,
    /// Where the answer goes (picker).
    out: Option<std::fs::File>,
    state: State,
    gpu: Option<Gpu>,
    renderer: Option<Renderer>,
    scene: Scene,
    pointer: (f32, f32),
    mods: ModifiersState,
    last_click: Option<(Instant, Target)>,
    started: Instant,
    last_refresh: Instant,
    error: Option<anyhow::Error>,
    worker: Worker,
}

impl App {
    fn window(&self) -> Option<&Window> {
        self.gpu.as_ref().map(|g| &g.window)
    }

    fn redraw(&self) {
        if let Some(w) = self.window() {
            w.request_redraw();
        }
    }

    fn act(&mut self, a: Action) {
        let save = matches!(a, Action::Enter(_) | Action::Open(_));
        let effect = self.state.on_action(a, SystemTime::now());
        self.apply(effect);
        if save {
            self.save_seen();
        }
    }

    /// The picker is done: remember what was chosen, answer right away
    /// (closing the window can be slow), then close.
    fn finish(&mut self, answer: Answer) {
        if self.answer.is_some() {
            return;
        }
        self.save_seen();
        send_answer(&mut self.out, &answer);
        self.answer = Some(answer);
    }

    fn save_seen(&self) {
        if let Err(e) = self.state.seen.save() {
            eprintln!("safyre-files: can't save what was opened: {e}");
        }
    }

    fn apply(&mut self, effect: Effect) {
        match effect {
            Effect::None => {}
            Effect::Redraw => self.redraw(),
            Effect::Spawn(program, args) => {
                let ok = spawn(&program, &args);
                let effect = self.state.launched(&program, ok);
                self.apply(effect);
                self.redraw();
            }
            Effect::Run(job) => {
                if let Err(job) = self.worker.send(job) {
                    let out = crate::worker::not_done(&job, "Couldn't start: nothing was moved");
                    let effect = self
                        .state
                        .on_report(crate::worker::Report::Done(out), SystemTime::now());
                    self.apply(effect);
                }
                self.redraw();
            }
            Effect::Finish(answer) => self.finish(answer),
            Effect::App(job) => {
                if let Err(job) = self.worker.app(job) {
                    let done = crate::worker::AppDone {
                        job: *job,
                        result: Err("Couldn't start: nothing was installed".into()),
                    };
                    let effect = self.state.on_report(
                        crate::worker::Report::AppDone(Box::new(done)),
                        SystemTime::now(),
                    );
                    self.apply(effect);
                }
                self.redraw();
            }
            Effect::Index { roots, hidden } => {
                self.worker.index(roots, hidden);
                // The first letter shows at once, before the names arrive.
                self.redraw();
            }
            Effect::Peek(path) => {
                // A private folder of this user's for a PDF's page.
                let scratch = std::env::var_os("XDG_RUNTIME_DIR")
                    .map(PathBuf::from)
                    .filter(|d| d.is_absolute() && d.is_dir())
                    .unwrap_or_else(std::env::temp_dir);
                self.worker.peek(path, scratch);
                self.redraw();
            }
            Effect::Copy(text) => {
                spawn("wl-copy", &["--".into(), text.into()]);
                self.redraw();
            }
        }
    }

    fn click(&mut self) {
        let target = self.target();
        let now = Instant::now();
        let double = self
            .last_click
            .is_some_and(|(t, last)| last == target && now - t < DOUBLE_CLICK);
        self.last_click = Some((now, target));
        match target {
            Target::Folder(i) => self.act(Action::Enter(i)),
            Target::Ring(d) => self.act(Action::Ring(d)),
            Target::File(i) if double => {
                // The first click picked it up: put it back down, then open.
                self.last_click = None;
                self.act(Action::PickFile(i));
                self.act(Action::Open(i));
            }
            Target::File(i) => self.act(Action::PickFile(i)),
            Target::Name(i) => self.act(Action::PickFolder(i)),
            Target::PutIn(i) => self.act(Action::PutIn(i)),
            Target::Carried(i) => self.act(Action::Unpick(i)),
            Target::Menu(m) => self.act(match m {
                Menu::Peek => Action::Peek(None),
                Menu::OpenWith => Action::With(crate::state::With::Start),
                Menu::Install => Action::Install,
                Menu::Uninstall | Menu::System => Action::Uninstall,
                Menu::RemoveDrop => Action::RemoveDrop,
                Menu::Rename => Action::Rename,
                Menu::PutBack => Action::PutBack,
                Menu::Trash => Action::TrashIt,
                Menu::CopyPath => Action::CopyPath,
                Menu::LetGo => Action::LetGo,
            }),
            Target::Choice(c) => self.act(Action::Choose(c)),
            Target::Answer(c) => self.act(Action::Answer(c)),
            Target::ForAll => self.act(Action::ForAll),
            Target::Dismiss => self.act(Action::Dismiss),
            Target::Control(c) => self.act(Action::Control(c)),
            Target::Reply(r) => self.act(Action::Reply(r)),
            Target::With(w) => self.act(Action::With(w)),
            Target::Hit(k) => self.act(Action::Fly(k)),
            Target::Hidden => self.act(Action::ToggleHidden),
            Target::Field | Target::Block | Target::Outside => {}
            Target::Empty => self.act(Action::EmptySpot(self.pointer.0, self.pointer.1)),
        }
    }

    fn key(&mut self, event: &winit::event::KeyEvent) {
        let ctrl = self.mods.control_key();
        if ctrl
            && let Key::Character(c) = &event.logical_key
            && c.eq_ignore_ascii_case("l")
        {
            self.act(Action::GoTo);
            return;
        }
        if let Some(p) = self
            .state
            .picker
            .as_ref()
            .filter(|_| self.state.typing.is_none())
        {
            // Save: the keyboard is in the name field. Elsewhere typing
            // searches and Space peeks.
            let save = p.kind() == Kind::Save;
            let asking = p.overwrite.is_some();
            let searching = self.state.search.is_some();
            if self.state.peek.is_some() {
                if let Key::Named(NamedKey::Escape | NamedKey::Space | NamedKey::Enter) =
                    &event.logical_key
                {
                    self.act(Action::Peek(None));
                }
                return;
            }
            match &event.logical_key {
                Key::Named(NamedKey::Escape) => self.act(Action::Escape),
                Key::Named(NamedKey::Enter) => self.act(Action::Confirm),
                Key::Named(NamedKey::Backspace) if save && !asking => self.act(Action::Erase),
                Key::Named(NamedKey::Backspace) if searching => self.act(Action::Erase),
                Key::Named(NamedKey::Backspace) if !save => self.act(Action::Up),
                Key::Named(NamedKey::ArrowDown | NamedKey::Tab) if searching => {
                    self.act(Action::Next(1))
                }
                Key::Named(NamedKey::ArrowUp) if searching => self.act(Action::Next(-1)),
                Key::Named(NamedKey::Space) if !save && !searching => {
                    if let Target::File(i) = self.target() {
                        self.act(Action::Peek(Some(i)));
                    }
                }
                Key::Character(c) if ctrl && c.eq_ignore_ascii_case("h") => {
                    self.act(Action::ToggleHidden)
                }
                _ if !ctrl && !asking => {
                    if let Some(text) = &event.text
                        && !text.chars().any(char::is_control)
                    {
                        self.act(Action::Type(text.to_string()));
                    }
                }
                _ => {}
            }
            return;
        }
        // Peek: Space or Esc closes it, arrows scroll its text.
        if self.state.peek.is_some() {
            match &event.logical_key {
                Key::Named(NamedKey::Escape | NamedKey::Space | NamedKey::Enter) => {
                    self.act(Action::Peek(None))
                }
                Key::Named(NamedKey::ArrowDown) => {
                    self.act(Action::Scroll(crate::state::PEEK_LINE))
                }
                Key::Named(NamedKey::ArrowUp) => self.act(Action::Scroll(-crate::state::PEEK_LINE)),
                Key::Named(NamedKey::PageDown) => {
                    self.act(Action::Scroll(crate::state::PEEK_LINE * 20.0))
                }
                Key::Named(NamedKey::PageUp) => {
                    self.act(Action::Scroll(-crate::state::PEEK_LINE * 20.0))
                }
                _ => {}
            }
            return;
        }
        // A name being typed takes the keyboard.
        if self.state.typing.is_some() {
            match &event.logical_key {
                Key::Named(NamedKey::Escape) => self.act(Action::Escape),
                Key::Named(NamedKey::Enter) => self.act(Action::Confirm),
                Key::Named(NamedKey::Backspace) => self.act(Action::Erase),
                _ if !ctrl => {
                    if let Some(text) = &event.text
                        && !text.chars().any(char::is_control)
                    {
                        self.act(Action::Type(text.to_string()));
                    }
                }
                _ => {}
            }
            return;
        }
        let asking = self.state.ask.is_some() || self.state.bubble.is_some();
        let searching = self.state.search.is_some();
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => self.act(Action::Escape),
            Key::Named(NamedKey::Backspace) if searching => self.act(Action::Erase),
            Key::Named(NamedKey::Backspace) if !asking => self.act(Action::Up),
            Key::Named(NamedKey::F2) if !asking => self.act(Action::Rename),
            Key::Named(NamedKey::Enter) if searching => self.act(Action::Confirm),
            Key::Named(NamedKey::Enter) if !asking => {
                if let Target::File(i) = self.target() {
                    self.act(Action::Open(i));
                }
            }
            Key::Named(NamedKey::ArrowDown | NamedKey::Tab) if searching => {
                self.act(Action::Next(1))
            }
            Key::Named(NamedKey::ArrowUp) if searching => self.act(Action::Next(-1)),
            // Space peeks at the file under the pointer, else the one carried.
            Key::Named(NamedKey::Space) if !searching && !asking => match self.target() {
                Target::File(i) => self.act(Action::Peek(Some(i))),
                _ => self.act(Action::Peek(None)),
            },
            Key::Character(c) if ctrl && c.eq_ignore_ascii_case("h") => {
                self.act(Action::ToggleHidden)
            }
            // Plain typing is search (never renaming: spec §9).
            _ if !ctrl && !self.mods.alt_key() && !self.mods.super_key() && !asking => {
                if let Some(text) = &event.text
                    && !text.is_empty()
                    && !text.chars().any(char::is_control)
                {
                    self.act(Action::Type(text.to_string()));
                }
            }
            _ => {}
        }
    }

    /// Whether anything shown glows strongly enough to breathe.
    fn breathing(&self) -> bool {
        self.scene.items.iter().any(|i| match i {
            scene::Item::Drop { glow, .. } | scene::Item::Bead { glow, .. } => *glow >= 0.67,
            _ => false,
        })
    }

    /// What is under the pointer now. The scene is laid out afresh first:
    /// a refresh since the last frame may have changed the list, and an
    /// index from the old one would open the wrong thing.
    fn target(&mut self) -> Target {
        if let Some(gpu) = &self.gpu {
            let scale = gpu.window.scale_factor() as f32;
            let size = gpu.window.inner_size();
            let (w, h) = (size.width as f32 / scale, size.height as f32 / scale);
            self.scene = scene::build(&mut self.state, w, h, SystemTime::now());
        }
        scene::hit(&self.scene, self.pointer.0, self.pointer.1)
    }

    fn draw(&mut self) {
        let (Some(gpu), Some(renderer)) = (&self.gpu, &mut self.renderer) else {
            return;
        };
        let scale = gpu.window.scale_factor() as f32;
        let size = gpu.window.inner_size();
        let (w, h) = (size.width as f32 / scale, size.height as f32 / scale);
        renderer.set_scale(scale);
        self.scene = scene::build(&mut self.state, w, h, SystemTime::now());
        let t = self.started.elapsed().as_secs_f32();
        let pulse = 1.0 + 0.2 * (t * std::f32::consts::TAU / 2.2).sin();
        renderer.draw(&self.scene, w, h, (size.width, size.height), pulse);
        gpu.present();
    }
}

impl ApplicationHandler<Wake> for App {
    fn user_event(&mut self, _el: &ActiveEventLoop, _: Wake) {
        let mut finished = false;
        while let Some(report) = self.worker.try_recv() {
            finished |= matches!(report, crate::worker::Report::Done(_));
            let effect = self.state.on_report(report, SystemTime::now());
            self.apply(effect);
        }
        if finished {
            self.save_seen();
        }
    }

    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.gpu.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title(self.title.clone())
            .with_name("safyre-files", "safyre-files")
            .with_inner_size(LogicalSize::new(960.0, 640.0));
        let made = Gpu::create(el, attrs).and_then(|(gpu, gl)| Ok((gpu, Renderer::new(gl)?)));
        match made {
            Ok((gpu, renderer)) => {
                self.gpu = Some(gpu);
                self.renderer = Some(renderer);
                self.redraw();
            }
            Err(e) => {
                self.error = Some(e);
                el.exit();
            }
        }
    }

    fn new_events(&mut self, _el: &ActiveEventLoop, cause: StartCause) {
        if let StartCause::ResumeTimeReached { .. } = cause {
            if self.last_refresh.elapsed() >= REFRESH {
                // Re-read the folder, to see new files arrive.
                self.state.refresh();
                self.last_refresh = Instant::now();
            }
            self.redraw();
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            // Closing a picker cancels it.
            WindowEvent::CloseRequested => {
                if self.state.picker.is_some() {
                    self.finish(Answer::Cancelled);
                }
                el.exit();
            }
            WindowEvent::Resized(size) => {
                if let Some(g) = &self.gpu {
                    g.resize(size.width, size.height);
                }
                self.redraw();
            }
            WindowEvent::ScaleFactorChanged { .. } => self.redraw(),
            WindowEvent::RedrawRequested => self.draw(),
            WindowEvent::CursorMoved { position, .. } => {
                let s = self.window().map_or(1.0, |w| w.scale_factor()) as f32;
                self.pointer = (position.x as f32 / s, position.y as f32 / s);
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => self.click(),
            WindowEvent::MouseWheel { delta, .. } => {
                let dy = match delta {
                    MouseScrollDelta::LineDelta(_, y) => -y * LINE,
                    MouseScrollDelta::PixelDelta(p) => {
                        -(p.y as f32) / self.window().map_or(1.0, |w| w.scale_factor()) as f32
                    }
                };
                self.act(Action::Scroll(dy));
            }
            WindowEvent::ModifiersChanged(m) => self.mods = m.state(),
            // Holding Space would open and close Peek over and over.
            WindowEvent::KeyboardInput { event, .. }
                if event.repeat && event.logical_key == Key::Named(NamedKey::Space) => {}
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                self.key(&event);
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        if self.answer.is_some() {
            el.exit();
            return;
        }
        if self.scene.animating {
            self.redraw();
            el.set_control_flow(ControlFlow::Poll);
            return;
        }
        let refresh = self.last_refresh + REFRESH;
        let next = if self.breathing() {
            refresh.min(Instant::now() + PULSE_FRAME)
        } else {
            refresh
        };
        el.set_control_flow(ControlFlow::WaitUntil(next));
    }
}

/// Start a program, detached; reap it when it exits. False if it couldn't
/// start.
fn spawn(program: &str, args: &[std::ffi::OsString]) -> bool {
    match launcher(program, args).spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
            true
        }
        Err(e) => {
            eprintln!("safyre-files: can't start {program}: {e}");
            false
        }
    }
}

/// The command for a launch: in a process group of its own, so it lives on
/// when the terminal Files was started from closes or gets Ctrl+C.
fn launcher(program: &str, args: &[std::ffi::OsString]) -> Command {
    use std::os::unix::process::CommandExt;
    let mut c = Command::new(program);
    c.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .process_group(0);
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launched_apps_get_a_process_group_of_their_own() {
        let mut child = launcher("sleep", &["5".into()]).spawn().unwrap();
        let pid = rustix::process::Pid::from_child(&child);
        let group = rustix::process::getpgid(Some(pid)).unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(group, pid);
    }

    #[test]
    fn the_answer_is_sent_once_and_closed() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("answer");
        let mut out = Some(std::fs::File::create(&f).unwrap());
        let a = Answer::Chosen {
            paths: vec!["/h/a".into()],
            filter: None,
        };
        send_answer(&mut out, &a);
        assert!(out.is_none(), "closed: the reader sees the end");
        send_answer(&mut out, &Answer::Cancelled);
        assert_eq!(
            Answer::decode(&std::fs::read_to_string(&f).unwrap()).unwrap(),
            a
        );
        assert_eq!(std::fs::read_to_string(&f).unwrap(), a.encode());
    }
}
