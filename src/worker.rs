//! File operations run here, on one background thread, so a big copy never
//! stops the window from drawing.

use std::{
    sync::mpsc::{Receiver, Sender, channel},
    time::{Duration, Instant, SystemTime},
};

use crate::model::{
    ops::{Job, Outcome, run},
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
    tx: Sender<Task>,
    rx: Receiver<Report>,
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
                            let outcome = run(&job, &mut |f| {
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
        if let Err(e) = spawned {
            eprintln!("safyre-files: can't start the worker: {e}");
        }
        Worker { tx, rx }
    }

    pub fn send(&self, job: Job) {
        let _ = self.tx.send(Task::Job(job));
    }

    /// Empty the Trash of what is over 30 days old.
    pub fn purge(&self, trash: Trash) {
        let _ = self.tx.send(Task::Purge(trash));
    }

    pub fn try_recv(&self) -> Option<Report> {
        self.rx.try_recv().ok()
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
        });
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
}
