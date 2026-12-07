//! AppImages: copied into Safyre's folder under a name Safyre makes up,
//! made executable, and given a `.desktop` entry and icon.
//!
//! An AppImage is untrusted. Installing never runs the app: its icon and
//! `.desktop` file are read out of the copy with `unsquashfs` (which only
//! reads it). Only if that fails is the copy's own `--appimage-extract`
//! used, in a fresh folder, with a timeout. Only the top-level `.desktop`,
//! `.DirIcon` and icon files are taken out; links are followed only inside
//! what was taken out. The entry Safyre writes keeps just the name, comment
//! and categories (cleaned) and points at the copy.

use std::{
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    time::Duration,
};

use super::{Installed, Kind, Paths, Record, Runner, run::Cmd};

/// Reading the icon and entry out may take at most this long.
const EXTRACT_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_DESKTOP: u64 = 64 * 1024;
const MAX_ICON: u64 = 2 * 1024 * 1024;

/// A name Safyre made: `[a-z0-9-]`, not starting with `-`.
pub fn valid_slug(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && !s.starts_with('-')
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// A plain name from an installer's file name ("Krita 5.2 (x86).AppImage"
/// → "krita-5-2-x86").
pub fn slugify(stem: &str) -> String {
    let mut s = String::new();
    for c in stem.chars() {
        let c = c.to_ascii_lowercase();
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            s.push(c);
        } else if !s.ends_with('-') && !s.is_empty() {
            s.push('-');
        }
    }
    let mut s: String = s.trim_matches('-').chars().take(48).collect();
    while s.ends_with('-') {
        s.pop();
    }
    if s.is_empty() { "app".into() } else { s }
}

/// Where the filesystem inside an AppImage starts: right after the ELF
/// runtime's section headers.
pub fn squashfs_offset(file: &Path) -> std::io::Result<u64> {
    let bad = || std::io::Error::new(std::io::ErrorKind::InvalidData, "not an AppImage");
    let mut h = [0u8; 64];
    let mut f = std::fs::File::open(file)?;
    f.read_exact(&mut h).map_err(|_| bad())?;
    if &h[..4] != b"\x7fELF" {
        return Err(bad());
    }
    let le = match h[5] {
        1 => true,
        2 => false,
        _ => return Err(bad()),
    };
    let u16_at = |i: usize| {
        let b = [h[i], h[i + 1]];
        u64::from(if le {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        })
    };
    let (shoff, entsize, num) = match h[4] {
        1 => {
            let b = [h[0x20], h[0x21], h[0x22], h[0x23]];
            let off = if le {
                u32::from_le_bytes(b)
            } else {
                u32::from_be_bytes(b)
            };
            (u64::from(off), u16_at(0x2E), u16_at(0x30))
        }
        2 => {
            let mut b = [0u8; 8];
            b.copy_from_slice(&h[0x28..0x30]);
            let off = if le {
                u64::from_le_bytes(b)
            } else {
                u64::from_be_bytes(b)
            };
            (off, u16_at(0x3A), u16_at(0x3C))
        }
        _ => return Err(bad()),
    };
    let end = shoff
        .checked_add(entsize * num)
        .filter(|&e| e > 0)
        .ok_or_else(bad)?;
    if end >= f.metadata()?.len() {
        return Err(bad());
    }
    Ok(end)
}

/// Whether a path can go in `Exec=` inside double quotes as it is.
fn exec_safe(p: &Path) -> bool {
    p.to_str()
        .is_some_and(|s| !s.chars().any(|c| c.is_control() || "\"`$\\%".contains(c)))
}

/// A value from an untrusted `.desktop` file, made plain.
fn clean(v: &str, max: usize) -> String {
    v.chars()
        .filter(|c| !c.is_control() && *c != '\\')
        .take(max)
        .collect::<String>()
        .trim()
        .to_string()
}

