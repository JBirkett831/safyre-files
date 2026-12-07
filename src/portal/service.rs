//! `org.freedesktop.impl.portal.FileChooser` on the session bus.
//!
//! Each request exports an `org.freedesktop.impl.portal.Request` at its
//! handle while the picker is up, and asks a `Picker` for the answer. The
//! real picker is a window: `safyre-files --pick` in its own process, so
//! requests never wait on each other and `Close` can end one by killing it.

use std::{
    collections::HashMap,
    ffi::OsString,
    future::Future,
    path::PathBuf,
    pin::Pin,
    process::Stdio,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use futures_lite::{AsyncBufReadExt, AsyncWriteExt, StreamExt};
use zbus::{
    ObjectServer, interface,
    zvariant::{OwnedObjectPath, OwnedValue},
};

use super::{
    options::{Method, Options, parse, results},
    pick::{Answer, Kind, Pick, file_uri, save_files_targets},
};

pub const BUS_NAME: &str = "org.freedesktop.impl.portal.desktop.safyre";
pub const PATH: &str = "/org/freedesktop/portal/desktop";

/// Response codes (portal spec).
pub const CHOSEN: u32 = 0;
pub const CANCELLED: u32 = 1;
pub const ENDED: u32 = 2;

/// How a picker ended: an answer, or why there is none.
pub type Ending = Result<Answer, String>;

/// Something that answers a request. Dropping the future must end it.
pub trait Picker: Send + Sync + 'static {
    fn pick(&self, pick: Pick) -> Pin<Box<dyn Future<Output = Ending> + Send + 'static>>;
}

/// The picker window: a program that reads the request on stdin and prints
/// the answer on stdout. Killed if the request is closed.
#[derive(Debug, Clone)]
pub struct ProcessPicker {
    pub program: PathBuf,
    pub args: Vec<OsString>,
}

impl ProcessPicker {
    /// This program, as `safyre-files --pick`.
    pub fn this_program() -> std::io::Result<ProcessPicker> {
        Ok(ProcessPicker {
            program: std::env::current_exe()?,
            args: vec!["--pick".into()],
        })
    }
}

impl Picker for ProcessPicker {
    fn pick(&self, pick: Pick) -> Pin<Box<dyn Future<Output = Ending> + Send + 'static>> {
        let (program, args) = (self.program.clone(), self.args.clone());
        Box::pin(async move {
            let mut child = async_process::Command::new(&program)
                .args(&args)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .map_err(|e| format!("can't start {}: {e}", program.display()))?;
            let mut stdin = child.stdin.take().ok_or("no stdin")?;
            let stdout = child.stdout.take().ok_or("no stdout")?;
            // A picker that dies before reading is caught by its answer.
            let _ = stdin.write_all(pick.encode().as_bytes()).await;
            drop(stdin);
            // Read until a complete answer: the window may still be closing.
            let mut lines = futures_lite::io::BufReader::new(stdout).lines();
            let mut out = String::new();
            while let Some(line) = lines.next().await {
                let line = line.map_err(|e| format!("reading the picker's answer: {e}"))?;
                out.push_str(&line);
                out.push('\n');
                if line == "end" && Answer::complete(&out) {
                    let answer = Answer::decode(&out);
                    linger(child);
                    return answer;
                }
            }
            let status = child.status().await.map_err(|e| e.to_string())?;
            Answer::decode(&out).map_err(|e| format!("picker ({status}): {e}"))
        })
    }
}

/// How long a picker that has answered may take to close its window.
const LINGER: Duration = Duration::from_secs(3);

/// Let a picker that has answered finish closing; end it if it hangs.
fn linger(mut child: async_process::Child) {
    std::thread::spawn(move || {
        futures_lite::future::block_on(futures_lite::future::or(
            async {
                let _ = child.status().await;
            },
            async {
                async_io::Timer::after(LINGER).await;
            },
        ));
        // Dropping it kills it if it is still there.
        drop(child);
    });
}

/// The request object at a request's handle: `Close` ends the picker.
struct Request {
    close: async_channel::Sender<()>,
}

