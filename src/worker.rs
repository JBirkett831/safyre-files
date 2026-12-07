//! File operations run here, on one background thread, so a big copy never
//! stops the window from drawing.

use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        mpsc::{Receiver, Sender, channel},
    },
    time::{Duration, Instant, SystemTime},
};

use crate::model::{
    install::{self, Installed, Kind, Paths, Record, Runner, SystemRunner},
    ops::{Job, Outcome, Stop, run},
    trash::Trash,
};

/// Progress is reported at most this often.
const PROGRESS_EVERY: Duration = Duration::from_millis(80);

#[derive(Debug, Clone, PartialEq)]
pub enum Report {
    /// How far the running job has got, 0..=1.
    Progress(f32),
    Done(Outcome),
    /// How far the running install or uninstall has got, 0..=1.
    AppProgress(f32),
    AppDone(Box<AppDone>),
    /// What Peek shows for `path`.
    Peeked {
        path: PathBuf,
        peek: crate::model::peek::Peek,
    },
    /// The names to search, gathered under `roots`.
    Indexed {
        roots: Vec<PathBuf>,
        hidden: bool,
        entries: std::sync::Arc<Vec<crate::model::search::Entry>>,
    },
}

/// Installing or uninstalling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppWork {
    Install { file: PathBuf, kind: Kind },
    Uninstall { name: String, record: Record },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppJob {
    pub work: AppWork,
    pub paths: Paths,
}

/// How an install or uninstall went (Installed: None for an uninstall).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppDone {
    pub job: AppJob,
    pub result: Result<Option<Installed>, String>,
}

/// Run an app job; a panic becomes an error.
pub fn run_app(job: &AppJob, runner: &dyn Runner, progress: &mut dyn FnMut(f32)) -> AppDone {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match &job.work {
        AppWork::Install { file, kind } => {
            install::install(*kind, file, &job.paths, runner, progress).map(Some)
        }
        AppWork::Uninstall { record, .. } => {
            install::uninstall(record, &job.paths, runner, progress).map(|()| None)
        }
    }))
    .unwrap_or_else(|_| Err("Something went wrong, so it stopped".into()));
    AppDone {
        job: job.clone(),
        result,
    }
}

type Wake = Arc<Mutex<Box<dyn Fn() + Send>>>;

enum Task {
    Job(Job),
    Purge(Trash),
}

pub struct Worker {
    tx: Option<Sender<Task>>,
    rx: Receiver<Report>,
    /// For app jobs, which run on threads of their own.
    out: Sender<Report>,
    wake: Wake,
    runner: Arc<dyn Runner>,
    /// Peeks: one at a time, and the number of the newest asked for.
    peek_one: Arc<Mutex<()>>,
    peek_latest: Arc<std::sync::atomic::AtomicU64>,
    /// Set when the window closes: the running copy stops at its next
    /// chunk and removes its partial.
    stop: Stop,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// Run a job; a panic becomes an error, never a job that never ends.
pub fn run_guarded(job: &Job, progress: &mut dyn FnMut(f32)) -> Outcome {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(job, progress)))
        .unwrap_or_else(|_| not_done(job, "Something went wrong, so it stopped"))
}

/// The outcome of a job that never ran: everything left where it was.
pub fn not_done(job: &Job, why: &str) -> Outcome {
    Outcome {
        left: job.items.iter().map(|i| i.src.clone()).collect(),
        error: Some(why.to_string()),
        ..Outcome::default()
    }
}

impl Worker {
    /// Start the thread; `wake` is called after each report is sent.
    pub fn start(wake: impl Fn() + Send + 'static) -> Worker {
        Worker::start_with(wake, Arc::new(SystemRunner))
    }