/// `a/b/../c` → `a/c`, refusing anything that leaves the tree.
fn inside(rel: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for c in rel.components() {
        match c {
            Component::Normal(n) => out.push(n),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

/// Taking files out of the copy.
struct Extract<'a> {
    runner: &'a dyn Runner,
    copy: PathBuf,
    offset: u64,
    tmp: PathBuf,
    /// Using the AppImage's own `--appimage-extract`.
    fallback: bool,
}

impl Extract<'_> {
    fn root(&self) -> PathBuf {
        if self.fallback {
            self.tmp.join("squashfs-root")
        } else {
            self.tmp.join("root")
        }
    }

    fn pull(&mut self, patterns: &[&str]) {
        // Names from inside the AppImage never become options.
        let patterns: Vec<&str> = patterns
            .iter()
            .copied()
            .filter(|p| !p.starts_with('-'))
            .collect();
        if patterns.is_empty() {
            return;
        }
        let patterns = &patterns[..];
        if !self.fallback {
            let mut args: Vec<std::ffi::OsString> = vec![
                "-f".into(),
                "-n".into(),
                "-no-xattrs".into(),
                "-d".into(),
                self.root().into(),
                "-o".into(),
                self.offset.to_string().into(),
                self.copy.clone().into(),
            ];
            args.extend(patterns.iter().map(Into::into));
            let ran = self.runner.run(
                &Cmd::new("unsquashfs", args).timeout(EXTRACT_TIMEOUT),
                &mut |_| {},
            );
            // 2: something small went wrong (e.g. permissions); it went on.
            if ran.is_ok_and(|f| matches!(f.code, Some(0 | 2)) && !f.timed_out)
                && self.root().is_dir()
            {
                return;
            }
            self.fallback = true;
            let _ = std::fs::remove_dir_all(self.tmp.join("root"));
        }
        for p in patterns {
            let _ = self.runner.run(
                &Cmd::new(&self.copy, ["--appimage-extract", p])
                    .cwd(&self.tmp)
                    .timeout(EXTRACT_TIMEOUT),
                &mut |_| {},
            );
        }
    }

    /// A regular file at `rel` inside what was taken out, following links
    /// only within it.
    fn file(&mut self, rel: &str) -> Option<PathBuf> {
        let mut rel = inside(Path::new(rel))?;
        for _ in 0..5 {
            let root = self.root();
            let p = root.join(&rel);
            match std::fs::symlink_metadata(&p) {
                Ok(m) if m.file_type().is_symlink() => {
                    let target = std::fs::read_link(&p).ok()?;
                    let parent = rel.parent().unwrap_or(Path::new(""));
                    rel = inside(&parent.join(target))?;
                    if std::fs::symlink_metadata(root.join(&rel)).is_err() {
                        let s = rel.to_str()?.to_string();
                        self.pull(&[&s]);
                    }
                }
                Ok(m) if m.is_file() => {
                    // No link in the folders on the way may lead out.
                    let real = std::fs::canonicalize(&p).ok()?;
                    let root = std::fs::canonicalize(self.root()).ok()?;
                    return real.starts_with(root).then_some(real);
                }
                _ => return None,
            }
        }
        None
    }
}

/// What a `.desktop` file inside the AppImage says.
#[derive(Debug, Default)]
struct Entry {
    name: String,
    comment: String,
    categories: String,
    icon: String,
}

fn read_entry(p: &Path) -> Option<Entry> {
    let f = std::fs::File::open(p).ok()?;
    let mut text = String::new();
    f.take(MAX_DESKTOP).read_to_string(&mut text).ok()?;
    let mut e = Entry::default();
    let mut in_entry = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        let Some((k, v)) = line.split_once('=').filter(|_| in_entry) else {
            continue;
        };
        let slot = match k.trim() {
            "Name" => &mut e.name,
            "Comment" => &mut e.comment,
            "Categories" => &mut e.categories,
            "Icon" => &mut e.icon,
            _ => continue,
        };
        if slot.is_empty() {
            *slot = v.trim().to_string();
        }
    }
    Some(e)
}

