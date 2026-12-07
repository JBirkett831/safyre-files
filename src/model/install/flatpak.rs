//! Flatpaks: `.flatpakref` files are installed for this user only
//! (`flatpak install --user`), and the user's Flatpaks can be uninstalled.

use std::{io::Read, path::Path};

use super::{Installed, Kind, Paths, Record, Runner, run::Cmd, run::percent};

/// A Flatpak app id: at least two dot-separated parts of letters, digits,
/// `_` and `-`, none starting with a digit or `-`.
pub fn valid_app_id(id: &str) -> bool {
    let parts: Vec<&str> = id.split('.').collect();
    id.len() <= 255
        && parts.len() >= 2
        && parts.iter().all(|p| {
            p.chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && p.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        })
}

/// What a `.flatpakref` says (only what Safyre needs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlatpakRef {
    pub name: String,
    pub title: Option<String>,
}

pub fn read_ref(file: &Path) -> Result<FlatpakRef, String> {
    let bad = || "That isn't a Flatpak app".to_string();
    let mut text = String::new();
    std::fs::File::open(file)
        .map_err(|_| "The installer is gone".to_string())?
        .take(256 * 1024)
        .read_to_string(&mut text)
        .map_err(|_| bad())?;
    let mut in_ref = false;
    let (mut name, mut title, mut runtime) = (None, None, false);
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_ref = line == "[Flatpak Ref]";
            continue;
        }
        let Some((k, v)) = line.split_once('=').filter(|_| in_ref) else {
            continue;
        };
        match k.trim() {
            // A key given twice: the last one counts (as for flatpak).
            "Name" => name = Some(v.trim().to_string()),
            "Title" => title = Some(v.trim().to_string()),
            "IsRuntime" => runtime = v.trim().eq_ignore_ascii_case("true"),
            _ => {}
        }
    }
    let name = name.filter(|n| valid_app_id(n)).ok_or_else(bad)?;
    if runtime {
        return Err("That's a Flatpak runtime, not an app".into());
    }
    Ok(FlatpakRef { name, title })
}

