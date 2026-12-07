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

/// How many requests are open, and when the last one ended.
#[derive(Debug)]
struct Activity {
    open: usize,
    last: Instant,
}

/// Counts a request as open while it lives (also if its call is dropped).
struct Open(Arc<Mutex<Activity>>);

impl Open {
    fn new(a: &Arc<Mutex<Activity>>) -> Open {
        a.lock().expect("not poisoned").open += 1;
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
            })),
        }
    }

    async fn request(
        &self,
        server: &ObjectServer,
        handle: OwnedObjectPath,
        method: Method,
        title: &str,
        options: &Options,
    ) -> (u32, HashMap<String, OwnedValue>) {
        let _open = Open::new(&self.activity);
        let (pick, questions) = parse(method, title, options);
        let (tx, rx) = async_channel::bounded::<()>(1);
        match server.at(&handle, Request { close: tx }).await {
            Ok(true) => {}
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

#[interface(name = "org.freedesktop.impl.portal.FileChooser")]
impl FileChooser {
    #[zbus(out_args("response", "results"))]
    async fn open_file(
        &self,
        #[zbus(object_server)] server: &ObjectServer,
        handle: OwnedObjectPath,
        _app_id: String,
        _parent_window: String,
        title: String,
        options: Options,
    ) -> (u32, HashMap<String, OwnedValue>) {
        self.request(server, handle, Method::OpenFile, &title, &options)
            .await
    }

    #[zbus(out_args("response", "results"))]
    async fn save_file(
        &self,
        #[zbus(object_server)] server: &ObjectServer,
        handle: OwnedObjectPath,
        _app_id: String,
        _parent_window: String,
        title: String,
        options: Options,
    ) -> (u32, HashMap<String, OwnedValue>) {
        self.request(server, handle, Method::SaveFile, &title, &options)
            .await
    }

    #[zbus(out_args("response", "results"))]
    async fn save_files(
        &self,
        #[zbus(object_server)] server: &ObjectServer,
        handle: OwnedObjectPath,
        _app_id: String,
        _parent_window: String,
        title: String,
        options: Options,
    ) -> (u32, HashMap<String, OwnedValue>) {
        self.request(server, handle, Method::SaveFiles, &title, &options)
            .await
    }
}

/// Serve the file chooser on `conn` (at `PATH`) with `picker`.
pub fn serve_on(conn: &zbus::blocking::Connection, picker: impl Picker) -> zbus::Result<()> {
    conn.object_server().at(PATH, FileChooser::new(picker))?;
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
        // Calls already on their way to us are still answered.
        std::thread::sleep(Duration::from_millis(250));
        while activity.lock().expect("not poisoned").open > 0 {
            std::thread::sleep(tick);
        }
        conn.object_server().remove::<FileChooser, _>(PATH)?;
        return Ok(());
    }
}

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