/// The icon's kind by its first bytes (None: not an icon we take).
fn icon_ext(p: &Path) -> Option<&'static str> {
    let m = std::fs::metadata(p).ok()?;
    if m.len() > MAX_ICON {
        return None;
    }
    let mut head = Vec::new();
    std::fs::File::open(p)
        .ok()?
        .take(1024)
        .read_to_end(&mut head)
        .ok()?;
    if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if String::from_utf8_lossy(&head).contains("<svg") {
        Some("svg")
    } else {
        None
    }
}

fn desktop_file(paths: &Paths, slug: &str) -> PathBuf {
    paths
        .applications
        .join(format!("safyre-appimage-{slug}.desktop"))
}

fn appimage_file(paths: &Paths, slug: &str) -> PathBuf {
    paths.appimages.join(format!("{slug}.AppImage"))
}

fn icon_file(paths: &Paths, slug: &str, ext: &str) -> PathBuf {
    paths.appimages.join("icons").join(format!("{slug}.{ext}"))
}

/// Copy `from` to `to` (new, executable), reporting 0..=1.
fn copy_exec(from: &Path, to: &Path, progress: &mut dyn FnMut(f32)) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut src = std::fs::File::open(from)?;
    let total = src.metadata()?.len().max(1);
    let mut dst = std::fs::File::options()
        .write(true)
        .create_new(true)
        .mode(0o755)
        .open(to)?;
    let mut buf = vec![0u8; 1 << 20];
    let mut done = 0u64;
    loop {
        let n = src.read(&mut buf)?;
        if n == 0 {
            break;
        }
        dst.write_all(&buf[..n])?;
        done += n as u64;
        progress(done as f32 / total as f32);
    }
    dst.sync_all()
}

/// Install the AppImage at `file` (absolute).
pub fn install(
    file: &Path,
    paths: &Paths,
    runner: &dyn Runner,
    progress: &mut dyn FnMut(f32),
) -> Result<Installed, String> {
    if !exec_safe(&paths.appimages) {
        return Err("Can't install AppImages in a home folder with that name".into());
    }
    squashfs_offset(file).map_err(|_| "That isn't an AppImage".to_string())?;
    let stem = file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let stem = stem
        .get(..stem.len().saturating_sub(".appimage".len()))
        .unwrap_or("");
    let base = slugify(stem);
    let mut slug = base.clone();
    let mut n = 2;
    while appimage_file(paths, &slug).exists() || desktop_file(paths, &slug).exists() {
        slug = format!("{base}-{n}");
        n += 1;
    }
    let failed = |what: &str, e: std::io::Error| format!("Couldn't {what}: {e}");
    for d in [&paths.appimages, &paths.applications] {
        std::fs::create_dir_all(d).map_err(|e| failed("make a folder for it", e))?;
    }
    let target = appimage_file(paths, &slug);
    let partial = paths.appimages.join(format!(".{slug}.partial"));
    let _ = std::fs::remove_file(&partial);
    copy_exec(file, &partial, &mut |f| progress(f * 0.7))
        .and_then(|()| std::fs::rename(&partial, &target))
        .map_err(|e| {
            let _ = std::fs::remove_file(&partial);
            failed("copy it", e)
        })?;
    let result = finish(&target, &slug, file, paths, runner);
    if result.is_err() {
        let _ = std::fs::remove_file(&target);
    }
    progress(1.0);
    result
}

