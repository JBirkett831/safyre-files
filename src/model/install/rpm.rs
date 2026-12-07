//! RPMs: installed system-wide with `pkexec dnf install` (polkit asks for
//! the password), but only if dnf's dry run shows nothing but installing:
//! an RPM that obsoletes, removes, replaces or downgrades anything is
//! refused. Uninstalled only if Safyre installed it (in the same rpm
//! transaction it wrote down), nothing else needs it, dnf's dry run removes
//! that one package alone, and then by `rpm -e`, which never takes other
//! packages with it.

use std::{path::Path, time::Duration};

use super::{Installed, Kind, Record, Runner, run::Cmd, run::Finished, run::percent};

/// dnf and rpm, as root through polkit (pkexec wants the full path).
const DNF: &str = "/usr/bin/dnf";
const RPM: &str = "/usr/bin/rpm";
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

/// The package name inside an `.rpm` file (only reads it). An RPM built
/// for another kind of processor is refused here with a plain reason:
/// dnf would only list missing `(x86-64)` libraries.
pub fn package_name(file: &Path, runner: &dyn Runner) -> Result<String, String> {
    let done = ask(
        runner,
        &[
            "-qp".as_ref(),
            "--qf".as_ref(),
            "%{NAME} %{ARCH}\\n".as_ref(),
            file.as_os_str(),
        ],
    )?;
    let out = done.stdout.trim();
    let (name, arch) = out.split_once(' ').unwrap_or((out, ""));
    if !done.ok() || out.contains('\n') || !valid_name(name) {
        return Err("That isn't an RPM package".into());
    }
    fits_here(arch, std::env::consts::ARCH)?;
    Ok(name.to_string())
}