#[interface(name = "org.freedesktop.impl.portal.Request")]
impl Request {
    async fn close(&self) {
        let _ = self.close.try_send(());
    }
}

/// A Close seen before its request was up is honoured this long.
const EARLY_CLOSE: Duration = Duration::from_secs(2);

/// An open request.
#[derive(Debug)]
struct Opened {
    /// The frontend's bus name.
    sender: String,
    close: async_channel::Sender<()>,
    /// Its Request object is up (then it takes Close itself).
    exported: bool,
}

/// The service's bookkeeping, shared with the bus watcher.
#[derive(Debug)]
struct Activity {
    /// Requests open.
    open: usize,
    /// When a request last started or ended, or a call last came in.
    last: Instant,
    /// Open requests by handle.
    pending: HashMap<String, Opened>,
    /// Close calls for handles not (yet) open.
    early: Vec<(String, Instant)>,
    /// Requests that just ended (a late Close for one is not early).
    ended: Vec<(String, Instant)>,
}

impl Activity {
    /// A Close for `handle`: end its request, or remember it.
    fn close(&mut self, handle: &str) {
        self.early.retain(|(_, t)| t.elapsed() < EARLY_CLOSE);
        self.ended.retain(|(_, t)| t.elapsed() < EARLY_CLOSE);
        match self.pending.get(handle) {
            Some(o) if o.exported => {}
            Some(o) => {
                let _ = o.close.try_send(());
            }
            None if self.ended.iter().any(|(h, _)| h == handle) => {}
            None => self.early.push((handle.to_string(), Instant::now())),
        }
    }

    /// The frontend `name` left the bus: end its requests.
    fn gone(&mut self, name: &str) {
        for o in self.pending.values() {
            if o.sender == name {
                let _ = o.close.try_send(());
            }
        }
    }

    /// Start a request at `handle` for `sender`; false if it was already
    /// closed.
    fn start(&mut self, handle: &str, sender: &str, tx: async_channel::Sender<()>) -> bool {
        self.early.retain(|(_, t)| t.elapsed() < EARLY_CLOSE);
        if let Some(i) = self.early.iter().position(|(h, _)| h == handle) {
            self.early.remove(i);
            return false;
        }
        self.pending.insert(
            handle.to_string(),
            Opened {
                sender: sender.to_string(),
                close: tx,
                exported: false,
            },
        );
        true
    }
}

/// Watch the bus for what the object server can't see: Close calls for
/// requests not up yet, and frontends that left. Ends with the connection.
fn watch(conn: &zbus::blocking::Connection, activity: Arc<Mutex<Activity>>) -> zbus::Result<()> {
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender("org.freedesktop.DBus")?
        .interface("org.freedesktop.DBus")?
        .member("NameOwnerChanged")?
        .build();
    zbus::blocking::fdo::DBusProxy::new(conn)?.add_match_rule(rule)?;
    let messages = zbus::blocking::MessageIterator::from(conn);
    std::thread::spawn(move || {
        for msg in messages {
            let Ok(msg) = msg else { break };
            let h = msg.header();
            let iface = h.interface().map(|i| i.as_str().to_string());
            let member = h.member().map(|m| m.as_str().to_string());
            match (msg.message_type(), iface.as_deref(), member.as_deref()) {
                (zbus::message::Type::MethodCall, Some(REQUEST), Some("Close")) => {
                    if let Some(path) = h.path() {
                        activity.lock().expect("not poisoned").close(path.as_str());
                    }
                }
                (zbus::message::Type::MethodCall, Some(FILE_CHOOSER), _) => {
                    activity.lock().expect("not poisoned").last = Instant::now();
                }
                (
                    zbus::message::Type::Signal,
                    Some("org.freedesktop.DBus"),
                    Some("NameOwnerChanged"),
                ) => {
                    if let Ok((name, _old, new)) =
                        msg.body().deserialize::<(String, String, String)>()
                        && new.is_empty()
                    {
                        activity.lock().expect("not poisoned").gone(&name);
                    }
                }
                _ => {}
            }
        }
    });
    Ok(())
}