    /// As `start`, installing through `runner`.
    pub fn start_with(wake: impl Fn() + Send + 'static, runner: Arc<dyn Runner>) -> Worker {
        let wake: Wake = Arc::new(Mutex::new(Box::new(wake)));
        let (tx, tasks) = channel::<Task>();
        let (out, rx) = channel();
        let app_out = out.clone();
        let app_wake = wake.clone();
        let wake = move || {
            if let Ok(w) = wake.lock() {
                w();
            }
        };
        let spawned = std::thread::Builder::new()
            .name("safyre-files-work".into())
            .spawn(move || {
                for task in tasks {
                    match task {
                        Task::Job(job) => {
                            let mut last = Instant::now();
                            let outcome = run_guarded(&job, &mut |f| {
                                if last.elapsed() >= PROGRESS_EVERY {
                                    last = Instant::now();
                                    let _ = out.send(Report::Progress(f));
                                    wake();
                                }
                            });
                            let _ = out.send(Report::Done(outcome));
                            wake();
                        }
                        Task::Purge(trash) => {
                            let gone = trash.purge(SystemTime::now());
                            if gone > 0 {
                                eprintln!("safyre-files: emptied {gone} old things from the Trash");
                            }
                        }
                    }
                }
            });
        let thread = match spawned {
            Ok(t) => Some(t),
            Err(e) => {
                eprintln!("safyre-files: can't start the worker: {e}");
                None
            }
        };
        Worker {
            // With no thread, sending fails and the job is reported back.
            tx: thread.as_ref().map(|_| tx),
            rx,
            out: app_out,
            wake: app_wake,
            runner,
            peek_one: Arc::default(),
            peek_latest: Arc::default(),
            stop: Stop::default(),
            thread,
        }
    }

    /// Hand a job over; gives it back if the worker can't take it.
    pub fn send(&self, mut job: Job) -> Result<(), Job> {
        job.stop = self.stop.clone();
        let Some(tx) = &self.tx else {
            return Err(job);
        };
        tx.send(Task::Job(job)).map_err(|e| match e.0 {
            Task::Job(j) => j,
            Task::Purge(_) => unreachable!("sent a job"),
        })
    }

    /// Install or uninstall on a thread of its own (an RPM can take
    /// minutes; moving things goes on meanwhile). Gives the job back if
    /// the worker has finished.
    pub fn app(&self, job: AppJob) -> Result<(), Box<AppJob>> {
        if self.tx.is_none() {
            return Err(Box::new(job));
        }
        let (out, wake, runner) = (self.out.clone(), self.wake.clone(), self.runner.clone());
        let back = job.clone();
        let woken = move || {
            if let Ok(w) = wake.lock() {
                w();
            }
        };
        let spawned = std::thread::Builder::new()
            .name("safyre-files-install".into())
            .spawn(move || {
                let mut last = Instant::now();
                let done = run_app(&job, &*runner, &mut |f| {
                    if last.elapsed() >= PROGRESS_EVERY {
                        last = Instant::now();
                        let _ = out.send(Report::AppProgress(f));
                        woken();
                    }
                });
                let _ = out.send(Report::AppDone(Box::new(done)));
                woken();
            });
        spawned.map(|_| ()).map_err(|e| {
            eprintln!("safyre-files: can't start installing: {e}");
            Box::new(back)
        })
    }

    /// Gather the names under `roots` for search, on a thread of its own.
    pub fn index(&self, roots: Vec<PathBuf>, hidden: bool) {
        let (out, wake) = (self.out.clone(), self.wake.clone());
        let spawned = std::thread::Builder::new()
            .name("safyre-files-search".into())
            .spawn(move || {
                let entries =
                    crate::model::search::index(&roots, hidden, crate::model::search::BUDGET);
                let _ = out.send(Report::Indexed {
                    roots,
                    hidden,
                    entries: Arc::new(entries),
                });
                if let Ok(w) = wake.lock() {
                    w();
                }
            });
        if let Err(e) = spawned {
            eprintln!("safyre-files: can't start searching: {e}");
        }
    }

    /// Look inside `path` for Peek, on a thread of its own (a PDF can take
    /// a few seconds). `scratch`: a private folder for a PDF's page.
    pub fn peek(&self, path: PathBuf, scratch: PathBuf) {
        let (out, wake, runner) = (self.out.clone(), self.wake.clone(), self.runner.clone());
        // One picture decoded at a time (each can take hundreds of MB):
        // a peek asked for while another is read waits, and is dropped
        // if a newer one was asked for meanwhile.
        let (one, latest) = (self.peek_one.clone(), self.peek_latest.clone());
        let me = latest.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        let spawned = std::thread::Builder::new()
            .name("safyre-files-peek".into())
            .spawn(move || {
                let _one = one.lock();
                if latest.load(std::sync::atomic::Ordering::SeqCst) != me {
                    return;
                }
                let peek = crate::model::peek::peek(&path, &*runner, &scratch);
                let _ = out.send(Report::Peeked { path, peek });
                if let Ok(w) = wake.lock() {
                    w();
                }
            });
        if let Err(e) = spawned {
            eprintln!("safyre-files: can't peek: {e}");
        }
    }

