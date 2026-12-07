//! The portal service on a private bus of its own (never the session's).
//! Pickers here answer by themselves: no window opens.

use std::{
    collections::HashMap,
    future::Future,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    pin::Pin,
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use safyre_files::portal::{
    pick::{Answer, Kind, Pick},
    service::{BUS_NAME, Ending, PATH, Picker, ProcessPicker, serve_on},
};
use zbus::{
    blocking::Connection,
    zvariant::{ObjectPath, OwnedValue, Value},
};

/// A dbus-daemon of our own: no service files, so nothing is activated.
struct Bus {
    daemon: Child,
    addr: String,
    _dir: tempfile::TempDir,
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

fn bus() -> Option<Bus> {
    let dir = tempfile::tempdir().unwrap();
    let conf = dir.path().join("bus.conf");
    std::fs::write(
        &conf,
        format!(
            r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:dir={}</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>"#,
            dir.path().display()
        ),
    )
    .unwrap();
    let mut daemon = match Command::new("dbus-daemon")
        .arg(format!("--config-file={}", conf.display()))
        .args(["--nofork", "--nopidfile", "--print-address=1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(d) => d,
        Err(e) => {
            eprintln!("no dbus-daemon ({e}): skipped");
            return None;
        }
    };
    let mut addr = String::new();
    BufReader::new(daemon.stdout.take().unwrap())
        .read_line(&mut addr)
        .unwrap();
    Some(Bus {
        daemon,
        addr: addr.trim().to_string(),
        _dir: dir,
    })
}

fn connect(bus: &Bus) -> Connection {
    zbus::blocking::connection::Builder::address(bus.addr.as_str())
        .unwrap()
        .build()
        .unwrap()
}

/// The service on `bus` with `picker`.
fn service(bus: &Bus, picker: impl Picker) -> Connection {
    let conn = connect(bus);
    serve_on(&conn, picker).unwrap();
    conn.request_name(BUS_NAME).unwrap();
    conn
}

type Results = HashMap<String, OwnedValue>;

fn call(
    conn: &Connection,
    method: &str,
    handle: &str,
    title: &str,
    options: HashMap<&str, Value<'_>>,
) -> (u32, Results) {
    let reply = conn
        .call_method(
            Some(BUS_NAME),
            PATH,
            Some("org.freedesktop.impl.portal.FileChooser"),
            method,
            &(
                ObjectPath::try_from(handle).unwrap(),
                "org.example.App",
                "wayland:abc",
                title,
                options,
            ),
        )
        .unwrap();
    reply.body().deserialize().unwrap()
}

fn uris(r: &Results) -> Vec<String> {
    Vec::<String>::try_from(r["uris"].try_clone().unwrap()).unwrap()
}

fn close(conn: &Connection, handle: &str) -> zbus::Result<()> {
    conn.call_method(
        Some(BUS_NAME),
        handle,
        Some("org.freedesktop.impl.portal.Request"),
        "Close",
        &(),
    )
    .map(|_| ())
}

/// Answers at once with `answer`, and remembers what it was asked.
#[derive(Clone)]
struct Fixed {
    answer: Ending,
    asked: Arc<Mutex<Vec<Pick>>>,
}

impl Fixed {
    fn new(answer: Ending) -> Fixed {
        Fixed {
            answer,
            asked: Arc::default(),
        }
    }
}

impl Picker for Fixed {
    fn pick(&self, pick: Pick) -> Pin<Box<dyn Future<Output = Ending> + Send + 'static>> {
        self.asked.lock().unwrap().push(pick);
        let a = self.answer.clone();
        Box::pin(async move { a })
    }
}

fn chosen(paths: &[&str], filter: Option<usize>) -> Ending {
    Ok(Answer::Chosen {
        paths: paths.iter().map(PathBuf::from).collect(),
        filter,
    })
}

#[test]
fn open_file_answers_uris() {
    let Some(bus) = bus() else { return };
    let picker = Fixed::new(chosen(&["/h/My notes.txt", "/h/b#1.txt"], Some(0)));
    let _s = service(&bus, picker.clone());
    let c = connect(&bus);
    let filters = vec![("Text".to_string(), vec![(0u32, "*.txt".to_string())])];
    let (code, r) = call(
        &c,
        "OpenFile",
        "/org/freedesktop/portal/desktop/request/1_1/t1",
        "Open notes",
        HashMap::from([
            ("multiple", Value::from(true)),
            ("filters", Value::from(filters)),
        ]),
    );
    assert_eq!(code, 0);
    assert_eq!(
        uris(&r),
        ["file:///h/My%20notes.txt", "file:///h/b%231.txt"]
    );
    assert!(r.contains_key("current_filter"));
    let asked = picker.asked.lock().unwrap();
    assert_eq!(asked[0].kind, Kind::Open);
    assert_eq!(asked[0].title, "Open notes");
    assert!(asked[0].multiple);
}

#[test]
fn one_uri_unless_multiple() {
    let Some(bus) = bus() else { return };
    let _s = service(&bus, Fixed::new(chosen(&["/h/a", "/h/b"], None)));
    let c = connect(&bus);
    let (code, r) = call(&c, "OpenFile", "/r/one", "", HashMap::new());
    assert_eq!(code, 0);
    assert_eq!(uris(&r), ["file:///h/a"]);
    assert!(!r.contains_key("current_filter"));
}

#[test]
fn save_file_passes_name_and_suggestion() {
    let Some(bus) = bus() else { return };
    let picker = Fixed::new(chosen(&["/h/Downloads/report.pdf"], None));
    let _s = service(&bus, picker.clone());
    let c = connect(&bus);
    let (code, r) = call(
        &c,
        "SaveFile",
        "/r/save",
        "Save report",
        HashMap::from([
            ("current_name", Value::from("report.pdf")),
            ("current_folder", Value::from(b"/h/Documents\0".to_vec())),
            (
                "choices",
                Value::from(vec![(
                    "fmt".to_string(),
                    "Format".to_string(),
                    vec![("pdf".to_string(), "PDF".to_string())],
                    "pdf".to_string(),
                )]),
            ),
        ]),
    );
    assert_eq!(code, 0);
    assert_eq!(uris(&r), ["file:///h/Downloads/report.pdf"]);
    let choices = Vec::<(String, String)>::try_from(r["choices"].try_clone().unwrap()).unwrap();
    assert_eq!(choices, [("fmt".to_string(), "pdf".to_string())]);
    let asked = picker.asked.lock().unwrap();
    assert_eq!(asked[0].kind, Kind::Save);
    assert_eq!(asked[0].name, "report.pdf");
    assert_eq!(asked[0].folder.as_deref(), Some(Path::new("/h/Documents")));
}

#[test]
fn save_files_answers_one_uri_per_file() {
    let Some(bus) = bus() else { return };
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("a.txt"), "already here").unwrap();
    let dir = d.path().to_str().unwrap().to_string();
    let _s = service(&bus, Fixed::new(chosen(&[&dir], None)));
    let c = connect(&bus);
    let (code, r) = call(
        &c,
        "SaveFiles",
        "/r/many",
        "Save all",
        HashMap::from([(
            "files",
            Value::from(vec![b"a.txt\0".to_vec(), b"b.txt\0".to_vec()]),
        )]),
    );
    assert_eq!(code, 0);
    assert_eq!(
        uris(&r),
        [
            format!("file://{dir}/a%20%282%29.txt"),
            format!("file://{dir}/b.txt")
        ]
    );
    assert_eq!(
        std::fs::read_to_string(d.path().join("a.txt")).unwrap(),
        "already here"
    );
}

#[test]
fn cancel_is_response_1() {
    let Some(bus) = bus() else { return };
    let _s = service(&bus, Fixed::new(Ok(Answer::Cancelled)));
    let c = connect(&bus);
    let (code, r) = call(&c, "OpenFile", "/r/c", "", HashMap::new());
    assert_eq!(code, 1);
    assert!(r.is_empty());
}

#[test]
fn broken_picker_is_response_2() {
    let Some(bus) = bus() else { return };
    for script in [
        "echo garbage",
        "exit 3",
        "printf 'ok\\nend\\n'",
        "printf 'ok\\npath /a\\n'; kill -9 $$",
    ] {
        let picker = ProcessPicker {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
        };
        let s = service(&bus, picker);
        let c = connect(&bus);
        let (code, _) = call(&c, "OpenFile", "/r/broken", "", HashMap::new());
        assert_eq!(code, 2, "{script}");
        s.release_name(BUS_NAME).unwrap();
    }
    let s = service(
        &bus,
        ProcessPicker {
            program: "/nonexistent/picker".into(),
            args: vec![],
        },
    );
    let c = connect(&bus);
    assert_eq!(call(&c, "SaveFile", "/r/none", "", HashMap::new()).0, 2);
    drop(s);
}

#[test]
fn process_picker_speaks_the_line_protocol() {
    let Some(bus) = bus() else { return };
    let d = tempfile::tempdir().unwrap();
    let req = d.path().join("request");
    let script = format!(
        "cat > '{}'; echo 'libEGL warning: noise'; printf 'ok\\npath /h/a%%20b\\nfilter 0\\nend\\n'",
        req.display()
    );
    let _s = service(
        &bus,
        ProcessPicker {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
        },
    );
    let c = connect(&bus);
    let (code, r) = call(
        &c,
        "SaveFile",
        "/r/proto",
        "Save “it”",
        HashMap::from([("current_name", Value::from("a b"))]),
    );
    assert_eq!(code, 0);
    assert_eq!(uris(&r), ["file:///h/a%20b"]);
    let pick = Pick::decode(&std::fs::read_to_string(&req).unwrap()).unwrap();
    assert_eq!(pick.kind, Kind::Save);
    assert_eq!(pick.title, "Save “it”");
    assert_eq!(pick.name, "a b");
}

fn alive(pid: u32) -> bool {
    // A zombie is dead, just not yet reaped.
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .is_ok_and(|s| !s.rsplit(") ").next().unwrap_or("").starts_with('Z'))
}

fn wait_for(what: &str, mut ok: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ok() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "timed out: {what}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn close_ends_with_2_and_kills_the_picker() {
    let Some(bus) = bus() else { return };
    let d = tempfile::tempdir().unwrap();
    let pidfile = d.path().join("pid");
    let script = format!("echo $$ > '{}'; exec sleep 30", pidfile.display());
    let _s = service(
        &bus,
        ProcessPicker {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
        },
    );
    let c = connect(&bus);
    let handle = "/org/freedesktop/portal/desktop/request/1_2/close";
    let waiting = {
        let c = c.clone();
        std::thread::spawn(move || call(&c, "OpenFile", handle, "", HashMap::new()))
    };
    wait_for("the picker to start", || {
        std::fs::read_to_string(&pidfile).is_ok_and(|s| s.ends_with('\n'))
    });
    let pid: u32 = std::fs::read_to_string(&pidfile)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(alive(pid));
    close(&c, handle).unwrap();
    let (code, r) = waiting.join().unwrap();
    assert_eq!(code, 2);
    assert!(r.is_empty());
    wait_for("the picker to be killed", || !alive(pid));
    // The request object is gone with it.
    assert!(close(&c, handle).is_err());
}

#[test]
fn request_object_gone_after_answer() {
    let Some(bus) = bus() else { return };
    let _s = service(&bus, Fixed::new(chosen(&["/h/a"], None)));
    let c = connect(&bus);
    assert_eq!(call(&c, "OpenFile", "/r/done", "", HashMap::new()).0, 0);
    assert!(close(&c, "/r/done").is_err());
    // The same handle again works (a new request).
    assert_eq!(call(&c, "OpenFile", "/r/done", "", HashMap::new()).0, 0);
}

/// Waits until `n` requests are open at once before any answers.
struct Together {
    started: async_channel::Sender<()>,
    go: async_channel::Receiver<()>,
}

impl Picker for Together {
    fn pick(&self, pick: Pick) -> Pin<Box<dyn Future<Output = Ending> + Send + 'static>> {
        let (started, go) = (self.started.clone(), self.go.clone());
        Box::pin(async move {
            started.send(()).await.unwrap();
            go.recv().await.unwrap();
            Ok(Answer::Chosen {
                paths: vec![PathBuf::from(format!("/h/{}", pick.title))],
                filter: None,
            })
        })
    }
}

