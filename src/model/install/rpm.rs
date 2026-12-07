//! RPMs: installed system-wide with `pkexec dnf install` (polkit asks for
//! the password). Uninstalled only if Safyre installed it, nothing else
//! needs it, and dnf would remove that one package and nothing more.

use std::{path::Path, time::Duration};

use super::{Installed, Kind, Record, Runner, run::Cmd, run::Finished, run::percent};

/// dnf, as root through polkit (pkexec wants the full path).
const DNF: &str = "/usr/bin/dnf";
/// Questions to rpm and the dry run finish within this.
const ASK_TIMEOUT: Duration = Duration::from_secs(120);

/// A package name: letters, digits and `._+-`, not starting with `-`.
pub fn valid_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 200
        && !n.starts_with('-')
        && n.chars()
            .all(|c| c.is_ascii_alphanumeric() || "._+-".contains(c))
}

fn ask(runner: &dyn Runner, args: &[&std::ffi::OsStr]) -> Result<Finished, String> {
    runner
        .run(&Cmd::new("rpm", args).timeout(ASK_TIMEOUT), &mut |_| {})
        .map_err(|e| format!("Couldn't run rpm: {e}"))
}

/// The package name inside an `.rpm` file (only reads it).
pub fn package_name(file: &Path, runner: &dyn Runner) -> Result<String, String> {
    let done = ask(
        runner,
        &[
            "-qp".as_ref(),
            "--qf".as_ref(),
            "%{NAME}\\n".as_ref(),
            file.as_os_str(),
        ],
    )?;
    let name = done.stdout.trim();
    if !done.ok() || name.contains('\n') || !valid_name(name) {
        return Err("That isn't an RPM package".into());
    }
    Ok(name.to_string())
}

fn is_installed(name: &str, runner: &dyn Runner) -> Result<bool, String> {
    Ok(ask(runner, &["-q".as_ref(), name.as_ref()])?.ok())
}

/// What went wrong with a `pkexec dnf …`.
fn why(done: &Finished, verb: &str) -> String {
    let said = format!("{}\n{}", done.stdout, done.stderr);
    match done.code {
        Some(126) => format!("{verb} was cancelled"),
        Some(127) if said.contains("authentication agent") => {
            "No password window could be shown (no polkit agent is running)".into()
        }
        Some(127) => "Not allowed: the password wasn't accepted".into(),
        _ => format!("dnf couldn't do it: {}", done.last_words()),
    }
}

fn pkexec_dnf(
    args: &[&std::ffi::OsStr],
    runner: &dyn Runner,
    progress: &mut dyn FnMut(f32),
) -> Result<Finished, String> {
    let mut all: Vec<&std::ffi::OsStr> = vec![DNF.as_ref()];
    all.extend_from_slice(args);
    runner
        .run(&Cmd::new("pkexec", all), &mut |l| {
            if let Some(p) = percent(l) {
                progress(p);
            }
        })
        .map_err(|e| format!("Couldn't run pkexec: {e}"))
}

pub fn install(
    file: &Path,
    runner: &dyn Runner,
    progress: &mut dyn FnMut(f32),
) -> Result<Installed, String> {
    let name = package_name(file, runner)?;
    // Already there (an upgrade): installing it is fine, but it wasn't
    // Safyre that put it there, so Safyre won't offer to remove it.
    let was_there = is_installed(&name, runner)?;
    let done = pkexec_dnf(
        &["install".as_ref(), "-y".as_ref(), file.as_os_str()],
        runner,
        progress,
    )?;
    if !done.ok() {
        return Err(why(&done, "Installing"));
    }
    if !is_installed(&name, runner)? {
        return Err("dnf finished, but it isn't installed".into());
    }
    let list = ask(runner, &["-ql".as_ref(), name.as_ref()])?;
    let desktops: Vec<String> = list
        .stdout
        .lines()
        .filter_map(|l| l.strip_prefix("/usr/share/applications/"))
        .filter(|n| super::valid_desktop_id(n))
        .map(String::from)
        .collect();
    Ok(Installed {
        record: (!was_there).then(|| Record {
            kind: Kind::Rpm,
            key: name,
            desktops: desktops.clone(),
            from: file.to_path_buf(),
        }),
        desktops,
    })
}

/// Whether dnf's dry run removes exactly `name` and nothing else.
pub fn removes_only(out: &str, name: &str) -> bool {
    let Some(at) = out.find("Transaction Summary:") else {
        return false;
    };
    let counts: Vec<(&str, u32)> = out[at + "Transaction Summary:".len()..]
        .lines()
        .filter_map(|l| {
            let (label, rest) = l.split_once(':')?;
            let n = rest.split_whitespace().next()?.parse().ok()?;
            rest.contains("package").then_some((label.trim(), n))
        })
        .collect();
    let listed = out[..at]
        .lines()
        .any(|l| l.split_whitespace().next() == Some(name));
    counts == [("Removing", 1)] && listed
}

