//! Running the programs that install things. Every command is a program and
//! a list of arguments handed over as they are (never through a shell), so
//! a name with spaces, quotes or `$` in it is only ever a name.
//!
//! Installing goes through a [`Runner`], so tests can stand a fake one in
//! and nothing is ever installed or removed by a test.

use std::{
    ffi::OsString,
    io::Read,
    path::PathBuf,
    process::{Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

/// One program to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cmd {
    pub program: OsString,
    pub args: Vec<OsString>,
    /// Stop it (and whatever it started) after this long.
    pub timeout: Option<Duration>,
    /// Run it in this folder.
    pub cwd: Option<PathBuf>,
}

impl Cmd {
    pub fn new<I, A>(program: impl Into<OsString>, args: I) -> Cmd
    where
        I: IntoIterator<Item = A>,
        A: Into<OsString>,
    {
        Cmd {
            program: program.into(),
            args: args.into_iter().map(Into::into).collect(),
            timeout: None,
            cwd: None,
        }
    }

    pub fn timeout(mut self, t: Duration) -> Cmd {
        self.timeout = Some(t);
        self
    }

    pub fn cwd(mut self, dir: impl Into<PathBuf>) -> Cmd {
        self.cwd = Some(dir.into());
        self
    }

    /// The command as one line (for matching in tests and for messages).
    pub fn line(&self) -> String {
        std::iter::once(&self.program)
            .chain(&self.args)
            .map(|a| a.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// How a command ended.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Finished {
    /// The exit code (None: killed by a signal).
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    /// It ran past its timeout and was stopped.
    pub timed_out: bool,
}

impl Finished {
    pub fn ok(&self) -> bool {
        self.code == Some(0) && !self.timed_out
    }

    /// The last thing it said (for an error message).
    pub fn last_words(&self) -> String {
        self.stderr
            .lines()
            .rev()
            .chain(self.stdout.lines().rev())
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("")
            .chars()
            .take(160)
            .collect()
    }
}

pub trait Runner: Send + Sync {
    /// Run `cmd` to the end; `line` gets each line it prints as it goes
    /// (stdout and stderr; `\r` ends a line too, for progress bars).
    fn run(&self, cmd: &Cmd, line: &mut dyn FnMut(&str)) -> std::io::Result<Finished>;
}

/// The last percentage in a line of progress ("Installing… 42%").
pub fn percent(line: &str) -> Option<f32> {
    let bytes = line.as_bytes();
    let mut found = None;
    for (i, _) in line.match_indices('%') {
        let digits = bytes[..i]
            .iter()
            .rev()
            .take_while(|b| b.is_ascii_digit())
            .count();
        if digits == 0 || digits > 3 {
            continue;
        }
        if let Ok(n) = line[i - digits..i].parse::<u32>()
            && n <= 100
        {
            found = Some(n as f32 / 100.0);
        }
    }
    found
}

/// Runs real programs.
pub struct SystemRunner;

enum Out {
    Line(bool, String),
    Closed,
}

fn read_lines(mut from: impl Read, err: bool, tx: mpsc::Sender<Out>) {
    let mut buf = [0u8; 4096];
    let mut cur = Vec::new();
    loop {
        match from.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                for &b in &buf[..n] {
                    if b == b'\n' || b == b'\r' {
                        let _ = tx.send(Out::Line(
                            err,
                            String::from_utf8_lossy(&std::mem::take(&mut cur)).into_owned(),
                        ));
                    } else if cur.len() < 64 * 1024 {
                        cur.push(b);
                    }
                }
            }
        }
    }
    if !cur.is_empty() {
        let _ = tx.send(Out::Line(err, String::from_utf8_lossy(&cur).into_owned()));
    }
    let _ = tx.send(Out::Closed);
}

/// Keep at most this much of what a command says.
const KEEP: usize = 256 * 1024;

impl Runner for SystemRunner {
    fn run(&self, cmd: &Cmd, line: &mut dyn FnMut(&str)) -> std::io::Result<Finished> {
        use std::os::unix::process::CommandExt;
        let mut c = Command::new(&cmd.program);
        c.args(&cmd.args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // English, so what dnf says can be read.
            .env("LC_ALL", "C")
            // Its own process group: a timeout stops everything it started.
            .process_group(0);
        if let Some(dir) = &cmd.cwd {
            c.current_dir(dir);
        }
        let mut child = c.spawn()?;
        let (tx, rx) = mpsc::channel();
        if let Some(o) = child.stdout.take() {
            let tx = tx.clone();
            std::thread::spawn(move || read_lines(o, false, tx));
        }
        if let Some(e) = child.stderr.take() {
            let tx = tx.clone();
            std::thread::spawn(move || read_lines(e, true, tx));
        }
        drop(tx);
        let started = Instant::now();
        let mut done = Finished::default();
        let mut open = 2;
        let mut status = None;
        let mut exited_at = None;
        loop {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(Out::Line(err, l)) => {
                    line(&l);
                    let keep = if err {
                        &mut done.stderr
                    } else {
                        &mut done.stdout
                    };
                    if keep.len() < KEEP {
                        keep.push_str(&l);
                        keep.push('\n');
                    }
                }
                Ok(Out::Closed) => open -= 1,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => open = 0,
            }
            if status.is_none() {
                status = child.try_wait()?;
                if status.is_some() {
                    exited_at = Some(Instant::now());
                }
            }
            if status.is_none()
                && let Some(t) = cmd.timeout
                && started.elapsed() > t
            {
                done.timed_out = true;
                let pid = rustix::process::Pid::from_child(&child);
                let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
                let _ = child.kill();
                status = Some(child.wait()?);
                exited_at = Some(Instant::now());
            }
            // Done when it has exited and said everything (or something it
            // left behind holds its output open: give up after a moment).
            if let Some(at) = exited_at
                && (open == 0 || at.elapsed() > Duration::from_secs(2))
            {
                break;
            }
        }
        done.code = status.and_then(|s| s.code());
        Ok(done)
    }
}

#[cfg(test)]
pub(crate) mod fake {
    //! A runner that runs nothing: it answers from a script and remembers
    //! what it was asked.
    use super::*;
    use std::sync::Mutex;

    type Effect = Box<dyn Fn(&Cmd) + Send + Sync>;

    pub struct Answer {
        prefix: String,
        code: i32,
        stdout: String,
        effect: Option<Effect>,
    }

    #[derive(Default)]
    pub struct FakeRunner {
        answers: Mutex<Vec<Answer>>,
        pub calls: Mutex<Vec<Cmd>>,
    }

    impl FakeRunner {
        /// Commands whose line starts with `prefix` exit with `code`,
        /// printing `stdout`. Later rules win.
        pub fn on(&self, prefix: &str, code: i32, stdout: &str) -> &Self {
            self.answers.lock().unwrap().push(Answer {
                prefix: prefix.into(),
                code,
                stdout: stdout.into(),
                effect: None,
            });
            self
        }

        /// As `on`, and do `effect` (e.g. write what it would extract).
        pub fn on_do(
            &self,
            prefix: &str,
            code: i32,
            stdout: &str,
            effect: impl Fn(&Cmd) + Send + Sync + 'static,
        ) -> &Self {
            self.answers.lock().unwrap().push(Answer {
                prefix: prefix.into(),
                code,
                stdout: stdout.into(),
                effect: Some(Box::new(effect)),
            });
            self
        }

        pub fn lines(&self) -> Vec<String> {
            self.calls.lock().unwrap().iter().map(Cmd::line).collect()
        }

        /// Whether any command line starts with `prefix`.
        pub fn ran(&self, prefix: &str) -> bool {
            self.lines().iter().any(|l| l.starts_with(prefix))
        }
    }

    impl Runner for FakeRunner {
        fn run(&self, cmd: &Cmd, line: &mut dyn FnMut(&str)) -> std::io::Result<Finished> {
            self.calls.lock().unwrap().push(cmd.clone());
            let l = cmd.line();
            let answers = self.answers.lock().unwrap();
            let Some(a) = answers.iter().rev().find(|a| l.starts_with(&a.prefix)) else {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("no such program in this test: {l}"),
                ));
            };
            if let Some(e) = &a.effect {
                e(cmd);
            }
            for out in a.stdout.lines() {
                line(out);
            }
            Ok(Finished {
                code: Some(a.code),
                stdout: a.stdout.clone(),
                stderr: String::new(),
                timed_out: false,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_runner_passes_arguments_verbatim() {
        let d = tempfile::tempdir().unwrap();
        let odd = "a \"b\" $HOME `x` ; rm -rf ~ 'c'";
        let mut seen = Vec::new();
        let done = SystemRunner
            .run(
                &Cmd::new("printf", ["%s\\n", odd, "-n"]).cwd(d.path()),
                &mut |l| seen.push(l.to_string()),
            )
            .unwrap();
        assert!(done.ok());
        assert_eq!(seen, [odd, "-n"]);
        assert_eq!(done.stdout, format!("{odd}\n-n\n"));
        let pwd = SystemRunner
            .run(
                &Cmd::new("pwd", Vec::<String>::new()).cwd(d.path()),
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(
            std::path::Path::new(pwd.stdout.trim())
                .canonicalize()
                .unwrap(),
            d.path().canonicalize().unwrap()
        );
    }

    #[test]
    fn system_runner_times_out() {
        let started = Instant::now();
        // The shell starts a child: the whole group is stopped.
        let done = SystemRunner
            .run(
                &Cmd::new("sh", ["-c", "sleep 30 & sleep 30"]).timeout(Duration::from_millis(300)),
                &mut |_| {},
            )
            .unwrap();
        assert!(done.timed_out);
        assert!(!done.ok());
        assert!(started.elapsed() < Duration::from_secs(5));
        let err = SystemRunner
            .run(
                &Cmd::new("sh", ["-c", "echo out; echo bad >&2; exit 3"]),
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(err.code, Some(3));
        assert_eq!(err.stderr, "bad\n");
        assert_eq!(err.last_words(), "bad");
        assert!(
            SystemRunner
                .run(
                    &Cmd::new("/nonexistent/program", Vec::<String>::new()),
                    &mut |_| {}
                )
                .is_err()
        );
    }

    #[test]
    fn percent_parses_progress() {
        assert_eq!(percent("Installing 42%"), Some(0.42));
        assert_eq!(percent("[ 3/10] foo 100% |  2 MiB/s"), Some(1.0));
        assert_eq!(percent("a 10% then 20%"), Some(0.2));
        assert_eq!(percent("no progress"), None);
        assert_eq!(percent("1234% %"), None);
        assert_eq!(percent("%{NAME}"), None);
    }
}