#[test]
fn two_requests_at_once() {
    let Some(bus) = bus() else { return };
    let (started_tx, started_rx) = async_channel::unbounded();
    let (go_tx, go_rx) = async_channel::unbounded();
    let _s = service(
        &bus,
        Together {
            started: started_tx,
            go: go_rx,
        },
    );
    let c = connect(&bus);
    let calls: Vec<_> = ["one", "two"]
        .into_iter()
        .map(|t| {
            let c = c.clone();
            std::thread::spawn(move || call(&c, "OpenFile", &format!("/r/{t}"), t, HashMap::new()))
        })
        .collect();
    // Both pickers are up before either answers.
    let deadline = Instant::now() + Duration::from_secs(10);
    for _ in 0..2 {
        loop {
            if started_rx.try_recv().is_ok() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "requests were not served at once"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    go_tx.send_blocking(()).unwrap();
    go_tx.send_blocking(()).unwrap();
    let mut got: Vec<String> = calls
        .into_iter()
        .map(|h| uris(&h.join().unwrap().1).remove(0))
        .collect();
    got.sort();
    assert_eq!(got, ["file:///h/one", "file:///h/two"]);
}

#[test]
fn data_files_name_the_service() {
    let portal = include_str!("../data/safyre.portal");
    assert!(portal.lines().any(|l| l == format!("DBusName={BUS_NAME}")));
    assert!(portal.contains("Interfaces=org.freedesktop.impl.portal.FileChooser;"));
    assert!(portal.lines().any(|l| l == "UseIn=meniscus"));
    let service = include_str!("../data/org.freedesktop.impl.portal.desktop.safyre.service");
    assert!(service.lines().any(|l| l == format!("Name={BUS_NAME}")));
    assert!(
        service
            .lines()
            .any(|l| l == "Exec=/usr/bin/safyre-files --portal")
    );
}

#[test]
fn leaves_when_idle_but_never_mid_request() {
    use safyre_files::portal::service::serve_until_idle;
    let Some(bus) = bus() else { return };
    // A picker that waits for the test's go-ahead.
    let (started_tx, started_rx) = async_channel::unbounded();
    let (go_tx, go_rx) = async_channel::unbounded();
    let conn = connect(&bus);
    let serving = {
        let conn = conn.clone();
        std::thread::spawn(move || {
            serve_until_idle(
                &conn,
                Together {
                    started: started_tx,
                    go: go_rx,
                },
                Duration::from_millis(300),
            )
        })
    };
    let c = connect(&bus);
    let dbus = zbus::blocking::fdo::DBusProxy::new(&c).unwrap();
    wait_for("the service to take its name", || {
        dbus.name_has_owner(BUS_NAME.try_into().unwrap()).unwrap()
    });
    let call = {
        let c = c.clone();
        std::thread::spawn(move || call(&c, "OpenFile", "/r/slow", "slow", HashMap::new()))
    };
    wait_for("the picker to start", || started_rx.try_recv().is_ok());
    // Well past the idle time, a request is still open: still serving.
    std::thread::sleep(Duration::from_millis(900));
    assert!(!serving.is_finished());
    go_tx.send_blocking(()).unwrap();
    assert_eq!(call.join().unwrap().0, 0);
    // Then idle: it leaves, and lets go of the name.
    wait_for("the service to leave", || serving.is_finished());
    serving.join().unwrap().unwrap();
    let owner = dbus.name_has_owner(BUS_NAME.try_into().unwrap()).unwrap();
    assert!(!owner, "the name is free for the next start");
}

#[test]
fn answered_at_once_even_if_the_picker_hangs_after() {
    let Some(bus) = bus() else { return };
    let d = tempfile::tempdir().unwrap();
    let pidfile = d.path().join("pid");
    // Answers, then hangs (as a stuck GPU teardown would).
    let script = format!(
        "echo $$ > '{}'; printf 'ok\\npath /h/a\\nend\\n'; exec sleep 30",
        pidfile.display()
    );
    let _s = service(
        &bus,
        ProcessPicker {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
        },
    );
    let c = connect(&bus);
    let start = Instant::now();
    let (code, r) = call(&c, "OpenFile", "/r/hang", "", HashMap::new());
    assert_eq!(code, 0);
    assert_eq!(uris(&r), ["file:///h/a"]);
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "{:?}",
        start.elapsed()
    );
    let pid: u32 = std::fs::read_to_string(&pidfile)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    // Given a moment to leave by itself, then ended.
    wait_for("the hung picker to be ended", || !alive(pid));
}

/// A picker that never answers, and counts how often it was started.
#[derive(Clone, Default)]
struct Never {
    started: Arc<Mutex<usize>>,
}

impl Picker for Never {
    fn pick(&self, _pick: Pick) -> Pin<Box<dyn Future<Output = Ending> + Send + 'static>> {
        *self.started.lock().unwrap() += 1;
        Box::pin(futures_lite::future::pending())
    }
}