const REQUEST: &str = "org.freedesktop.impl.portal.Request";
const FILE_CHOOSER: &str = "org.freedesktop.impl.portal.FileChooser";

/// Counts a request as open while it lives (also if its call is dropped).
struct Open(Arc<Mutex<Activity>>);

impl Open {
    fn new(a: &Arc<Mutex<Activity>>) -> Open {
        let mut g = a.lock().expect("not poisoned");
        g.open += 1;
        g.last = Instant::now();
        drop(g);
        Open(a.clone())
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        let mut a = self.0.lock().expect("not poisoned");
        a.open -= 1;
        a.last = Instant::now();
    }
}

/// Takes a request off the open list when it ends.
struct Pending(Arc<Mutex<Activity>>, String);

impl Drop for Pending {
    fn drop(&mut self) {
        let mut a = self.0.lock().expect("not poisoned");
        a.pending.remove(&self.1);
        a.ended.push((self.1.clone(), Instant::now()));
    }
}

pub struct FileChooser {
    picker: Arc<dyn Picker>,
    activity: Arc<Mutex<Activity>>,
}

impl FileChooser {
    pub fn new(picker: impl Picker) -> FileChooser {
        FileChooser {
            picker: Arc::new(picker),
            activity: Arc::new(Mutex::new(Activity {
                open: 0,
                last: Instant::now(),
                pending: HashMap::new(),
                early: Vec::new(),
                ended: Vec::new(),
            })),
        }
    }

    async fn request(
        &self,
        server: &ObjectServer,
        sender: &str,
        handle: OwnedObjectPath,
        method: Method,
        title: &str,
        options: &Options,
    ) -> (u32, HashMap<String, OwnedValue>) {
        let _open = Open::new(&self.activity);
        let (pick, questions) = parse(method, title, options);
        let (tx, rx) = async_channel::bounded::<()>(1);
        let started =
            self.activity
                .lock()
                .expect("not poisoned")
                .start(handle.as_str(), sender, tx.clone());
        if !started {
            // Closed before it was up.
            return (ENDED, HashMap::new());
        }
        let _pending = Pending(self.activity.clone(), handle.to_string());
        match server.at(&handle, Request { close: tx }).await {
            Ok(true) => {
                let mut a = self.activity.lock().expect("not poisoned");
                if let Some(o) = a.pending.get_mut(handle.as_str()) {
                    o.exported = true;
                }
            }
            Ok(false) => {
                eprintln!("safyre-files: request {handle} is already open");
                return (ENDED, HashMap::new());
            }
            Err(e) => {
                eprintln!("safyre-files: can't export {handle}: {e}");
                return (ENDED, HashMap::new());
            }
        }
        let picking = self.picker.pick(pick.clone());
        let closed = async {
            let _ = rx.recv().await;
            None
        };
        // Close drops the picker's future, which ends the picker.
        let ending = futures_lite::future::or(async { Some(picking.await) }, closed).await;
        let _ = server.remove::<Request, _>(&handle).await;
        match ending {
            None => (ENDED, HashMap::new()),
            Some(Err(e)) => {
                eprintln!("safyre-files: {e}");
                (ENDED, HashMap::new())
            }
            Some(Ok(Answer::Cancelled)) => (CANCELLED, HashMap::new()),
            Some(Ok(Answer::Chosen { paths, .. })) if paths.is_empty() => (ENDED, HashMap::new()),
            Some(Ok(Answer::Chosen { mut paths, filter })) => {
                match pick.kind {
                    Kind::SaveFiles => paths = save_files_targets(&paths[0], &pick.files),
                    Kind::Save => paths.truncate(1),
                    Kind::Open | Kind::Folder if !pick.multiple => paths.truncate(1),
                    Kind::Open | Kind::Folder => {}
                }
                let uris = paths.iter().map(|p| file_uri(p)).collect();
                (CHOSEN, results(&pick, &questions, uris, filter))
            }
        }
    }
}

fn sender_of(h: &zbus::message::Header<'_>) -> String {
    h.sender().map(|s| s.to_string()).unwrap_or_default()
}