    /// Empty the Trash of what is over 30 days old.
    pub fn purge(&self, trash: Trash) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(Task::Purge(trash));
        }
    }

    pub fn try_recv(&self) -> Option<Report> {
        self.rx.try_recv().ok()
    }

    /// Wait up to `d` for a report.
    pub fn recv_timeout(&self, d: Duration) -> Option<Report> {
        self.rx.recv_timeout(d).ok()
    }

    /// The window is closing: stop the running copy at its next chunk
    /// (its partial is removed, the original stays whole), take no more
    /// jobs, and wait for the thread.
    pub fn finish(&mut self) {
        self.stop.set();
        self.tx = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ops::{Item, Mode};
    use std::{fs, sync::mpsc, time::Duration};

    #[test]
    fn worker_runs_job_off_thread() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("a"), "a").unwrap();
        fs::create_dir(d.path().join("to")).unwrap();
        let (woke_tx, woke) = mpsc::channel();
        let w = Worker::start(move || {
            let _ = woke_tx.send(());
        });
        let main = std::thread::current().id();
        w.send(Job {
            mode: Mode::Move,
            items: vec![Item::new(d.path().join("a"), d.path().join("to"))],
            make_dir: None,
            trash: Trash::new(d.path().join("Trash")),
            force_copy: false,
            make_parents: false,
            stop: crate::model::ops::Stop::default(),
        })
        .unwrap();
        let mut done = None;
        while done.is_none() {
            woke.recv_timeout(Duration::from_secs(5)).expect("woken");
            while let Some(r) = w.try_recv() {
                if let Report::Done(o) = r {
                    done = Some(o);
                }
            }
        }
        assert_eq!(std::thread::current().id(), main);
        let o = done.unwrap();
        assert_eq!(o.error, None);
        assert!(d.path().join("to/a").exists());
    }

    fn job_in(d: &std::path::Path, force_copy: bool) -> Job {
        Job {
            mode: Mode::Move,
            items: vec![Item::new(d.join("a"), d.join("to"))],
            make_dir: None,
            trash: Trash::new(d.join("Trash")),
            force_copy,
            make_parents: false,
            stop: crate::model::ops::Stop::default(),
        }
    }

    #[test]
    fn a_panic_is_reported_not_lost() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("a"), "a").unwrap();
        fs::create_dir(d.path().join("to")).unwrap();
        let job = job_in(d.path(), false);
        let out = run_guarded(&job, &mut |_| panic!("boom"));
        assert!(out.error.is_some());
        assert_eq!(out.left, [d.path().join("a")]);
    }

    #[test]
    fn app_job_runs_off_thread_with_progress() {
        use crate::model::install::run::fake::FakeRunner;
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::for_home(d.path());
        let file = d.path().join("gimp.flatpakref");
        fs::write(&file, "[Flatpak Ref]\nName=org.gimp.GIMP\n").unwrap();
        let runner = Arc::new(FakeRunner::default());
        let main = std::thread::current().id();
        let exports = paths.flatpak_exports.clone();
        runner.on_do("flatpak install", 0, "10%\n100%\n", move |_| {
            assert_ne!(
                std::thread::current().id(),
                main,
                "not on the window's thread"
            );
            std::thread::sleep(PROGRESS_EVERY * 2);
            fs::create_dir_all(&exports).unwrap();
            fs::write(exports.join("org.gimp.GIMP.desktop"), "").unwrap();
        });
        let (woke_tx, woke) = mpsc::channel();
        let w = Worker::start_with(
            move || {
                let _ = woke_tx.send(());
            },
            runner.clone(),
        );
        let job = AppJob {
            work: AppWork::Install {
                file: file.clone(),
                kind: Kind::FlatpakRef,
            },
            paths: paths.clone(),
        };
        w.app(job.clone()).unwrap();
        // The window's way of waiting, once it has closed.
        assert!(matches!(
            w.recv_timeout(Duration::from_secs(5)),
            Some(Report::AppProgress(_) | Report::AppDone(_))
        ));
        let mut done = None;
        let mut progress = Vec::new();
        while done.is_none() {
            woke.recv_timeout(Duration::from_secs(5)).expect("woken");
            while let Some(r) = w.try_recv() {
                match r {
                    Report::AppProgress(p) => progress.push(p),
                    Report::AppDone(d) => done = Some(*d),
                    other => panic!("{other:?}"),
                }
            }
        }
        let done = done.unwrap();
        assert_eq!(done.job, job);
        let installed = done.result.unwrap().unwrap();
        assert_eq!(installed.desktops, ["org.gimp.GIMP.desktop"]);
        assert!(runner.ran("flatpak install --user"));
        assert!(progress.iter().all(|p| (0.0..=1.0).contains(p)));
    }

    #[test]
    fn app_job_panic_is_reported() {
        struct Boom;
        impl Runner for Boom {
            fn run(
                &self,
                _: &install::Cmd,
                _: &mut dyn FnMut(&str),
            ) -> std::io::Result<install::Finished> {
                panic!("boom")
            }
        }
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("x.flatpakref");
        fs::write(&file, "[Flatpak Ref]\nName=org.a.B\n").unwrap();
        let job = AppJob {
            work: AppWork::Install {
                file,
                kind: Kind::FlatpakRef,
            },
            paths: Paths::for_home(d.path()),
        };
        let done = run_app(&job, &Boom, &mut |_| {});
        assert_eq!(
            done.result,
            Err("Something went wrong, so it stopped".into())
        );
        let mut w = Worker::start(|| {});
        w.finish();
        assert!(w.app(job).is_err());
    }

    #[test]
    fn a_finished_worker_refuses_jobs() {
        let d = tempfile::tempdir().unwrap();
        let mut w = Worker::start(|| {});
        w.finish();
        assert!(w.send(job_in(d.path(), false)).is_err());
    }

    #[test]
    fn finishing_stops_a_copy_and_leaves_no_partial() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("a"), vec![b'x'; 64 << 20]).unwrap();
        fs::create_dir(d.path().join("to")).unwrap();
        let mut w = Worker::start(|| {});
        assert!(w.send(job_in(d.path(), true)).is_ok());
        std::thread::sleep(Duration::from_millis(5));
        w.finish();
        let partials = fs::read_dir(d.path().join("to"))
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(".safyre-partial")
            })
            .count();
        assert_eq!(partials, 0);
        // Either it was stopped (original whole) or it had finished.
        let moved = d.path().join("to/a").exists();
        let kept = fs::metadata(d.path().join("a")).is_ok_and(|m| m.len() == 64 << 20);
        assert!(moved != kept, "moved {moved} kept {kept}");
    }

    #[test]
    fn peek_and_index_run_off_thread() {
        use crate::model::install::run::fake::FakeRunner;
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("a.txt"), "hello").unwrap();
        let (woke_tx, woke) = mpsc::channel();
        let w = Worker::start_with(
            move || {
                let _ = woke_tx.send(());
            },
            Arc::new(FakeRunner::default()),
        );
        w.peek(d.path().join("a.txt"), d.path().to_path_buf());
        w.index(vec![d.path().to_path_buf()], false);
        let (mut peeked, mut indexed) = (None, None);
        while peeked.is_none() || indexed.is_none() {
            woke.recv_timeout(Duration::from_secs(5)).expect("woken");
            while let Some(r) = w.try_recv() {
                match r {
                    Report::Peeked { path, peek } => peeked = Some((path, peek)),
                    Report::Indexed { entries, .. } => indexed = Some(entries),
                    _ => {}
                }
            }
        }
        let (path, peek) = peeked.unwrap();
        assert_eq!(path, d.path().join("a.txt"));
        assert_eq!(
            peek,
            crate::model::peek::Peek::Text {
                lines: vec!["hello".into()],
                cut: false
            }
        );
        assert_eq!(indexed.unwrap()[0].name, "a.txt");
    }
}