pub fn uninstall(
    name: &str,
    runner: &dyn Runner,
    progress: &mut dyn FnMut(f32),
) -> Result<(), String> {
    if !valid_name(name) {
        return Err("Part of the system".into());
    }
    if !is_installed(name, runner)? {
        // Already gone.
        return Ok(());
    }
    let alone = ask(runner, &["-e".as_ref(), "--test".as_ref(), name.as_ref()])?;
    if !alone.ok() {
        return Err(format!("Other things need “{name}”, so it stays"));
    }
    let dry = runner
        .run(
            &Cmd::new("dnf", ["remove", "--assumeno", "--no-autoremove", name])
                .timeout(ASK_TIMEOUT),
            &mut |_| {},
        )
        .map_err(|e| format!("Couldn't run dnf: {e}"))?;
    if !removes_only(&dry.stdout, name) {
        return Err(format!(
            "Removing “{name}” would take other things with it, so it stays"
        ));
    }
    let done = pkexec_dnf(
        &[
            "remove".as_ref(),
            "-y".as_ref(),
            "--no-autoremove".as_ref(),
            name.as_ref(),
        ],
        runner,
        progress,
    )?;
    if !done.ok() {
        return Err(why(&done, "Uninstalling"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::run::{SystemRunner, fake::FakeRunner};
    use super::*;

    const DRY_ALONE: &str = "Package Arch    Version        Repository      Size\nRemoving:\n tree   aarch64 0:2.3.1-2.fc45 fedora     169.1 KiB\n\nTransaction Summary:\n Removing:           1 package\n\nAfter this operation, 169 KiB will be freed (install 0 B, remove 169 KiB).\nOperation aborted by the user.\n";
    const DRY_MORE: &str = "Package Arch Version Repository Size\nRemoving:\n tree aarch64 1 x 1 KiB\nRemoving dependent packages:\n other aarch64 1 x 1 KiB\n\nTransaction Summary:\n Removing:           2 packages\n";

    #[test]
    fn rpm_install_via_pkexec_dnf() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("my tree $(x).rpm");
        std::fs::write(&f, "").unwrap();
        let r = FakeRunner::default();
        r.on("rpm -qp", 0, "tree\n");
        r.on("rpm -q tree", 1, "package tree is not installed");
        r.on_do("pkexec", 0, "Installing 50%\n", |_| {});
        r.on("rpm -ql tree", 0, "/usr/bin/tree\n/usr/share/applications/tree.desktop\n/usr/share/applications/sub/x.desktop\n");
        let done = {
            // After dnf runs, rpm -q says it's there.
            let r2 = &r;
            let mut seen = Vec::new();
            let out = install(&f, &PkexecFlips(r2), &mut |p| seen.push(p));
            assert_eq!(seen, [0.5]);
            out.unwrap()
        };
        let lines = r.lines();
        assert_eq!(
            lines[0],
            format!("rpm -qp --qf %{{NAME}}\\n {}", f.display())
        );
        assert!(lines.contains(&format!("pkexec /usr/bin/dnf install -y {}", f.display())));
        let pk = r
            .calls
            .lock()
            .unwrap()
            .iter()
            .find(|c| c.program == "pkexec")
            .cloned()
            .unwrap();
        assert_eq!(
            pk.args.last().unwrap(),
            f.as_os_str(),
            "the path is one argument"
        );
        assert_eq!(done.desktops, ["tree.desktop"]);
        let rec = done.record.unwrap();
        assert_eq!((rec.kind, rec.key.as_str()), (Kind::Rpm, "tree"));
        assert_eq!(rec.from, f);
    }

    /// `rpm -q` says "not installed" until pkexec has run.
    struct PkexecFlips<'a>(&'a FakeRunner);
    impl Runner for PkexecFlips<'_> {
        fn run(&self, cmd: &Cmd, line: &mut dyn FnMut(&str)) -> std::io::Result<Finished> {
            if cmd.program == "pkexec" {
                self.0.on("rpm -q tree", 0, "tree-1");
            }
            self.0.run(cmd, line)
        }
    }

    #[test]
    fn rpm_already_installed_is_not_recorded() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("tree.rpm");
        std::fs::write(&f, "").unwrap();
        let r = FakeRunner::default();
        r.on("rpm -qp", 0, "tree\n");
        r.on("rpm -q tree", 0, "tree-1");
        r.on("pkexec", 0, "");
        r.on("rpm -ql tree", 0, "/usr/share/applications/tree.desktop\n");
        let done = install(&f, &r, &mut |_| {}).unwrap();
        assert_eq!(done.record, None);
        assert_eq!(done.desktops, ["tree.desktop"]);
        // A bad name inside the file: nothing is run as root.
        let r = FakeRunner::default();
        r.on("rpm -qp", 0, "-rf\n");
        assert_eq!(
            install(&f, &r, &mut |_| {}),
            Err("That isn't an RPM package".into())
        );
        assert!(!r.ran("pkexec"));
    }

    #[test]
    fn rpm_uninstall_refused_when_needed() {
        let r = FakeRunner::default();
        r.on("rpm -q kitty", 0, "kitty-1");
        r.on(
            "rpm -e --test kitty",
            1,
            "error: Failed dependencies:\n\tkitty is needed by (installed) safyre-session",
        );
        r.on("dnf remove", 0, DRY_ALONE);
        r.on("pkexec", 0, "");
        assert_eq!(
            uninstall("kitty", &r, &mut |_| {}),
            Err("Other things need “kitty”, so it stays".into())
        );
        assert!(!r.ran("pkexec"));
    }

    #[test]
    fn rpm_uninstall_refused_when_dnf_takes_more() {
        let r = FakeRunner::default();
        r.on("rpm -q tree", 0, "tree-1");
        r.on("rpm -e --test tree", 0, "");
        r.on("dnf remove", 0, DRY_MORE);
        r.on("pkexec", 0, "");
        assert!(
            uninstall("tree", &r, &mut |_| {})
                .unwrap_err()
                .contains("other things")
        );
        assert!(!r.ran("pkexec"));
        // dnf failing or saying something unexpected: refused too.
        r.on("dnf remove", 1, "Error: something");
        assert!(uninstall("tree", &r, &mut |_| {}).is_err());
        assert!(!r.ran("pkexec"));
    }

    #[test]
    fn rpm_uninstall_runs_when_alone() {
        let r = FakeRunner::default();
        r.on("rpm -q tree", 0, "tree-1");
        r.on("rpm -e --test tree", 0, "");
        r.on("dnf remove", 0, DRY_ALONE);
        r.on("pkexec", 0, "");
        uninstall("tree", &r, &mut |_| {}).unwrap();
        let lines = r.lines();
        assert!(lines.contains(&"dnf remove --assumeno --no-autoremove tree".to_string()));
        assert_eq!(
            lines.last().unwrap(),
            "pkexec /usr/bin/dnf remove -y --no-autoremove tree"
        );
        // Already gone: nothing to do, nothing run as root.
        let r = FakeRunner::default();
        r.on("rpm -q tree", 1, "package tree is not installed");
        uninstall("tree", &r, &mut |_| {}).unwrap();
        assert!(!r.ran("pkexec"));
        assert!(uninstall("-a", &r, &mut |_| {}).is_err());
    }

    #[test]
    fn pkexec_cancel_and_no_agent_explained() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("tree.rpm");
        std::fs::write(&f, "").unwrap();
        let r = FakeRunner::default();
        r.on("rpm -qp", 0, "tree\n");
        r.on("rpm -q tree", 1, "");
        r.on("pkexec", 126, "");
        assert_eq!(
            install(&f, &r, &mut |_| {}),
            Err("Installing was cancelled".into())
        );
        r.on(
            "pkexec",
            127,
            "Error executing command as another user: No authentication agent found.",
        );
        assert!(
            install(&f, &r, &mut |_| {})
                .unwrap_err()
                .contains("polkit agent")
        );
        r.on(
            "pkexec",
            1,
            "Error: Transaction failed\nProblem: conflicting requests",
        );
        assert_eq!(
            install(&f, &r, &mut |_| {}),
            Err("dnf couldn't do it: Problem: conflicting requests".into())
        );
    }

    #[test]
    fn dry_run_reading() {
        assert!(removes_only(DRY_ALONE, "tree"));
        assert!(!removes_only(DRY_ALONE, "other"));
        assert!(!removes_only(DRY_MORE, "tree"));
        assert!(!removes_only("No packages to remove.", "tree"));
        assert!(!removes_only(
            "Removing:\n tree\nRemoving unused dependencies:\n x\nTransaction Summary:\n Removing: 1 package\n Removing unused dependencies: 1 package\n",
            "tree"
        ));
    }

    #[test]
    fn rpm_qp_on_a_non_package_fails_cleanly() {
        if !super::super::super::apps::in_path("rpm") {
            return;
        }
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("not really.rpm");
        std::fs::write(&f, "hello").unwrap();
        assert_eq!(
            package_name(&f, &SystemRunner),
            Err("That isn't an RPM package".into())
        );
    }
}
