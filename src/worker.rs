//! File operations run here, on one background thread, so a big copy never
//! stops the window from drawing.

use std::{
    sync::mpsc::{Receiver, Sender, channel},
    time::{Duration, Instant, SystemTime},
};

use crate::model::{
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
}

enum Task {
    Job(Job),
    Purge(Trash),
}

pub struct Worker {
    tx: Option<Sender<Task>>,
    rx: Receiver<Report>,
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
        let (tx, tasks) = channel::<Task>();
        let (out, rx) = channel();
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

    /// Empty the Trash of what is over 30 days old.
    pub fn purge(&self, trash: Trash) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(Task::Purge(trash));
        }
    }

    pub fn try_recv(&self) -> Option<Report> {
        self.rx.try_recv().ok()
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
}