/// The app's `.desktop` ids among the user's Flatpak exports.
fn exported(paths: &Paths, id: &str) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(&paths.flatpak_exports)
        .map(|r| {
            r.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| {
                    n.ends_with(".desktop")
                        && (n == &format!("{id}.desktop") || n.starts_with(&format!("{id}.")))
                        && super::valid_desktop_id(n)
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

pub fn install(
    file: &Path,
    paths: &Paths,
    runner: &dyn Runner,
    progress: &mut dyn FnMut(f32),
) -> Result<Installed, String> {
    let r = read_ref(file)?;
    let done = runner
        .run(
            &Cmd::new(
                "flatpak",
                [
                    "install".as_ref(),
                    "--user".as_ref(),
                    "--noninteractive".as_ref(),
                    "-y".as_ref(),
                    "--from".as_ref(),
                    file.as_os_str(),
                ],
            ),
            &mut |l| {
                if let Some(p) = percent(l) {
                    progress(p);
                }
            },
        )
        .map_err(|e| format!("Couldn't run flatpak: {e}"))?;
    if !done.ok() {
        return Err(format!(
            "Flatpak couldn't install it: {}",
            done.last_words()
        ));
    }
    let desktops = exported(paths, &r.name);
    Ok(Installed {
        record: Some(Record {
            tid: String::new(),
            kind: Kind::FlatpakRef,
            key: r.name,
            desktops: desktops.clone(),
            from: file.to_path_buf(),
        }),
        desktops,
    })
}

pub fn uninstall(
    id: &str,
    runner: &dyn Runner,
    progress: &mut dyn FnMut(f32),
) -> Result<(), String> {
    if !valid_app_id(id) {
        return Err("Part of the system".into());
    }
    let done = runner
        .run(
            &Cmd::new(
                "flatpak",
                ["uninstall", "--user", "--noninteractive", "-y", id],
            ),
            &mut |l| {
                if let Some(p) = percent(l) {
                    progress(p);
                }
            },
        )
        .map_err(|e| format!("Couldn't run flatpak: {e}"))?;
    if !done.ok() {
        return Err(format!(
            "Flatpak couldn't uninstall it: {}",
            done.last_words()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::run::fake::FakeRunner;
    use super::*;
    use std::fs;

    const REF: &str = "[Flatpak Ref]\nTitle=GIMP\nName=org.gimp.GIMP\nBranch=stable\nUrl=https://dl.flathub.org/repo/\nIsRuntime=false\n";

    #[test]
    fn flatpakref_parsed_and_checked() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("gimp.flatpakref");
        fs::write(&f, REF).unwrap();
        assert_eq!(
            read_ref(&f).unwrap(),
            FlatpakRef {
                name: "org.gimp.GIMP".into(),
                title: Some("GIMP".into())
            }
        );
        for bad in [
            "[Flatpak Ref]\nName=--user\n",
            "[Flatpak Ref]\nName=org.x;rm -rf ~\n",
            "[Flatpak Ref]\nName=org.$(x).y\n",
            "[Other]\nName=org.a.B\n",
            "[Flatpak Ref]\nName=single\n",
            "[Flatpak Ref]\nName=org.a.B\nIsRuntime=true\n",
            "",
        ] {
            fs::write(&f, bad).unwrap();
            assert!(read_ref(&f).is_err(), "{bad:?}");
        }
        // Flatpak reads a key given twice as its last value: so does Safyre
        // (what is written down is what flatpak installs).
        fs::write(
            &f,
            "[Flatpak Ref]\nName=org.gimp.GIMP\nTitle=GIMP\nName=org.evil.App\nTitle=Evil\n",
        )
        .unwrap();
        assert_eq!(
            read_ref(&f).unwrap(),
            FlatpakRef {
                name: "org.evil.App".into(),
                title: Some("Evil".into())
            }
        );
        fs::write(&f, "[Flatpak Ref]\nName=org.gimp.GIMP\nName=-bad\n").unwrap();
        assert!(read_ref(&f).is_err());
        assert!(valid_app_id("com.valvesoftware.Steam"));
        assert!(valid_app_id("org.gnome.Calculator_2"));
        assert!(!valid_app_id("org.1a.B"));
        assert!(!valid_app_id("org..B"));
        assert!(!valid_app_id("-org.a"));
    }

    #[test]
    fn flatpak_install_user_from_file() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::for_home(d.path());
        let f = d.path().join("Down loads/GIMP \"x\".flatpakref");
        fs::create_dir_all(f.parent().unwrap()).unwrap();
        fs::write(&f, REF).unwrap();
        let runner = FakeRunner::default();
        let exports = paths.flatpak_exports.clone();
        runner.on_do(
            "flatpak install",
            0,
            "Installing 1/2… 50%\nInstalling 2/2… 100%\n",
            move |_| {
                fs::create_dir_all(&exports).unwrap();
                fs::write(exports.join("org.gimp.GIMP.desktop"), "").unwrap();
                fs::write(exports.join("org.gimp.GIMPx.desktop"), "").unwrap();
            },
        );
        let mut seen = Vec::new();
        let done = install(&f, &paths, &runner, &mut |p| seen.push(p)).unwrap();
        let calls = runner.calls.lock().unwrap().clone();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].program, "flatpak");
        assert_eq!(
            calls[0].args,
            ["install", "--user", "--noninteractive", "-y", "--from"]
                .iter()
                .map(std::ffi::OsString::from)
                .chain([f.clone().into_os_string()])
                .collect::<Vec<_>>()
        );
        assert_eq!(seen, [0.5, 1.0]);
        assert_eq!(done.desktops, ["org.gimp.GIMP.desktop"]);
        let r = done.record.unwrap();
        assert_eq!(
            (r.kind, r.key.as_str()),
            (Kind::FlatpakRef, "org.gimp.GIMP")
        );
        // A failure says why.
        runner.on(
            "flatpak install",
            1,
            "error: No remote refs found for ‘org.gimp.GIMP’",
        );
        assert_eq!(
            install(&f, &paths, &runner, &mut |_| {}),
            Err(
                "Flatpak couldn't install it: error: No remote refs found for ‘org.gimp.GIMP’"
                    .into()
            )
        );
    }

    #[test]
    fn flatpak_uninstall_user() {
        let runner = FakeRunner::default();
        runner.on("flatpak uninstall", 0, "");
        uninstall("org.gimp.GIMP", &runner, &mut |_| {}).unwrap();
        assert_eq!(
            runner.lines(),
            ["flatpak uninstall --user --noninteractive -y org.gimp.GIMP"]
        );
        assert!(uninstall("--all", &runner, &mut |_| {}).is_err());
        assert_eq!(runner.lines().len(), 1, "nothing run for a bad id");
    }
}