#[test]
fn a_close_that_comes_before_the_request_is_honoured() {
    let Some(bus) = bus() else { return };
    let never = Never::default();
    let _s = service(&bus, never.clone());
    let c = connect(&bus);
    let handle = "/org/freedesktop/portal/desktop/request/1_9/early";
    // (zbus runs calls concurrently: Close may be handled before OpenFile
    // has put its Request object up.)
    assert!(close(&c, handle).is_err(), "nothing there yet");
    let answer = {
        let c = c.clone();
        std::thread::spawn(move || call(&c, "OpenFile", handle, "", HashMap::new()))
    };
    wait_for("the closed request to end", || answer.is_finished());
    assert_eq!(answer.join().unwrap().0, 2);
    assert_eq!(*never.started.lock().unwrap(), 0, "no window for it");
}

#[test]
fn the_picker_ends_when_the_frontend_goes_away() {
    let Some(bus) = bus() else { return };
    if Command::new("gdbus").arg("help").output().is_err() {
        eprintln!("no gdbus: skipped");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let pidfile = d.path().join("pid");
    let script = format!("echo $$ > '{}'; exec sleep 30", pidfile.display());
    let _s = service(
        &bus,
        ProcessPicker {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
        },
    );
    // The "frontend": a process of its own that we can kill.
    let mut frontend = Command::new("gdbus")
        .args(["call", "--address", &bus.addr, "--dest", BUS_NAME])
        .args(["--object-path", PATH])
        .args([
            "--method",
            "org.freedesktop.impl.portal.FileChooser.OpenFile",
        ])
        .args(["/r/gone", "app", "", "title", "{}"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_for("the picker to start", || {
        std::fs::read_to_string(&pidfile).is_ok_and(|s| s.ends_with('\n'))
    });
    let pid: u32 = std::fs::read_to_string(&pidfile)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    frontend.kill().unwrap();
    frontend.wait().unwrap();
    wait_for("the picker to be ended", || !alive(pid));
    assert!(close(&connect(&bus), "/r/gone").is_err(), "request gone");
}