#[interface(name = "org.freedesktop.impl.portal.FileChooser")]
impl FileChooser {
    #[allow(clippy::too_many_arguments)]
    #[zbus(out_args("response", "results"))]
    async fn open_file(
        &self,
        #[zbus(object_server)] server: &ObjectServer,
        #[zbus(header)] header: zbus::message::Header<'_>,
        handle: OwnedObjectPath,
        _app_id: String,
        _parent_window: String,
        title: String,
        options: Options,
    ) -> (u32, HashMap<String, OwnedValue>) {
        self.request(
            server,
            &sender_of(&header),
            handle,
            Method::OpenFile,
            &title,
            &options,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    #[zbus(out_args("response", "results"))]
    async fn save_file(
        &self,
        #[zbus(object_server)] server: &ObjectServer,
        #[zbus(header)] header: zbus::message::Header<'_>,
        handle: OwnedObjectPath,
        _app_id: String,
        _parent_window: String,
        title: String,
        options: Options,
    ) -> (u32, HashMap<String, OwnedValue>) {
        self.request(
            server,
            &sender_of(&header),
            handle,
            Method::SaveFile,
            &title,
            &options,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    #[zbus(out_args("response", "results"))]
    async fn save_files(
        &self,
        #[zbus(object_server)] server: &ObjectServer,
        #[zbus(header)] header: zbus::message::Header<'_>,
        handle: OwnedObjectPath,
        _app_id: String,
        _parent_window: String,
        title: String,
        options: Options,
    ) -> (u32, HashMap<String, OwnedValue>) {
        self.request(
            server,
            &sender_of(&header),
            handle,
            Method::SaveFiles,
            &title,
            &options,
        )
        .await
    }
}

/// Serve the file chooser on `conn` (at `PATH`) with `picker`.
pub fn serve_on(conn: &zbus::blocking::Connection, picker: impl Picker) -> zbus::Result<()> {
    let chooser = FileChooser::new(picker);
    watch(conn, chooser.activity.clone())?;
    conn.object_server().at(PATH, chooser)?;
    Ok(())
}

/// Serve the file chooser on `conn` under `BUS_NAME` until no request has
/// been open for `idle`; then give the name back and return. (D-Bus starts
/// a fresh one, with the session's current environment and binary, for
/// the next request.) Never leaves while a request is open.
pub fn serve_until_idle(
    conn: &zbus::blocking::Connection,
    picker: impl Picker,
    idle: Duration,
) -> zbus::Result<()> {
    let chooser = FileChooser::new(picker);
    let activity = chooser.activity.clone();
    watch(conn, activity.clone())?;
    // The object first: a call queued for the name finds it there.
    conn.object_server().at(PATH, chooser)?;
    conn.request_name(BUS_NAME)?;
    let quiet = |a: &Activity| a.open == 0 && a.last.elapsed() >= idle;
    let tick = (idle / 4).clamp(Duration::from_millis(20), Duration::from_secs(5));
    loop {
        std::thread::sleep(tick);
        if !quiet(&activity.lock().expect("not poisoned")) {
            continue;
        }
        conn.release_name(BUS_NAME)?;
        // Calls already on their way to us are still answered: leave only
        // once nothing is open and no call has come in for a while.
        loop {
            std::thread::sleep(Duration::from_millis(100));
            let a = activity.lock().expect("not poisoned");
            if a.open == 0 && a.last.elapsed() >= GRACE {
                break;
            }
        }
        conn.object_server().remove::<FileChooser, _>(PATH)?;
        return Ok(());
    }
}

/// After giving the name back, how long without any call before leaving.
const GRACE: Duration = Duration::from_secs(1);

/// How long `--portal` stays without a request.
const IDLE: Duration = Duration::from_secs(120);

/// `safyre-files --portal`: answer requests on the session bus with picker
/// windows; leave after a while without any.
pub fn run() -> anyhow::Result<()> {
    let picker = ProcessPicker::this_program()?;
    let conn = zbus::blocking::connection::Builder::session()?.build()?;
    serve_until_idle(&conn, picker, IDLE)?;
    Ok(())
}