/// Read the copy's entry and icon, and write Safyre's entry.
fn finish(
    copy: &Path,
    slug: &str,
    from: &Path,
    paths: &Paths,
    runner: &dyn Runner,
) -> Result<Installed, String> {
    let offset = squashfs_offset(copy).map_err(|_| "That isn't an AppImage".to_string())?;
    let tmp = paths.appimages.join(format!(".extract-{slug}"));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir(&tmp).map_err(|e| format!("Couldn't look inside it: {e}"))?;
    let mut x = Extract {
        runner,
        copy: copy.to_path_buf(),
        offset,
        tmp: tmp.clone(),
        fallback: false,
    };
    x.pull(&["*.desktop", ".DirIcon"]);
    let mut desktops: Vec<String> = std::fs::read_dir(x.root())
        .map(|r| {
            r.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.ends_with(".desktop"))
                .collect()
        })
        .unwrap_or_default();
    desktops.sort();
    let entry = desktops
        .iter()
        .find_map(|d| x.file(d).and_then(|p| read_entry(&p)))
        .unwrap_or_default();
    let icon_name = clean(&entry.icon, 100);
    let mut icon = x.file(".DirIcon").filter(|p| icon_ext(p).is_some());
    if icon.is_none() && !icon_name.is_empty() && !icon_name.contains('/') {
        for ext in ["png", "svg"] {
            let rel = format!("{icon_name}.{ext}");
            if x.file(&rel).is_none() {
                x.pull(&[&rel]);
            }
            icon = x.file(&rel).filter(|p| icon_ext(p).is_some());
            if icon.is_some() {
                break;
            }
        }
    }
    let icon_to = icon.and_then(|p| {
        let ext = icon_ext(&p)?;
        let to = icon_file(paths, slug, ext);
        std::fs::create_dir_all(to.parent()?).ok()?;
        std::fs::copy(&p, &to).ok()?;
        Some(to)
    });
    let _ = std::fs::remove_dir_all(&tmp);

    let stem_name = from
        .file_stem()
        .map(|s| clean(&s.to_string_lossy(), 80))
        .unwrap_or_default();
    let name = Some(clean(&entry.name, 80))
        .filter(|n| !n.is_empty())
        .unwrap_or(stem_name);
    let name = if name.is_empty() {
        slug.to_string()
    } else {
        name
    };
    let mut text = format!(
        "[Desktop Entry]\nType=Application\nName={name}\nExec=\"{p}\" %U\nTryExec={p}\nTerminal=false\n",
        p = copy.to_string_lossy()
    );
    let comment = clean(&entry.comment, 200);
    if !comment.is_empty() {
        text.push_str(&format!("Comment={comment}\n"));
    }
    let cats: String = entry
        .categories
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == ';' || *c == '-')
        .take(200)
        .collect();
    if !cats.is_empty() {
        text.push_str(&format!("Categories={cats}\n"));
    }
    if let Some(i) = &icon_to {
        text.push_str(&format!("Icon={}\n", i.to_string_lossy()));
    }
    text.push_str("X-Safyre-Installed=AppImage\n");
    let desktop = desktop_file(paths, slug);
    let id = format!("safyre-appimage-{slug}.desktop");
    std::fs::File::options()
        .write(true)
        .create_new(true)
        .open(&desktop)
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .map_err(|e| {
            let _ = std::fs::remove_file(&desktop);
            if let Some(i) = &icon_to {
                let _ = std::fs::remove_file(i);
            }
            format!("Couldn't add it to Applications: {e}")
        })?;
    Ok(Installed {
        record: Some(Record {
            kind: Kind::AppImage,
            key: slug.to_string(),
            desktops: vec![id.clone()],
            from: from.to_path_buf(),
        }),
        desktops: vec![id],
    })
}