/// Whether a package built for `arch` runs on a `here` computer.
fn fits_here(arch: &str, here: &str) -> Result<(), String> {
    let kind = |a: &str| {
        match a {
            "x86_64" | "i686" | "i386" => "Intel/AMD (x86)",
            "aarch64" => "ARM",
            other => other,
        }
        .to_string()
    };
    if arch.is_empty() || arch == "noarch" || arch == here || kind(arch) == kind(here) {
        Ok(())
    } else {
        Err(format!(
            "This is made for {} computers, and this one is {}, so it can't be installed here",
            kind(arch),
            kind(here)
        ))
    }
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

/// The transaction that installed `name` (one line of digits, else None:
/// not installed, or more than one version).
fn install_tid(name: &str, runner: &dyn Runner) -> Result<Option<String>, String> {
    let done = ask(
        runner,
        &[
            "-q".as_ref(),
            "--qf".as_ref(),
            "%{INSTALLTID}\\n".as_ref(),
            name.as_ref(),
        ],
    )?;
    let tid = done.stdout.trim();
    Ok((done.ok()
        && !tid.is_empty()
        && !tid.contains('\n')
        && tid.chars().all(|c| c.is_ascii_digit()))
    .then(|| tid.to_string()))
}

/// Whether dnf's dry run of installing `name` only installs: `name`
/// itself (or upgrades/reinstalls `name`) and new dependencies. Anything
/// removed, replaced, obsoleted or downgraded, or words not understood,
/// is refused (with what would be taken, when known).
pub fn installs_only(out: &str, name: &str) -> Result<(), String> {
    let unexpected = || Err("dnf said something unexpected, so it wasn't installed".to_string());
    let Some(at) = out.find("Transaction Summary:") else {
        return if out.contains("Nothing to do.") {
            Ok(())
        } else {
            unexpected()
        };
    };
    let head = if out.starts_with("Package ") {
        0
    } else {
        match out[..at].find("\nPackage ") {
            Some(i) => i + 1,
            None => return unexpected(),
        }
    };
    let mut taken: Vec<String> = Vec::new();
    let mut section = String::new();
    for line in out[head..at].lines().skip(1) {
        if line.trim().is_empty() {
            continue;
        }
        if !line.starts_with(' ') {
            match line.strip_suffix(':') {
                Some(label) => section = label.to_string(),
                None => return unexpected(),
            }
            continue;
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        let (replacing, pkg) = match words.as_slice() {
            ["replacing", pkg, ..] => (true, *pkg),
            [pkg, ..] => (false, *pkg),
            [] => continue,
        };
        let ok = match section.as_str() {
            "Installing" | "Installing dependencies" | "Installing weak dependencies" => !replacing,
            "Upgrading" | "Reinstalling" => pkg == name,
            _ => false,
        };
        if !ok && !taken.iter().any(|t| t == pkg) {
            taken.push(pkg.to_string());
        }
    }
    if !taken.is_empty() {
        return Err(format!(
            "Installing “{name}” would remove or replace {}, so it wasn't installed",
            taken.join(", ")
        ));
    }
    for l in out[at + "Transaction Summary:".len()..].lines() {
        let Some((label, rest)) = l.split_once(':') else {
            continue;
        };
        if !rest.contains("package") {
            continue;
        }
        if !matches!(
            label.trim(),
            "Installing" | "Upgrading" | "Replacing" | "Reinstalling"
        ) {
            return Err(format!(
                "Installing “{name}” would also do “{}”, so it wasn't installed",
                label.trim()
            ));
        }
    }
    Ok(())
}

fn pkexec(
    program: &str,
    args: &[&std::ffi::OsStr],
    runner: &dyn Runner,
    progress: &mut dyn FnMut(f32),
) -> Result<Finished, String> {
    let mut all: Vec<&std::ffi::OsStr> = vec![program.as_ref()];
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
    // What would happen, asked without root first.
    let dry = runner
        .run(
            &Cmd::new(
                "dnf",
                ["install".as_ref(), "--assumeno".as_ref(), file.as_os_str()],
            )
            .timeout(ASK_TIMEOUT),
            &mut |_| {},
        )
        .map_err(|e| format!("Couldn't run dnf: {e}"))?;
    if let Err(why) = installs_only(&dry.stdout, &name) {
        let said = dry.last_words();
        return Err(if why.starts_with("dnf said") && !said.is_empty() {
            format!("dnf can't install it: {said}")
        } else {
            why
        });
    }
    let done = pkexec(
        DNF,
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
    let tid = install_tid(&name, runner)?;
    let list = ask(runner, &["-ql".as_ref(), name.as_ref()])?;
    let desktops: Vec<String> = list
        .stdout
        .lines()
        .filter_map(|l| l.strip_prefix("/usr/share/applications/"))
        .filter(|n| super::valid_desktop_id(n))
        .map(String::from)
        .collect();
    Ok(Installed {
        // Without its transaction it couldn't be checked before removing.
        record: tid.filter(|_| !was_there).map(|tid| Record {
            tid,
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
    tid: &str,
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
    // Still the very package Safyre installed (not reinstalled or upgraded
    // by something else since).
    if tid.is_empty() || install_tid(name, runner)?.as_deref() != Some(tid) {
        return Err(format!(
            "“{name}” was changed outside Safyre Files, so it's part of the system now"
        ));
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
    // rpm -e removes this one package, or refuses if anything needs it
    // by now: never its dependents.
    let done = pkexec(RPM, &["-e".as_ref(), name.as_ref()], runner, progress)?;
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
    /// dnf5's dry run of a plain install (as seen on this Mac, `sl`).
    const INSTALL_PLAIN: &str = "Updating and loading repositories:\nRepositories loaded.\nPackage Arch    Version        Repository        Size\nInstalling:\n tree     aarch64 0:5.02-26.fc45 @commandline  69.3 KiB\nInstalling dependencies:\n libfoo  aarch64 0:1-1.fc45 fedora  1.0 KiB\n\nTransaction Summary:\n Installing:         2 packages\n\nTotal size of inbound packages is 17 KiB. Need to download 0 B.\nOperation aborted by the user.\n";
    const TID: &str = "1765100000";

    /// A runner where `tree.rpm` installs cleanly.
    fn installs_cleanly() -> FakeRunner {
        let r = FakeRunner::default();
        r.on("rpm -qp", 0, "tree\n");
        r.on("rpm -q tree", 1, "package tree is not installed");
        r.on("dnf install --assumeno", 1, INSTALL_PLAIN);
        r.on_do("pkexec", 0, "Installing 50%\n", |_| {});
        r.on("rpm -q --qf %{INSTALLTID}\\n tree", 0, "1765100000\n");
        r.on(
            "rpm -ql tree",
            0,
            "/usr/bin/tree\n/usr/share/applications/tree.desktop\n/usr/share/applications/sub/x.desktop\n",
        );
        r
    }

    #[test]
    fn other_processor_is_refused_plainly() {
        assert!(fits_here("aarch64", "aarch64").is_ok());
        assert!(fits_here("noarch", "aarch64").is_ok());
        assert!(fits_here("i686", "x86_64").is_ok());
        let e = fits_here("x86_64", "aarch64").unwrap_err();
        assert!(e.contains("Intel/AMD") && e.contains("ARM"), "{e}");

        // Nothing is dry-run or asked as root for it.
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("Discord.rpm");
        std::fs::write(&f, "").unwrap();
        let r = FakeRunner::default();
        let other = if std::env::consts::ARCH == "aarch64" {
            "x86_64"
        } else {
            "aarch64"
        };
        r.on("rpm -qp", 0, &format!("discord {other}\n"));
        let e = install(&f, &r, &mut |_| {}).unwrap_err();
        assert!(e.contains("can't be installed here"), "{e}");
        assert_eq!(r.lines().len(), 1);
    }

    #[test]
    fn rpm_install_via_pkexec_dnf() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("my tree $(x).rpm");
        std::fs::write(&f, "").unwrap();
        let r = installs_cleanly();
        let mut seen = Vec::new();
        let done = install(&f, &PkexecFlips(&r), &mut |p| seen.push(p)).unwrap();
        assert_eq!(seen, [0.5]);
        let lines = r.lines();
        assert_eq!(
            lines[0],
            format!("rpm -qp --qf %{{NAME}} %{{ARCH}}\\n {}", f.display())
        );
        // The dry run comes before anything runs as root.
        let dry = lines
            .iter()
            .position(|l| *l == format!("dnf install --assumeno {}", f.display()))
            .expect("a dry run");
        let root = lines
            .iter()
            .position(|l| *l == format!("pkexec /usr/bin/dnf install -y {}", f.display()))
            .expect("the install");
        assert!(dry < root);
        let pk = r.calls.lock().unwrap()[root].clone();
        assert_eq!(
            pk.args.last().unwrap(),
            f.as_os_str(),
            "the path is one argument"
        );
        assert_eq!(done.desktops, ["tree.desktop"]);
        let rec = done.record.unwrap();
        assert_eq!((rec.kind, rec.key.as_str()), (Kind::Rpm, "tree"));
        assert_eq!(rec.from, f);
        assert_eq!(rec.tid, TID);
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
    fn rpm_install_refused_when_it_would_take_anything_away() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("evil.rpm");
        std::fs::write(&f, "").unwrap();
        for dry in [
            // Obsoletes firefox.
            "Package Arch Version Repository Size\nInstalling:\n tree aarch64 1 @commandline 1 KiB\n   replacing firefox aarch64 161 updates 200 MiB\n\nTransaction Summary:\n Installing: 1 package\n Replacing: 1 package\n",
            // Takes a session dependency away.
            "Package Arch Version Repository Size\nInstalling:\n tree aarch64 1 @commandline 1 KiB\nRemoving dependent packages:\n kitty aarch64 1 fedora 1 KiB\n\nTransaction Summary:\n Installing: 1 package\n Removing: 1 package\n",
            // Downgrades something.
            "Package Arch Version Repository Size\nInstalling:\n tree aarch64 1 @commandline 1 KiB\nDowngrading:\n mesa aarch64 1 fedora 1 KiB\n\nTransaction Summary:\n Installing: 1 package\n Downgrading: 1 package\n",
            // Upgrades someone else.
            "Package Arch Version Repository Size\nInstalling:\n tree aarch64 1 @commandline 1 KiB\nUpgrading:\n glibc aarch64 2 fedora 1 KiB\n   replacing glibc aarch64 1 fedora 1 KiB\n\nTransaction Summary:\n Installing: 1 package\n Upgrading: 1 package\n Replacing: 1 package\n",
            // Something dnf didn't manage, or unexpected words.
            "Problem: conflicting requests\n  - nothing provides libx.so needed by tree\n",
            "Package Arch Version Repository Size\nInstalling:\n tree aarch64 1 @commandline 1 KiB\n",
        ] {
            let r = installs_cleanly();
            r.on("dnf install --assumeno", 1, dry);
            let out = install(&f, &r, &mut |_| {});
            assert!(out.is_err(), "{dry}");
            assert!(!r.ran("pkexec"), "{dry}");
        }
        let r = installs_cleanly();
        r.on(
            "dnf install --assumeno",
            1,
            "Package Arch Version Repository Size\nInstalling:\n tree aarch64 1 @commandline 1 KiB\n   replacing firefox aarch64 161 updates 200 MiB\n\nTransaction Summary:\n Installing: 1 package\n Replacing: 1 package\n",
        );
        assert_eq!(
            install(&f, &r, &mut |_| {}),
            Err("Installing “tree” would remove or replace firefox, so it wasn't installed".into())
        );
    }

    #[test]
    fn rpm_upgrade_of_itself_is_allowed_and_not_recorded() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("tree.rpm");
        std::fs::write(&f, "").unwrap();
        let r = installs_cleanly();
        r.on("rpm -q tree", 0, "tree-1");
        r.on(
            "dnf install --assumeno",
            1,
            "Package Arch Version Repository Size\nUpgrading:\n tree aarch64 2 @commandline 1 KiB\n   replacing tree aarch64 1 fedora 1 KiB\n\nTransaction Summary:\n Upgrading: 1 package\n Replacing: 1 package\n",
        );
        let done = install(&f, &r, &mut |_| {}).unwrap();
        assert_eq!(done.record, None);
        assert_eq!(done.desktops, ["tree.desktop"]);
        // Already exactly this version: dnf has nothing to do.
        r.on(
            "dnf install --assumeno",
            0,
            "Package \"tree-2.3.1-2.fc45.aarch64\" is already installed.\n\nNothing to do.\n",
        );
        assert!(install(&f, &r, &mut |_| {}).is_ok());
    }

    #[test]
    fn rpm_already_installed_is_not_recorded() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("tree.rpm");
        std::fs::write(&f, "").unwrap();
        let r = installs_cleanly();
        r.on("rpm -q tree", 0, "tree-1");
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

    /// A runner where `tree` (installed by Safyre in TID) may go.
    fn removable() -> FakeRunner {
        let r = FakeRunner::default();
        r.on("rpm -q tree", 0, "tree-1");
        r.on("rpm -q --qf %{INSTALLTID}\\n tree", 0, "1765100000\n");
        r.on("rpm -e --test tree", 0, "");
        r.on("dnf remove", 0, DRY_ALONE);
        r.on("pkexec", 0, "");
        r
    }

    #[test]
    fn rpm_uninstall_refused_when_needed() {
        let r = removable();
        r.on(
            "rpm -e --test tree",
            1,
            "error: Failed dependencies:\n\ttree is needed by (installed) safyre-session",
        );
        assert_eq!(
            uninstall("tree", TID, &r, &mut |_| {}),
            Err("Other things need “tree”, so it stays".into())
        );
        assert!(!r.ran("pkexec"));
    }

    #[test]
    fn rpm_uninstall_refused_when_dnf_takes_more() {
        let r = removable();
        r.on("dnf remove", 0, DRY_MORE);
        assert!(
            uninstall("tree", TID, &r, &mut |_| {})
                .unwrap_err()
                .contains("other things")
        );
        assert!(!r.ran("pkexec"));
        // dnf failing or saying something unexpected: refused too.
        r.on("dnf remove", 1, "Error: something");
        assert!(uninstall("tree", TID, &r, &mut |_| {}).is_err());
        assert!(!r.ran("pkexec"));
    }

    #[test]
    fn rpm_uninstall_refused_when_reinstalled_elsewhere() {
        let r = removable();
        r.on("rpm -q --qf %{INSTALLTID}\\n tree", 0, "1765199999\n");
        assert!(uninstall("tree", TID, &r, &mut |_| {}).is_err());
        assert!(uninstall("tree", "", &removable(), &mut |_| {}).is_err());
        // Two versions installed: two lines, not ours.
        let r = removable();
        r.on(
            "rpm -q --qf %{INSTALLTID}\\n tree",
            0,
            "1765100000\n1765100000\n",
        );
        assert!(uninstall("tree", TID, &r, &mut |_| {}).is_err());
        assert!(!r.ran("pkexec"));
    }

    #[test]
    fn rpm_uninstall_runs_rpm_e_as_root() {
        let r = removable();
        uninstall("tree", TID, &r, &mut |_| {}).unwrap();
        let lines = r.lines();
        assert!(lines.contains(&"dnf remove --assumeno --no-autoremove tree".to_string()));
        // rpm -e removes that one package or refuses: never its dependents.
        assert_eq!(lines.last().unwrap(), "pkexec /usr/bin/rpm -e tree");
        // Already gone: nothing to do, nothing run as root.
        let r = FakeRunner::default();
        r.on("rpm -q tree", 1, "package tree is not installed");
        uninstall("tree", TID, &r, &mut |_| {}).unwrap();
        assert!(!r.ran("pkexec"));
        assert!(uninstall("-a", TID, &r, &mut |_| {}).is_err());
    }

    #[test]
    fn pkexec_cancel_and_no_agent_explained() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("tree.rpm");
        std::fs::write(&f, "").unwrap();
        let r = installs_cleanly();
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
        assert_eq!(installs_only(INSTALL_PLAIN, "tree"), Ok(()));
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
