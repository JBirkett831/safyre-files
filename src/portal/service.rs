//! `org.freedesktop.impl.portal.FileChooser` on the session bus.
//!
//! Each request exports an `org.freedesktop.impl.portal.Request` at its
//! handle while the picker is up, and asks a `Picker` for the answer. The
//! real picker is a window: `safyre-files --pick` in its own process, so
//! requests never wait on each other and `Close` can end one by killing it.

use std::{
    collections::HashMap, ffi::OsString, future::Future, path::PathBuf, pin::Pin, process::Stdio,
    sync::Arc,
};

use futures_lite::{AsyncReadExt, AsyncWriteExt};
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
            let mut stdout = child.stdout.take().ok_or("no stdout")?;
            // A picker that dies before reading is caught by its answer.
            let _ = stdin.write_all(pick.encode().as_bytes()).await;
            drop(stdin);
            let mut out = String::new();
            stdout
                .read_to_string(&mut out)
                .await
                .map_err(|e| format!("reading the picker's answer: {e}"))?;
            let status = child.status().await.map_err(|e| e.to_string())?;
            Answer::decode(&out).map_err(|e| format!("picker ({status}): {e}"))
        })
    }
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

pub struct FileChooser {
    picker: Arc<dyn Picker>,
}

impl FileChooser {
    pub fn new(picker: impl Picker) -> FileChooser {
        FileChooser {
            picker: Arc::new(picker),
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

/// `safyre-files --portal`: own the backend's name on the session bus and
/// answer requests with picker windows until killed.
pub fn run() -> anyhow::Result<()> {
    let picker = ProcessPicker::this_program()?;
    let conn = zbus::blocking::connection::Builder::session()?
        .serve_at(PATH, FileChooser::new(picker))?
        .name(BUS_NAME)?
        .build()?;
    let _keep = conn;
    loop {
        std::thread::park();
    }
}