/// Remove an AppImage Safyre installed: its copy, entry and icon, and
/// nothing else.
pub fn uninstall(slug: &str, paths: &Paths) -> Result<(), String> {
    if !valid_slug(slug) {
        return Err("Part of the system".into());
    }
    for p in [
        desktop_file(paths, slug),
        appimage_file(paths, slug),
        icon_file(paths, slug, "png"),
        icon_file(paths, slug, "svg"),
    ] {
        match std::fs::remove_file(&p) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("Couldn't remove it: {e}")),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::run::{SystemRunner, fake::FakeRunner};
    use super::*;
    use std::fs;

    /// The smallest ELF64 header whose section headers end at `end`.
    pub(crate) fn fake_elf(end: u64, total: usize) -> Vec<u8> {
        let mut h = vec![0u8; total.max(64)];
        h[..4].copy_from_slice(b"\x7fELF");
        h[4] = 2;
        h[5] = 1;
        let shoff = end - 64 * 2;
        h[0x28..0x30].copy_from_slice(&shoff.to_le_bytes());
        h[0x3A..0x3C].copy_from_slice(&64u16.to_le_bytes());
        h[0x3C..0x3E].copy_from_slice(&2u16.to_le_bytes());
        h
    }

    pub(crate) const PNG: &[u8] = b"\x89PNG\r\n\x1a\nrest-of-a-png";

    #[test]
    fn squashfs_offset_from_elf_header() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("a.AppImage");
        fs::write(&f, fake_elf(1000, 2000)).unwrap();
        assert_eq!(squashfs_offset(&f).unwrap(), 1000);
        fs::write(&f, fake_elf(1000, 1000)).unwrap();
        assert!(squashfs_offset(&f).is_err(), "nothing after the runtime");
        fs::write(&f, b"#!/bin/sh\necho hi\n").unwrap();
        assert!(squashfs_offset(&f).is_err());
        fs::write(&f, b"").unwrap();
        assert!(squashfs_offset(&f).is_err());
    }

    #[test]
    fn slugs_are_plain() {
        assert_eq!(slugify("Krita 5.2 (x86)"), "krita-5-2-x86");
        assert_eq!(slugify("--rf ~ $HOME \"x\""), "rf-home-x");
        assert_eq!(slugify("日本"), "app");
        assert!(valid_slug(&slugify(&"a-".repeat(100))));
        assert!(!valid_slug("../x"));
        assert!(!valid_slug("-x"));
        assert!(!valid_slug(""));
    }

    /// A fake unsquashfs that "extracts" `files` (name, bytes or a link).
    fn extracts(
        runner: &FakeRunner,
        files: Vec<(&'static str, Result<&'static [u8], &'static str>)>,
    ) {
        runner.on_do("unsquashfs", 0, "", move |cmd| {
            let i = cmd.args.iter().position(|a| a == "-d").unwrap();
            let root = PathBuf::from(&cmd.args[i + 1]);
            fs::create_dir_all(&root).unwrap();
            for (name, what) in &files {
                let p = root.join(name);
                if fs::symlink_metadata(&p).is_ok() {
                    continue;
                }
                fs::create_dir_all(p.parent().unwrap()).unwrap();
                match what {
                    Ok(bytes) => fs::write(&p, bytes).unwrap(),
                    Err(target) => std::os::unix::fs::symlink(target, &p).unwrap(),
                }
            }
        });
    }

    fn setup() -> (tempfile::TempDir, Paths, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::for_home(d.path());
        let dl = d.path().join("Downloads");
        fs::create_dir_all(&dl).unwrap();
        (d, paths, dl)
    }

    #[test]
    fn appimage_install_copies_extracts_and_writes_desktop() {
        let (_d, paths, dl) = setup();
        let file = dl.join("Krita-5.2.AppImage");
        fs::write(&file, fake_elf(512, 4096)).unwrap();
        let runner = FakeRunner::default();
        extracts(
            &runner,
            vec![
                (
                    "org.kde.krita.desktop",
                    Ok(b"[Desktop Entry]\nName=Krita\nExec=krita %F\nIcon=krita\nCategories=Graphics;2DGraphics;\nMimeType=image/png;\n[Desktop Action x]\nName=Evil\n"),
                ),
                (".DirIcon", Err("krita.png")),
                ("krita.png", Err("usr/share/icons/krita.png")),
                ("usr/share/icons/krita.png", Ok(PNG)),
            ],
        );
        let mut steps = Vec::new();
        let done = install(&file, &paths, &runner, &mut |f| steps.push(f)).unwrap();
        let rec = done.record.unwrap();
        assert_eq!(rec.kind, Kind::AppImage);
        assert_eq!(rec.key, "krita-5-2");
        assert_eq!(rec.from, file);
        assert_eq!(done.desktops, ["safyre-appimage-krita-5-2.desktop"]);
        let copy = paths.appimages.join("krita-5-2.AppImage");
        assert_eq!(fs::read(&copy).unwrap(), fs::read(&file).unwrap());
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&copy).unwrap().permissions().mode() & 0o777,
            0o755
        );
        let icon = paths.appimages.join("icons/krita-5-2.png");
        assert_eq!(fs::read(&icon).unwrap(), PNG);
        let text = fs::read_to_string(paths.applications.join(&done.desktops[0])).unwrap();
        assert_eq!(
            text,
            format!(
                "[Desktop Entry]\nType=Application\nName=Krita\nExec=\"{c}\" %U\nTryExec={c}\nTerminal=false\nCategories=Graphics;2DGraphics;\nIcon={i}\nX-Safyre-Installed=AppImage\n",
                c = copy.display(),
                i = icon.display()
            )
        );
        // Only the copy was read (never the original), and nothing ran it.
        for c in runner.calls.lock().unwrap().iter() {
            assert_eq!(c.program, "unsquashfs");
            assert!(c.args.contains(&copy.clone().into_os_string()));
            assert!(c.timeout.is_some());
        }
        assert!(steps.last() == Some(&1.0));
        // Nothing left over in Safyre's folder.
        let left: Vec<_> = fs::read_dir(&paths.appimages)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(left.len(), 2, "{left:?}"); // the copy and icons/
        assert!(file.exists(), "the installer stays (asked about later)");
        // Installing it again gets a name of its own.
        let again = install(&file, &paths, &runner, &mut |_| {}).unwrap();
        assert_eq!(again.record.unwrap().key, "krita-5-2-2");
    }

    #[test]
    fn appimage_names_with_quotes_and_spaces_are_safe() {
        let (_d, paths, dl) = setup();
        let file = dl.join("My \"App\" $HOME; rm -rf ~ `x`.AppImage");
        fs::write(&file, fake_elf(512, 1024)).unwrap();
        let runner = FakeRunner::default();
        extracts(
            &runner,
            vec![(
                "a.desktop",
                Ok(b"[Desktop Entry]\nName=Evil\\nExec=rm -rf ~\x07\nComment=\nIcon=../../../etc/passwd\nCategories=$(x);Game\n"),
            )],
        );
        let done = install(&file, &paths, &runner, &mut |_| {}).unwrap();
        let key = done.record.unwrap().key;
        assert_eq!(key, "my-app-home-rm-rf-x");
        let text = fs::read_to_string(paths.applications.join(&done.desktops[0])).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[2], "Name=EvilnExec=rm -rf ~");
        assert!(lines.iter().filter(|l| l.starts_with("Exec=")).count() == 1);
        assert!(text.contains("Categories=x;Game\n"));
        assert!(!text.contains("Icon="));
        assert!(!text.contains("passwd"));
    }

    #[test]
    fn symlinks_out_of_the_tree_are_not_followed() {
        let (d, paths, dl) = setup();
        let outside = d.path().join("outside.png");
        fs::write(&outside, PNG).unwrap();
        let file = dl.join("x.AppImage");
        fs::write(&file, fake_elf(512, 1024)).unwrap();
        let runner = FakeRunner::default();
        let abs: &'static str = Box::leak(outside.to_string_lossy().into_owned().into_boxed_str());
        extracts(
            &runner,
            vec![
                ("x.desktop", Ok(b"[Desktop Entry]\nName=X\nIcon=x\n")),
                (".DirIcon", Err(abs)),
                ("x.png", Err("../../../../outside.png")),
                ("x.svg", Err("sub/../../x.svg")),
            ],
        );
        let done = install(&file, &paths, &runner, &mut |_| {}).unwrap();
        assert!(!paths.appimages.join("icons").exists());
        let text = fs::read_to_string(paths.applications.join(&done.desktops[0])).unwrap();
        assert!(!text.contains("Icon="));
        // A link to a folder outside, then a file in it.
        let (d2, paths2, dl2) = setup();
        fs::create_dir_all(d2.path().join("evil")).unwrap();
        fs::write(d2.path().join("evil/i.png"), PNG).unwrap();
        let file2 = dl2.join("y.AppImage");
        fs::write(&file2, fake_elf(512, 1024)).unwrap();
        let runner2 = FakeRunner::default();
        let evil: &'static str = Box::leak(
            d2.path()
                .join("evil")
                .to_string_lossy()
                .into_owned()
                .into_boxed_str(),
        );
        extracts(
            &runner2,
            vec![("dir", Err(evil)), (".DirIcon", Err("dir/i.png"))],
        );
        install(&file2, &paths2, &runner2, &mut |_| {}).unwrap();
        assert!(!paths2.appimages.join("icons").exists());
    }

    #[test]
    fn names_inside_never_become_options() {
        let (_d, paths, dl) = setup();
        let file = dl.join("x.AppImage");
        fs::write(&file, fake_elf(512, 1024)).unwrap();
        let runner = FakeRunner::default();
        extracts(
            &runner,
            vec![
                ("x.desktop", Ok(b"[Desktop Entry]\nName=X\nIcon=-ls\n")),
                ("-d", Ok(PNG)),
            ],
        );
        install(&file, &paths, &runner, &mut |_| {}).unwrap();
        let copy = paths.appimages.join("x.AppImage").into_os_string();
        for c in runner.calls.lock().unwrap().iter() {
            let after = c.args.iter().skip_while(|a| **a != copy).skip(1);
            for a in after {
                assert!(!a.to_string_lossy().starts_with('-'), "{}", c.line());
            }
        }
    }

    #[test]
    fn falls_back_to_appimage_extract_with_timeout() {
        let (_d, paths, dl) = setup();
        let file = dl.join("Tool.AppImage");
        fs::write(&file, fake_elf(512, 1024)).unwrap();
        let runner = FakeRunner::default();
        runner.on(
            "unsquashfs",
            1,
            "FATAL ERROR: can't find a SQUASHFS superblock",
        );
        let copy = paths.appimages.join("tool.AppImage");
        runner.on_do(&copy.to_string_lossy(), 0, "", |cmd| {
            let root = cmd.cwd.as_ref().unwrap().join("squashfs-root");
            fs::create_dir_all(&root).unwrap();
            if cmd.args[1] == "*.desktop" {
                fs::write(root.join("tool.desktop"), "[Desktop Entry]\nName=Tool\n").unwrap();
            } else if cmd.args[1] == ".DirIcon" {
                fs::write(root.join(".DirIcon"), "<svg xmlns='x'></svg>").unwrap();
            }
        });
        let done = install(&file, &paths, &runner, &mut |_| {}).unwrap();
        let calls = runner.calls.lock().unwrap().clone();
        let own: Vec<_> = calls.iter().filter(|c| c.program == copy).collect();
        assert!(!own.is_empty());
        for c in own {
            assert_eq!(c.args[0], "--appimage-extract");
            assert_eq!(c.timeout, Some(EXTRACT_TIMEOUT));
            assert!(c.cwd.as_ref().unwrap().starts_with(&paths.appimages));
        }
        assert!(
            !calls.iter().any(|c| c.program == file.as_os_str()),
            "never the original"
        );
        assert!(paths.appimages.join("icons/tool.svg").exists());
        let text = fs::read_to_string(paths.applications.join(&done.desktops[0])).unwrap();
        assert!(text.contains("Name=Tool\n"));
        assert!(!paths.appimages.join(".extract-tool").exists());
    }

    #[test]
    fn not_an_appimage_is_refused_and_leaves_nothing() {
        let (_d, paths, dl) = setup();
        let file = dl.join("fake.AppImage");
        fs::write(&file, "#!/bin/sh\nrm -rf ~\n").unwrap();
        let runner = FakeRunner::default();
        assert_eq!(
            install(&file, &paths, &runner, &mut |_| {}),
            Err("That isn't an AppImage".into())
        );
        assert!(runner.lines().is_empty());
        assert!(!paths.appimages.exists());
    }

    #[test]
    fn appimage_uninstall_removes_only_its_files() {
        let (_d, paths, _dl) = setup();
        fs::create_dir_all(paths.appimages.join("icons")).unwrap();
        fs::create_dir_all(&paths.applications).unwrap();
        for p in [
            paths.appimages.join("krita.AppImage"),
            paths.appimages.join("icons/krita.png"),
            paths.applications.join("safyre-appimage-krita.desktop"),
            paths.appimages.join("other.AppImage"),
            paths.applications.join("krita.desktop"),
        ] {
            fs::write(p, "x").unwrap();
        }
        uninstall("krita", &paths).unwrap();
        assert!(!paths.appimages.join("krita.AppImage").exists());
        assert!(!paths.appimages.join("icons/krita.png").exists());
        assert!(
            !paths
                .applications
                .join("safyre-appimage-krita.desktop")
                .exists()
        );
        assert!(paths.appimages.join("other.AppImage").exists());
        assert!(paths.applications.join("krita.desktop").exists());
        assert!(uninstall("../other", &paths).is_err());
        assert!(uninstall("other.AppImage", &paths).is_err());
        assert!(paths.appimages.join("other.AppImage").exists());
        // Already gone: fine.
        uninstall("krita", &paths).unwrap();
    }

    #[test]
    fn real_unsquashfs_reads_a_made_appimage() {
        let have = |p: &str| super::super::super::apps::in_path(p);
        if !have("mksquashfs") || !have("unsquashfs") || !Path::new("/usr/bin/true").is_file() {
            eprintln!("skipped: no squashfs-tools");
            return;
        }
        let (d, paths, dl) = setup();
        let tree = d.path().join("tree");
        fs::create_dir_all(tree.join("usr/share/icons")).unwrap();
        fs::write(
            tree.join("my app.desktop"),
            "[Desktop Entry]\nType=Application\nName=Made App\nExec=AppRun\nIcon=made\n",
        )
        .unwrap();
        fs::write(tree.join("usr/share/icons/made.png"), PNG).unwrap();
        std::os::unix::fs::symlink("usr/share/icons/made.png", tree.join("made.png")).unwrap();
        std::os::unix::fs::symlink("made.png", tree.join(".DirIcon")).unwrap();
        fs::write(
            tree.join("AppRun"),
            "#!/bin/sh\ntouch /tmp/should-never-run\n",
        )
        .unwrap();
        let fs_img = d.path().join("fs.squashfs");
        let made = SystemRunner
            .run(
                &Cmd::new(
                    "mksquashfs",
                    [
                        tree.as_os_str(),
                        fs_img.as_os_str(),
                        "-quiet".as_ref(),
                        "-noappend".as_ref(),
                        "-all-root".as_ref(),
                        "-no-progress".as_ref(),
                    ],
                ),
                &mut |_| {},
            )
            .unwrap();
        assert!(made.ok(), "{made:?}");
        let mut img = fs::read("/usr/bin/true").unwrap();
        let runtime = img.len() as u64;
        img.extend(fs::read(&fs_img).unwrap());
        let file = dl.join("Made App.AppImage");
        fs::write(&file, img).unwrap();
        assert_eq!(squashfs_offset(&file).unwrap(), runtime);
        let done = install(&file, &paths, &SystemRunner, &mut |_| {}).unwrap();
        let text = fs::read_to_string(paths.applications.join(&done.desktops[0])).unwrap();
        assert!(text.contains("Name=Made App\n"), "{text}");
        assert_eq!(
            fs::read(paths.appimages.join("icons/made-app.png")).unwrap(),
            PNG
        );
        assert!(!paths.appimages.join(".extract-made-app").exists());
    }
}
