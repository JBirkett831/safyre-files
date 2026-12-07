//! Moving and copying things without ever replacing what is already there.
//!
//! Within one filesystem a move is a rename that refuses to replace. Across
//! filesystems it is a copy into a hidden partial next to the target, a
//! rename of the finished copy into place, then removing the original: if
//! anything fails before the end, the original is still whole and the
//! partial is cleaned up.

use std::{
    ffi::{OsStr, OsString},
    fs, io,
    path::{Path, PathBuf},
};

use super::trash::Trash;

/// Rename `from` to `to`, failing with `AlreadyExists` if `to` exists
/// (plain `rename(2)` would silently replace a file or an empty folder).
pub fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    use rustix::{
        fs::{CWD, RenameFlags, renameat_with},
        io::Errno,
    };
    match renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE) {
        Ok(()) => Ok(()),
        // The filesystem can't refuse for us: look first.
        Err(e) if e == Errno::NOSYS || (e == Errno::INVAL && !is_inside_rename(from, to)) => {
            rename_checked(from, to)
        }
        Err(e) => Err(e.into()),
    }
}

/// Without RENAME_NOREPLACE: claim `to` first in a way that fails if it
/// exists — a hard link for files and links, an empty folder (renamed over)
/// for folders — so nothing there is ever replaced.
pub(crate) fn rename_checked(from: &Path, to: &Path) -> io::Result<()> {
    if fs::symlink_metadata(from)?.is_dir() {
        fs::create_dir(to)?;
        fs::rename(from, to).inspect_err(|_| {
            let _ = fs::remove_dir(to);
        })
    } else {
        fs::hard_link(from, to)?;
        fs::remove_file(from).inspect_err(|_| {
            let _ = fs::remove_file(to);
        })
    }
}

/// `rename(2)` also says EINVAL for a folder into its own child.
fn is_inside_rename(from: &Path, to: &Path) -> bool {
    to.parent().is_some_and(|dir| inside(dir, from))
}

fn is_cross_device(e: &io::Error) -> bool {
    e.raw_os_error() == Some(rustix::io::Errno::XDEV.raw_os_error())
}

/// Asks a running job to stop at the next chunk (the window is closing).
#[derive(Debug, Clone, Default)]
pub struct Stop(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl Stop {
    pub fn set(&self) {
        self.0.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn is_set(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn check(&self) -> io::Result<()> {
        if self.is_set() {
            Err(io::Error::new(io::ErrorKind::Interrupted, "stopped"))
        } else {
            Ok(())
        }
    }
}

impl PartialEq for Stop {
    fn eq(&self, _: &Stop) -> bool {
        true
    }
}

/// What a copy took from the original: each entry as it was when copied,
/// folders before what is in them.
type Copied = Vec<(PathBuf, fs::Metadata)>;

/// Move `from` to `to` (which must not exist). Across filesystems, or with
/// `force_copy`, copy, then remove from the original only what was copied
/// and hasn't changed since; `progress` gets bytes copied.
pub fn move_to(
    from: &Path,
    to: &Path,
    force_copy: bool,
    stop: &Stop,
    progress: &mut dyn FnMut(u64),
) -> io::Result<()> {
    stop.check()?;
    if !force_copy {
        match rename_noreplace(from, to) {
            Err(e) if is_cross_device(&e) => {}
            r => return r,
        }
    }
    let copied = copy_into(from, to, stop, progress)?;
    // The copy must be on disk before the original goes.
    if let Some(dir) = to.parent()
        && let Ok(f) = fs::File::open(dir)
    {
        rustix::fs::syncfs(&f)?;
    }
    remove_copied(&copied)
}

/// Remove what `copied` lists, children first: files only if unchanged
/// since they were copied, folders only if empty. Anything else stays.
fn remove_copied(copied: &Copied) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let mut kept = 0;
    for (p, was) in copied.iter().rev() {
        let now = match fs::symlink_metadata(p) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => {
                kept += 1;
                continue;
            }
        };
        let gone = if was.is_dir() {
            now.is_dir() && fs::remove_dir(p).is_ok()
        } else {
            let same = now.file_type() == was.file_type()
                && now.ino() == was.ino()
                && now.len() == was.len()
                && now.mtime() == was.mtime()
                && now.mtime_nsec() == was.mtime_nsec();
            same && fs::remove_file(p).is_ok()
        };
        if !gone {
            kept += 1;
        }
    }
    if kept > 0 {
        return Err(io::Error::other(format!(
            "copied it, but kept {kept} thing{} in the original that changed while copying or couldn't be removed",
            if kept == 1 { "" } else { "s" }
        )));
    }
    Ok(())
}

/// Copy `from` (a file, folder or link; links are copied as links) to `to`,
/// which must not exist. Built under a hidden partial name, renamed into
/// place when complete; the partial is removed if anything fails.
pub fn copy_to(
    from: &Path,
    to: &Path,
    stop: &Stop,
    progress: &mut dyn FnMut(u64),
) -> io::Result<()> {
    copy_into(from, to, stop, progress).map(|_| ())
}

fn copy_into(
    from: &Path,
    to: &Path,
    stop: &Stop,
    progress: &mut dyn FnMut(u64),
) -> io::Result<Copied> {
    use std::os::unix::fs::MetadataExt;
    if fs::symlink_metadata(to).is_ok() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    let dev = fs::symlink_metadata(from)?.dev();
    let partial = partial_name(to);
    let mut created = false;
    let mut copied = Vec::new();
    let r = copy_tree(
        from,
        &partial,
        dev,
        stop,
        progress,
        &mut created,
        &mut copied,
    )
    .and_then(|()| rename_noreplace(&partial, to));
    if r.is_err() && created {
        let _ = remove_ours(&partial);
    }
    r.map(|()| copied)
}

/// Partial copies are called this, plus a number.
pub const PARTIAL: &str = ".safyre-partial-";

/// A short hidden name next to `to` that doesn't exist yet.
fn partial_name(to: &Path) -> PathBuf {
    let dir = to.parent().unwrap_or(Path::new("."));
    (0..)
        .map(|n| dir.join(format!("{PARTIAL}{n}")))
        .find(|p| fs::symlink_metadata(p).is_err())
        .expect("some number is free")
}

/// Copy one thing; `created` turns true once `to` itself exists (so it is
/// ours to clean up); each entry copied is added to `copied`.
fn copy_tree(
    from: &Path,
    to: &Path,
    dev: u64,
    stop: &Stop,
    progress: &mut dyn FnMut(u64),
    created: &mut bool,
    copied: &mut Copied,
) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    stop.check()?;
    let meta = fs::symlink_metadata(from)?;
    let kind = meta.file_type();
    let name = || from.file_name().unwrap_or_default().to_string_lossy();
    if meta.dev() != dev {
        return Err(io::Error::other(format!(
            "{} is another drive inside it",
            name()
        )));
    }
    if kind.is_symlink() {
        std::os::unix::fs::symlink(fs::read_link(from)?, to)?;
        *created = true;
        copied.push((from.to_path_buf(), meta));
    } else if kind.is_dir() {
        fs::create_dir(to)?;
        *created = true;
        copied.push((from.to_path_buf(), meta.clone()));
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy_tree(
                &entry.path(),
                &to.join(entry.file_name()),
                dev,
                stop,
                progress,
                &mut false,
                copied,
            )?;
        }
        let _ = fs::File::open(to).and_then(|f| f.set_modified(meta.modified()?));
        fs::set_permissions(to, meta.permissions())?;
    } else if kind.is_file() {
        use std::io::{Read, Write};
        let mut src = fs::File::open(from)?;
        let mut dst = fs::File::options().write(true).create_new(true).open(to)?;
        *created = true;
        let mut buf = vec![0u8; 1 << 20];
        loop {
            stop.check()?;
            let n = match src.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            dst.write_all(&buf[..n])?;
            progress(n as u64);
        }
        dst.set_permissions(meta.permissions())?;
        dst.set_modified(meta.modified()?)?;
        copied.push((from.to_path_buf(), meta));
    } else {
        return Err(io::Error::other(format!(
            "{} isn't a file or a folder",
            name()
        )));
    }
    Ok(())
}

/// Remove a file, link or whole folder (links are not followed).
pub fn remove_tree(p: &Path) -> io::Result<()> {
    if fs::symlink_metadata(p)?.is_dir() {
        fs::remove_dir_all(p)
    } else {
        fs::remove_file(p)
    }
}

/// Remove our own partial copy, even where it copied read-only folders.
pub(crate) fn remove_ours(p: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let meta = fs::symlink_metadata(p)?;
    if meta.is_dir() {
        let _ = fs::set_permissions(p, fs::Permissions::from_mode(0o700));
        for entry in fs::read_dir(p)?.flatten() {
            remove_ours(&entry.path())?;
        }
        fs::remove_dir(p)
    } else {
        fs::remove_file(p)
    }
}

/// Bytes in the files under `p` (links not followed).
pub fn tree_size(p: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(p) else {
        return 0;
    };
    if meta.is_dir() {
        fs::read_dir(p)
            .map(|r| r.flatten().map(|e| tree_size(&e.path())).sum())
            .unwrap_or(0)
    } else if meta.is_file() {
        meta.len()
    } else {
        0
    }
}

/// `name` if nothing in `dir` has it, else the first free of
/// `notes (2).txt`, `notes (3).txt`, … (folders keep their dots).
pub fn free_name(dir: &Path, name: &OsStr, folder: bool) -> OsString {
    free_name_among(dir, name, folder, &[])
}

/// As `free_name`, also avoiding the names in `taken`.
pub fn free_name_among(dir: &Path, name: &OsStr, folder: bool, taken: &[OsString]) -> OsString {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    let free =
        |c: &OsStr| fs::symlink_metadata(dir.join(c)).is_err() && !taken.iter().any(|t| t == c);
    if free(name) {
        return name.to_os_string();
    }
    let bytes = name.as_bytes();
    let dot = if folder {
        None
    } else {
        bytes.iter().rposition(|&b| b == b'.').filter(|&i| i > 0)
    };
    let (stem, ext) = bytes.split_at(dot.unwrap_or(bytes.len()));
    (2..)
        .map(|n| {
            let mut v = stem.to_vec();
            v.extend_from_slice(format!(" ({n})").as_bytes());
            v.extend_from_slice(ext);
            OsString::from_vec(v)
        })
        .find(|c| free(c))
        .expect("some number is free")
}

/// Where `item` really is: its folder resolved, the item itself not (so a
/// link stays a link).
pub(crate) fn real_place(item: &Path) -> PathBuf {
    match (item.parent(), item.file_name()) {
        (Some(dir), Some(name)) => fs::canonicalize(dir)
            .unwrap_or_else(|_| dir.to_path_buf())
            .join(name),
        _ => item.to_path_buf(),
    }
}

/// Whether `dir` is `item` itself or somewhere inside it.
pub fn inside(dir: &Path, item: &Path) -> bool {
    let dir = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    dir.starts_with(real_place(item))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Move,
    Copy,
    /// Throw away into the Trash (items' `dir` and `name` unused).
    Trash,
}

/// The answer to "it's already there".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clash {
    /// The old one goes to the Trash.
    Replace,
    KeepBoth,
    Skip,
}

/// One thing to place: `src` becomes `dir/name`.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub src: PathBuf,
    pub dir: PathBuf,
    pub name: OsString,
    /// What to do if `dir/name` exists (asked before the job starts).
    pub clash: Option<Clash>,
}

impl Item {
    /// `src` into `dir` under its own name.
    pub fn new(src: PathBuf, dir: PathBuf) -> Item {
        let name = src.file_name().unwrap_or_default().to_os_string();
        Item {
            src,
            dir,
            name,
            clash: None,
        }
    }

    pub fn target(&self) -> PathBuf {
        self.dir.join(&self.name)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Job {
    pub mode: Mode,
    pub items: Vec<Item>,
    /// "As one drop": this folder is made first (it must not exist).
    pub make_dir: Option<PathBuf>,
    /// Where replaced and thrown-away things go.
    pub trash: Trash,
    /// Copy-then-delete even within one filesystem (tests).
    pub force_copy: bool,
    /// Make each item's folder if it is missing (putting things back).
    pub make_parents: bool,
    pub stop: Stop,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Outcome {
    /// Placed: (from, to).
    pub done: Vec<(PathBuf, PathBuf)>,
    /// Skipped, or already where they were meant to go.
    pub skipped: Vec<PathBuf>,
    /// Not touched because the job stopped.
    pub left: Vec<PathBuf>,
    pub error: Option<String>,
}

/// Whether `a` and `b` are the very same thing on disk (links not followed).
fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (fs::symlink_metadata(a), fs::symlink_metadata(b)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
        _ => false,
    }
}

fn exists(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok()
}

fn is_dir(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok_and(|m| m.is_dir())
}

fn shown(p: &OsStr) -> String {
    p.to_string_lossy().into_owned()
}

/// Whether `target` is the very entry `src` (not just another hard link to
/// the same file).
fn is_itself(src: &Path, target: &Path) -> bool {
    let parent = |p: &Path| p.parent().map(Path::to_path_buf).unwrap_or_default();
    src.file_name() == target.file_name()
        && same_file(src, target)
        && fs::metadata(parent(src))
            .ok()
            .zip(fs::metadata(parent(target)).ok())
            .is_some_and(|(a, b)| {
                use std::os::unix::fs::MetadataExt;
                a.dev() == b.dev() && a.ino() == b.ino()
            })
}

/// An item whose target is taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Clashing {
    pub item: usize,
    /// Taken by another item of the same job (two `notes.txt` carried from
    /// different folders): Replace would throw away the user's own just
    /// placed file, so only Keep both or Skip.
    pub among: bool,
}

/// The items whose target is taken: something is there already (other
/// than the item itself, when moving), or an earlier item goes there.
pub fn plan_clashes(mode: Mode, items: &[Item]) -> Vec<Clashing> {
    if mode == Mode::Trash {
        return Vec::new();
    }
    let mut taken: Vec<PathBuf> = Vec::new();
    let mut clashes = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let target = item.target();
        let among = taken.contains(&target);
        let there = exists(&target) && !(mode == Mode::Move && is_itself(&item.src, &target));
        if there || among {
            clashes.push(Clashing { item: i, among });
        }
        taken.push(target);
    }
    clashes
}

/// Whether `dir`, or any folder it is in, is `item` (same device and inode:
/// catches bind mounts and case-insensitive names that paths miss).
fn within_by_identity(dir: &Path, item: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(it) = fs::symlink_metadata(item) else {
        return false;
    };
    let dir = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    dir.ancestors()
        .any(|a| fs::metadata(a).is_ok_and(|m| m.dev() == it.dev() && m.ino() == it.ino()))
}

/// Refuse what can never work: a folder into itself or its own child, the
/// Trash into the Trash.
pub fn check(job: &Job) -> Result<(), String> {
    for item in &job.items {
        let name = shown(item.src.file_name().unwrap_or_default());
        match job.mode {
            Mode::Move | Mode::Copy => {
                if !item.dir.is_absolute() {
                    return Err(format!("Nowhere to put {name}"));
                }
                // The folder the item lands in, or (for a drop still to be
                // made) the folder that will hold it.
                let mut dir = item.dir.as_path();
                while !dir.exists() {
                    match dir.parent() {
                        Some(p) => dir = p,
                        None => break,
                    }
                }
                if is_dir(&item.src)
                    && (inside(dir, &item.src) || within_by_identity(dir, &item.src))
                {
                    return Err(format!("Can't put {name} inside itself"));
                }
            }
            Mode::Trash => {
                let root = fs::canonicalize(job.trash.root())
                    .unwrap_or_else(|_| job.trash.root().to_path_buf());
                if real_place(&item.src).starts_with(&root) {
                    return Err(format!("{name} is in the Trash already"));
                }
                if inside(job.trash.root(), &item.src) {
                    return Err(format!("Can't throw {name} away: the Trash is in it"));
                }
            }
        }
    }
    Ok(())
}

/// Do the job, one item after another, stopping at the first error.
/// `progress` gets 0..=1.
pub fn run(job: &Job, progress: &mut dyn FnMut(f32)) -> Outcome {
    let mut out = Outcome::default();
    let all = || job.items.iter().map(|i| i.src.clone()).collect::<Vec<_>>();
    if let Err(e) = check(job) {
        out.left = all();
        out.error = Some(e);
        return out;
    }
    if let Some(dir) = &job.make_dir
        && let Err(e) = fs::create_dir(dir)
    {
        out.left = all();
        out.error = Some(if e.kind() == io::ErrorKind::AlreadyExists {
            format!(
                "There's already a {} here",
                shown(dir.file_name().unwrap_or_default())
            )
        } else {
            format!("Couldn't make {}: {e}", dir.display())
        });
        return out;
    }
    let n = job.items.len().max(1) as f32;
    progress(0.0);
    for (i, item) in job.items.iter().enumerate() {
        let base = i as f32 / n;
        let mut total: Option<u64> = None;
        let mut got = 0u64;
        let mut bytes = |b: u64| {
            let all = *total.get_or_insert_with(|| tree_size(&item.src).max(1));
            got += b;
            progress(base + (got as f32 / all as f32).min(1.0) / n);
        };
        let placed: Vec<PathBuf> = out.done.iter().map(|(_, to)| to.clone()).collect();
        match one(job, item, &placed, &mut bytes) {
            Ok(Some(to)) => out.done.push((item.src.clone(), to)),
            Ok(None) => out.skipped.push(item.src.clone()),
            Err(e) => {
                let verb = match job.mode {
                    Mode::Move => "move",
                    Mode::Copy => "copy",
                    Mode::Trash => "throw away",
                };
                out.error = Some(format!(
                    "Couldn't {verb} {}: {e}",
                    shown(item.src.file_name().unwrap_or_default())
                ));
                out.left = job.items[i..].iter().map(|i| i.src.clone()).collect();
                return out;
            }
        }
        progress((i + 1) as f32 / n);
    }
    progress(1.0);
    out
}

/// Place one item: where it went, or None when skipped / already there.
/// `placed` are the targets this job has filled so far.
fn one(
    job: &Job,
    item: &Item,
    placed: &[PathBuf],
    bytes: &mut dyn FnMut(u64),
) -> io::Result<Option<PathBuf>> {
    let now = std::time::SystemTime::now();
    if job.mode == Mode::Trash {
        return job.trash.put(&item.src, now, &job.stop, bytes).map(Some);
    }
    if job.make_parents {
        fs::create_dir_all(&item.dir)?;
    }
    let mut target = item.target();
    let mut replaced = false;
    if exists(&target) {
        if job.mode == Mode::Move && is_itself(&item.src, &target) {
            return Ok(None);
        }
        // Never replace what this job just put there.
        let answer = match item.clash {
            Some(Clash::Replace) if placed.contains(&target) => Some(Clash::KeepBoth),
            a => a,
        };
        match answer {
            None => {
                return Err(io::Error::other(format!(
                    "{} appeared there meanwhile",
                    shown(&item.name)
                )));
            }
            Some(Clash::Skip) => return Ok(None),
            Some(Clash::KeepBoth) => {
                target = item
                    .dir
                    .join(free_name(&item.dir, &item.name, is_dir(&item.src)));
            }
            Some(Clash::Replace) => {
                if is_itself(&item.src, &target) {
                    return Ok(None);
                }
                if real_place(&item.src).starts_with(real_place(&target)) {
                    return Err(io::Error::other(format!(
                        "it's inside the {} it would replace",
                        shown(&item.name)
                    )));
                }
                let root = fs::canonicalize(job.trash.root())
                    .unwrap_or_else(|_| job.trash.root().to_path_buf());
                if inside(job.trash.root(), &target) || real_place(&target).starts_with(&root) {
                    return Err(io::Error::other(format!(
                        "won't replace {}: the Trash is in it",
                        shown(&item.name)
                    )));
                }
                job.trash.put(&target, now, &job.stop, &mut |_| {})?;
                replaced = true;
            }
        }
    }
    let placed = match job.mode {
        Mode::Move => move_to(&item.src, &target, job.force_copy, &job.stop, bytes)
            .map(|()| job.trash.forget(&item.src)),
        Mode::Copy => copy_to(&item.src, &target, &job.stop, bytes),
        Mode::Trash => unreachable!(),
    };
    placed.map_err(|e| {
        if replaced {
            io::Error::other(format!(
                "{e} (the old {} is in the Trash)",
                shown(&item.name)
            ))
        } else {
            e
        }
    })?;
    Ok(Some(target))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::{
        os::unix::fs::{MetadataExt, PermissionsExt, symlink},
        time::{Duration, SystemTime},
    };

    pub(crate) fn is_root() -> bool {
        fs::metadata("/proc/self")
            .map(|m| m.uid() == 0)
            .unwrap_or(false)
    }

    /// `a/` with `a/b/c.txt`, `a/top.txt` and `a/link -> b`.
    fn tree(root: &Path) -> PathBuf {
        let a = root.join("a");
        fs::create_dir_all(a.join("b")).unwrap();
        fs::write(a.join("b/c.txt"), "deep").unwrap();
        fs::write(a.join("top.txt"), "top").unwrap();
        symlink("b", a.join("link")).unwrap();
        a
    }

    fn none(_: u64) {}

    #[test]
    fn rename_noreplace_refuses_existing() {
        let d = tempfile::tempdir().unwrap();
        let (x, y) = (d.path().join("x"), d.path().join("y"));
        fs::write(&x, "x").unwrap();
        fs::write(&y, "y").unwrap();
        let e = rename_noreplace(&x, &y).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&y).unwrap(), "y");
        assert_eq!(fs::read_to_string(&x).unwrap(), "x");
        // An empty folder is not replaced either (plain rename(2) would).
        let (f, g) = (d.path().join("f"), d.path().join("g"));
        fs::create_dir(&f).unwrap();
        fs::create_dir(&g).unwrap();
        assert!(rename_noreplace(&f, &g).is_err());
        assert!(f.is_dir());
    }

    #[test]
    fn move_within_fs_renames() {
        let d = tempfile::tempdir().unwrap();
        let a = tree(d.path());
        let ino = fs::metadata(a.join("b/c.txt")).unwrap().ino();
        fs::create_dir(d.path().join("dest")).unwrap();
        let to = d.path().join("dest/a");
        move_to(&a, &to, false, &Stop::default(), &mut none).unwrap();
        assert!(!a.exists());
        // Same inode: renamed, not copied.
        assert_eq!(fs::metadata(to.join("b/c.txt")).unwrap().ino(), ino);
    }

    #[test]
    fn forced_copy_moves_tree_and_removes_original() {
        let d = tempfile::tempdir().unwrap();
        let a = tree(d.path());
        let old = SystemTime::now() - Duration::from_secs(86_400 * 10);
        fs::File::options()
            .write(true)
            .open(a.join("top.txt"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        fs::create_dir(d.path().join("dest")).unwrap();
        let to = d.path().join("dest/a");
        let mut bytes = 0;
        move_to(&a, &to, true, &Stop::default(), &mut |n| bytes += n).unwrap();
        assert!(!a.exists());
        assert_eq!(fs::read_to_string(to.join("b/c.txt")).unwrap(), "deep");
        assert_eq!(fs::read_link(to.join("link")).unwrap(), Path::new("b"));
        let mtime = fs::metadata(to.join("top.txt"))
            .unwrap()
            .modified()
            .unwrap();
        assert!(mtime.duration_since(old).unwrap_or_default() < Duration::from_secs(2));
        assert_eq!(bytes, 7);
        // No partial left behind.
        assert_eq!(fs::read_dir(d.path().join("dest")).unwrap().count(), 1);
    }

    #[test]
    fn copy_keeps_original() {
        let d = tempfile::tempdir().unwrap();
        let a = tree(d.path());
        let to = d.path().join("a copy");
        copy_to(&a, &to, &Stop::default(), &mut none).unwrap();
        assert_eq!(fs::read_to_string(a.join("top.txt")).unwrap(), "top");
        assert_eq!(fs::read_to_string(to.join("top.txt")).unwrap(), "top");
        assert!(fs::symlink_metadata(to.join("link")).unwrap().is_symlink());
        // Never onto something that exists.
        assert_eq!(
            copy_to(&a, &to, &Stop::default(), &mut none)
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
    }

    #[test]
    fn copy_failure_leaves_no_partial_and_original_whole() {
        if is_root() {
            return;
        }
        let d = tempfile::tempdir().unwrap();
        let a = tree(d.path());
        // A folder inside can't be read: the copy fails part way.
        let locked = a.join("locked");
        fs::create_dir(&locked).unwrap();
        fs::write(locked.join("secret"), "s").unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        fs::create_dir(d.path().join("dest")).unwrap();
        let to = d.path().join("dest/a");
        let r = move_to(&a, &to, true, &Stop::default(), &mut none);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(r.is_err());
        assert_eq!(fs::read_dir(d.path().join("dest")).unwrap().count(), 0);
        assert_eq!(fs::read_to_string(a.join("b/c.txt")).unwrap(), "deep");
        assert_eq!(fs::read_to_string(locked.join("secret")).unwrap(), "s");
    }

    #[test]
    fn copy_of_read_only_folder_cleans_up_on_failure() {
        if is_root() {
            return;
        }
        // The partial copy of a read-only folder must still be removable.
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("ro");
        fs::create_dir_all(a.join("inner")).unwrap();
        fs::write(a.join("inner/f"), "f").unwrap();
        fs::write(a.join("z-unreadable"), "z").unwrap();
        fs::set_permissions(a.join("z-unreadable"), fs::Permissions::from_mode(0o000)).unwrap();
        fs::set_permissions(a.join("inner"), fs::Permissions::from_mode(0o555)).unwrap();
        let to = d.path().join("copy");
        let r = copy_to(&a, &to, &Stop::default(), &mut none);
        fs::set_permissions(a.join("inner"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(a.join("z-unreadable"), fs::Permissions::from_mode(0o644)).unwrap();
        assert!(r.is_err());
        let left: Vec<_> = fs::read_dir(d.path()).unwrap().flatten().collect();
        assert_eq!(left.len(), 1, "only the original: {left:?}");
    }

    #[test]
    fn free_name_counts_up() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("notes.txt"), "").unwrap();
        fs::write(d.path().join("notes (2).txt"), "").unwrap();
        assert_eq!(
            free_name(d.path(), OsStr::new("notes.txt"), false),
            "notes (3).txt"
        );
        fs::write(d.path().join(".bashrc"), "").unwrap();
        assert_eq!(
            free_name(d.path(), OsStr::new(".bashrc"), false),
            ".bashrc (2)"
        );
        fs::create_dir(d.path().join("my.photos")).unwrap();
        assert_eq!(
            free_name(d.path(), OsStr::new("my.photos"), true),
            "my.photos (2)"
        );
        assert_eq!(free_name(d.path(), OsStr::new("free"), false), "free");
    }

    #[test]
    fn inside_detects_self_and_child() {
        let d = tempfile::tempdir().unwrap();
        let a = tree(d.path());
        assert!(inside(&a, &a));
        assert!(inside(&a.join("b"), &a));
        assert!(!inside(d.path(), &a));
        // Going in through a link still counts.
        assert!(inside(&a.join("link"), &a));
        // A link to a folder is just a link: it can go into that folder.
        assert!(!inside(&a.join("b"), &a.join("link")));
        // A sibling whose name starts the same is not inside.
        fs::create_dir(d.path().join("ab")).unwrap();
        assert!(!inside(&d.path().join("ab"), &a));
    }

    #[test]
    fn tree_size_adds_files_not_links() {
        let d = tempfile::tempdir().unwrap();
        let a = tree(d.path());
        assert_eq!(tree_size(&a), 7);
    }

    #[test]
    fn real_cross_device_move() {
        use std::os::unix::fs::MetadataExt;
        let here = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/target"));
        fs::create_dir_all(here).unwrap();
        let a_dir = tempfile::tempdir().unwrap();
        let b_dir = tempfile::tempdir_in(here).unwrap();
        let dev = |p: &Path| fs::metadata(p).unwrap().dev();
        if dev(a_dir.path()) == dev(b_dir.path()) {
            eprintln!("one filesystem only: cross-device move not exercised");
            return;
        }
        let a = tree(a_dir.path());
        let to = b_dir.path().join("a");
        move_to(&a, &to, false, &Stop::default(), &mut none).unwrap();
        assert!(!a.exists());
        assert_eq!(fs::read_to_string(to.join("b/c.txt")).unwrap(), "deep");
    }

    // ---- jobs ----

    struct Place {
        d: tempfile::TempDir,
        trash: Trash,
    }

    impl Place {
        fn new() -> Place {
            let d = tempfile::tempdir().unwrap();
            let trash = Trash::new(d.path().join("Trash"));
            fs::create_dir_all(d.path().join("from")).unwrap();
            fs::create_dir_all(d.path().join("to")).unwrap();
            Place { d, trash }
        }
        fn p(&self, rel: &str) -> PathBuf {
            self.d.path().join(rel)
        }
        fn file(&self, rel: &str, text: &str) -> PathBuf {
            let p = self.p(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, text).unwrap();
            p
        }
        fn job(&self, mode: Mode, items: Vec<Item>) -> Job {
            Job {
                mode,
                items,
                make_dir: None,
                trash: self.trash.clone(),
                force_copy: false,
                make_parents: false,
                stop: Stop::default(),
            }
        }
    }

    fn read(p: &Path) -> String {
        fs::read_to_string(p).unwrap()
    }

    fn go(job: &Job) -> Outcome {
        run(job, &mut |_| {})
    }

    #[test]
    fn same_place_move_is_noop() {
        let w = Place::new();
        let a = w.file("from/a.txt", "a");
        let items = vec![Item::new(a.clone(), w.p("from"))];
        assert!(plan_clashes(Mode::Move, &items).is_empty());
        let out = go(&w.job(Mode::Move, items));
        assert_eq!(out.skipped, std::slice::from_ref(&a));
        assert_eq!(out.error, None);
        assert_eq!(read(&a), "a");
    }

    #[test]
    fn same_place_copy_is_a_clash_and_keep_both_copies() {
        let w = Place::new();
        let a = w.file("from/a.txt", "a");
        let mut items = vec![Item::new(a.clone(), w.p("from"))];
        assert_eq!(
            plan_clashes(Mode::Copy, &items),
            [Clashing {
                item: 0,
                among: false
            }]
        );
        items[0].clash = Some(Clash::Replace);
        let out = go(&w.job(Mode::Copy, items.clone()));
        assert_eq!(
            out.skipped,
            std::slice::from_ref(&a),
            "can't replace with itself"
        );
        assert_eq!(read(&a), "a");
        items[0].clash = Some(Clash::KeepBoth);
        let out = go(&w.job(Mode::Copy, items));
        assert_eq!(out.done, [(a.clone(), w.p("from/a (2).txt"))]);
        assert_eq!(read(&w.p("from/a (2).txt")), "a");
    }

    #[test]
    fn into_itself_or_child_refused() {
        let w = Place::new();
        fs::create_dir_all(w.p("from/f/child")).unwrap();
        for mode in [Mode::Move, Mode::Copy] {
            for dir in ["from/f", "from/f/child"] {
                let job = w.job(mode, vec![Item::new(w.p("from/f"), w.p(dir))]);
                assert!(check(&job).is_err());
                let out = go(&job);
                assert!(out.error.is_some());
                assert_eq!(out.left, [w.p("from/f")]);
                assert!(w.p("from/f/child").is_dir());
            }
        }
        // As one drop made inside the folder being placed.
        let mut job = w.job(
            Mode::Move,
            vec![Item::new(w.p("from/f"), w.p("from/f/new"))],
        );
        job.make_dir = Some(w.p("from/f/new"));
        assert!(go(&job).error.is_some());
        assert!(!w.p("from/f/new").exists());
    }

    #[test]
    fn clash_skip_replace_keep_both() {
        let w = Place::new();
        let mut items = Vec::new();
        for n in ["s", "r", "k"] {
            items.push(Item::new(w.file(&format!("from/{n}"), "new"), w.p("to")));
            w.file(&format!("to/{n}"), "old");
        }
        assert_eq!(
            plan_clashes(Mode::Move, &items),
            [
                Clashing {
                    item: 0,
                    among: false
                },
                Clashing {
                    item: 1,
                    among: false
                },
                Clashing {
                    item: 2,
                    among: false
                }
            ]
        );
        items[0].clash = Some(Clash::Skip);
        items[1].clash = Some(Clash::Replace);
        items[2].clash = Some(Clash::KeepBoth);
        let out = go(&w.job(Mode::Move, items));
        assert_eq!(out.error, None);
        assert_eq!(read(&w.p("to/s")), "old");
        assert_eq!(read(&w.p("from/s")), "new");
        assert_eq!(read(&w.p("to/r")), "new");
        // The replaced one is in the Trash, not gone.
        assert_eq!(read(&w.trash.files().join("r")), "old");
        assert_eq!(read(&w.p("to/k")), "old");
        assert_eq!(read(&w.p("to/k (2)")), "new");
        assert_eq!(out.skipped, [w.p("from/s")]);
        assert_eq!(out.done.len(), 2);
    }

    #[test]
    fn duplicates_in_selection_clash() {
        let w = Place::new();
        let a = w.file("from/x/notes.txt", "x");
        let b = w.file("from/y/notes.txt", "y");
        let mut items = vec![Item::new(a, w.p("to")), Item::new(b, w.p("to"))];
        assert_eq!(
            plan_clashes(Mode::Move, &items),
            [Clashing {
                item: 1,
                among: true
            }]
        );
        items[1].clash = Some(Clash::KeepBoth);
        let out = go(&w.job(Mode::Move, items));
        assert_eq!(out.error, None);
        assert_eq!(read(&w.p("to/notes.txt")), "x");
        assert_eq!(read(&w.p("to/notes (2).txt")), "y");
    }

    #[test]
    fn unanswered_clash_stops() {
        let w = Place::new();
        let a = w.file("from/a", "new");
        let b = w.file("from/b", "b");
        // Appeared after the question was asked.
        w.file("to/a", "old");
        let out = go(&w.job(
            Mode::Move,
            vec![
                Item::new(a.clone(), w.p("to")),
                Item::new(b.clone(), w.p("to")),
            ],
        ));
        assert!(out.error.unwrap().contains("appeared"));
        assert_eq!(out.left, [a.clone(), b.clone()]);
        assert_eq!(read(&w.p("to/a")), "old");
        assert_eq!(read(&a), "new");
        assert_eq!(read(&b), "b");
    }

    #[test]
    fn error_stops_and_leaves_the_rest() {
        if is_root() {
            return;
        }
        let w = Place::new();
        let a = w.file("from/a", "a");
        let b = w.file("from/b", "b");
        let c = w.file("from/c", "c");
        fs::create_dir(w.p("ro")).unwrap();
        fs::set_permissions(w.p("ro"), fs::Permissions::from_mode(0o555)).unwrap();
        let out = go(&w.job(
            Mode::Move,
            vec![
                Item::new(a.clone(), w.p("to")),
                Item::new(b.clone(), w.p("ro")),
                Item::new(c.clone(), w.p("to")),
            ],
        ));
        fs::set_permissions(w.p("ro"), fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(out.done, [(a, w.p("to/a"))]);
        assert_eq!(out.left, [b.clone(), c.clone()]);
        let e = out.error.unwrap();
        assert!(e.contains("b"), "{e}");
        assert_eq!(read(&b), "b");
        assert_eq!(read(&c), "c");
    }

    #[test]
    fn replace_holding_source_refused() {
        let w = Place::new();
        // Placing to/A/A into to/ where to/A exists: replacing to/A would
        // throw away the very thing being placed.
        let inner = w.file("to/A/A", "inner");
        let mut items = vec![Item::new(inner.clone(), w.p("to"))];
        assert_eq!(
            plan_clashes(Mode::Move, &items),
            [Clashing {
                item: 0,
                among: false
            }]
        );
        items[0].clash = Some(Clash::Replace);
        let out = go(&w.job(Mode::Move, items));
        assert!(out.error.is_some());
        assert_eq!(read(&inner), "inner");
        assert!(!w.trash.files().exists() || fs::read_dir(w.trash.files()).unwrap().count() == 0);
    }

    #[test]
    fn as_one_drop_makes_folder() {
        let w = Place::new();
        let a = w.file("from/a", "a");
        let b = w.file("from/sub/b", "b");
        let drop = w.p("to/Both");
        let mut job = w.job(
            Mode::Move,
            vec![Item::new(a, drop.clone()), Item::new(b, drop.clone())],
        );
        job.make_dir = Some(drop.clone());
        let out = go(&job);
        assert_eq!(out.error, None);
        assert_eq!(read(&drop.join("a")), "a");
        assert_eq!(read(&drop.join("b")), "b");
        // The name taken: nothing happens.
        let c = w.file("from/c", "c");
        let mut job = w.job(Mode::Move, vec![Item::new(c.clone(), drop.clone())]);
        job.make_dir = Some(drop);
        let out = go(&job);
        assert!(out.error.is_some());
        assert_eq!(out.left, std::slice::from_ref(&c));
        assert_eq!(read(&c), "c");
    }

    #[test]
    fn trash_mode_trashes() {
        let w = Place::new();
        let a = w.file("from/a", "a");
        let out = go(&w.job(Mode::Trash, vec![Item::new(a.clone(), PathBuf::new())]));
        assert_eq!(out.done, [(a.clone(), w.trash.files().join("a"))]);
        assert!(!a.exists());
        // The Trash can't be thrown into itself.
        let out = go(&w.job(Mode::Trash, vec![Item::new(w.p("Trash"), PathBuf::new())]));
        assert!(out.error.is_some());
        assert!(w.p("Trash/files/a").exists());
    }

    #[test]
    fn moving_out_of_trash_forgets_info() {
        let w = Place::new();
        let a = w.file("from/a", "a");
        let at = w
            .trash
            .put(
                &a,
                std::time::SystemTime::now(),
                &Stop::default(),
                &mut none,
            )
            .unwrap();
        let out = go(&w.job(Mode::Move, vec![Item::new(at, w.p("to"))]));
        assert_eq!(out.error, None);
        assert_eq!(read(&w.p("to/a")), "a");
        assert!(!w.trash.info_dir().join("a.trashinfo").exists());
    }

    #[test]
    fn forced_copy_job_reports_progress() {
        let w = Place::new();
        let a = w.file("from/a", &"x".repeat(3 << 20));
        let b = w.file("from/b", "b");
        let mut job = w.job(
            Mode::Move,
            vec![Item::new(a, w.p("to")), Item::new(b, w.p("to"))],
        );
        job.force_copy = true;
        let mut seen = Vec::new();
        let out = run(&job, &mut |f| seen.push(f));
        assert_eq!(out.error, None);
        assert!(seen.windows(2).all(|w| w[0] <= w[1]), "{seen:?}");
        assert!(seen.iter().any(|f| *f > 0.0 && *f < 0.5), "{seen:?}");
        assert_eq!(seen.last(), Some(&1.0));
    }

    #[test]
    fn put_back_remakes_its_folder() {
        let w = Place::new();
        let a = w.file("from/gone/a", "a");
        let at = w
            .trash
            .put(
                &a,
                std::time::SystemTime::now(),
                &Stop::default(),
                &mut none,
            )
            .unwrap();
        fs::remove_dir(w.p("from/gone")).unwrap();
        let mut job = w.job(Mode::Move, vec![Item::new(at, w.p("from/gone"))]);
        assert!(go(&job).error.is_some(), "no folder, no parents: error");
        job.make_parents = true;
        assert_eq!(go(&job).error, None);
        assert_eq!(read(&a), "a");
    }

    #[test]
    fn trash_mode_refuses_what_is_already_there() {
        let w = Place::new();
        let a = w.file("from/a", "a");
        let at = w
            .trash
            .put(
                &a,
                std::time::SystemTime::now(),
                &Stop::default(),
                &mut none,
            )
            .unwrap();
        let out = go(&w.job(Mode::Trash, vec![Item::new(at.clone(), PathBuf::new())]));
        assert!(out.error.is_some());
        assert!(at.exists());
        assert!(w.trash.info_dir().join("a.trashinfo").exists());
    }

    #[test]
    fn relative_target_refused() {
        let w = Place::new();
        let a = w.file("from/a", "a");
        let job = w.job(Mode::Move, vec![Item::new(a.clone(), PathBuf::new())]);
        assert!(check(&job).is_err());
        assert!(go(&job).error.is_some());
        assert!(a.exists());
    }

    // ---- review: removing only what was copied, stopping, long names ----

    #[test]
    fn cross_device_move_keeps_what_arrived_while_copying() {
        let d = tempfile::tempdir().unwrap();
        let a = tree(d.path());
        fs::create_dir(d.path().join("dest")).unwrap();
        let to = d.path().join("dest/a");
        let late = a.join("late.txt");
        let mut first = true;
        let r = move_to(&a, &to, true, &Stop::default(), &mut |_| {
            if first {
                first = false;
                fs::write(&late, "arrived meanwhile").unwrap();
            }
        });
        let e = r.unwrap_err().to_string();
        assert!(e.contains("copied"), "{e}");
        assert_eq!(read_s(&late), "arrived meanwhile");
        // What was copied is gone from the original, and whole in the copy.
        assert!(!a.join("top.txt").exists());
        assert_eq!(read_s(&to.join("b/c.txt")), "deep");
    }

    fn read_s(p: &Path) -> String {
        fs::read_to_string(p).unwrap()
    }

    #[test]
    fn cross_device_move_keeps_a_file_that_changed_while_copying() {
        use std::io::Write;
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a");
        fs::create_dir(&a).unwrap();
        let big = a.join("big");
        fs::write(&big, vec![b'x'; 3 << 20]).unwrap();
        fs::create_dir(d.path().join("dest")).unwrap();
        let mut grew = false;
        let r = move_to(
            &a,
            &d.path().join("dest/a"),
            true,
            &Stop::default(),
            &mut |_| {
                if !grew {
                    grew = true;
                    let mut f = fs::File::options().append(true).open(&big).unwrap();
                    f.write_all(b"more").unwrap();
                    f.set_modified(SystemTime::now() + Duration::from_secs(5))
                        .unwrap();
                }
            },
        );
        assert!(r.is_err());
        assert!(big.exists(), "changed while copying: kept");
    }

    #[test]
    fn stop_leaves_original_and_no_partial() {
        let d = tempfile::tempdir().unwrap();
        let a = tree(d.path());
        fs::write(a.join("big"), vec![b'x'; 3 << 20]).unwrap();
        fs::create_dir(d.path().join("dest")).unwrap();
        let stop = Stop::default();
        let s2 = stop.clone();
        let r = move_to(&a, &d.path().join("dest/a"), true, &stop, &mut |_| s2.set());
        assert!(r.is_err());
        assert_eq!(fs::read_dir(d.path().join("dest")).unwrap().count(), 0);
        assert_eq!(read_s(&a.join("b/c.txt")), "deep");
        let stop = Stop::default();
        stop.set();
        assert!(copy_to(&a, &d.path().join("dest/a"), &stop, &mut none).is_err());
        assert_eq!(fs::read_dir(d.path().join("dest")).unwrap().count(), 0);
    }

    #[test]
    fn long_names_copy_and_move() {
        let d = tempfile::tempdir().unwrap();
        let name = "é".repeat(125) + ".txt"; // 254 bytes
        let f = d.path().join(&name);
        fs::write(&f, "long").unwrap();
        fs::create_dir(d.path().join("dest")).unwrap();
        copy_to(
            &f,
            &d.path().join("dest").join(&name),
            &Stop::default(),
            &mut none,
        )
        .unwrap();
        fs::remove_file(d.path().join("dest").join(&name)).unwrap();
        move_to(
            &f,
            &d.path().join("dest").join(&name),
            true,
            &Stop::default(),
            &mut none,
        )
        .unwrap();
        assert_eq!(read_s(&d.path().join("dest").join(&name)), "long");
    }

    #[test]
    fn duplicates_in_selection_are_marked_and_never_replaced() {
        let w = Place::new();
        let a = w.file("from/x/n.txt", "x");
        let b = w.file("from/y/n.txt", "y");
        let mut items = vec![Item::new(a, w.p("to")), Item::new(b, w.p("to"))];
        assert_eq!(
            plan_clashes(Mode::Move, &items),
            [Clashing {
                item: 1,
                among: true
            }]
        );
        // Even if asked to, the first one placed is not thrown away.
        items[1].clash = Some(Clash::Replace);
        let out = go(&w.job(Mode::Move, items));
        assert_eq!(out.error, None);
        assert_eq!(read(&w.p("to/n.txt")), "x");
        assert_eq!(read(&w.p("to/n (2).txt")), "y");
        assert!(!w.trash.files().exists() || fs::read_dir(w.trash.files()).unwrap().count() == 0);
    }

    #[test]
    fn hard_link_at_target_is_a_clash_not_a_no_op() {
        let w = Place::new();
        let a = w.file("from/a", "a");
        fs::hard_link(&a, w.p("to/a")).unwrap();
        let items = vec![Item::new(a.clone(), w.p("to"))];
        assert_eq!(
            plan_clashes(Mode::Move, &items),
            [Clashing {
                item: 0,
                among: false
            }]
        );
        let out = go(&w.job(Mode::Move, items));
        assert!(out.error.is_some(), "unanswered clash");
        assert!(a.exists());
    }

    #[test]
    fn replace_never_touches_the_trash() {
        let w = Place::new();
        let trash = Trash::new(w.p("to/X/Trash"));
        let a = w.file("from/X", "new");
        let mut item = Item::new(a.clone(), w.p("to"));
        item.clash = Some(Clash::Replace);
        fs::create_dir_all(w.p("to/X/Trash/files")).unwrap();
        let mut job = w.job(Mode::Move, vec![item]);
        job.trash = trash;
        let out = go(&job);
        assert!(out.error.is_some());
        assert!(w.p("to/X/Trash/files").is_dir());
        assert_eq!(read(&a), "new");
    }

    #[test]
    fn failed_replace_says_the_old_one_is_in_the_trash() {
        if is_root() {
            return;
        }
        let w = Place::new();
        let a = w.file("locked/a", "new");
        w.file("to/a", "old");
        fs::set_permissions(w.p("locked"), fs::Permissions::from_mode(0o555)).unwrap();
        let mut item = Item::new(a.clone(), w.p("to"));
        item.clash = Some(Clash::Replace);
        let out = go(&w.job(Mode::Move, vec![item]));
        fs::set_permissions(w.p("locked"), fs::Permissions::from_mode(0o755)).unwrap();
        let e = out.error.unwrap();
        assert!(e.contains("Trash"), "{e}");
        assert_eq!(read(&w.trash.files().join("a")), "old");
        assert_eq!(read(&a), "new");
    }

    #[test]
    fn checked_rename_never_replaces() {
        let d = tempfile::tempdir().unwrap();
        let p = |n: &str| d.path().join(n);
        fs::write(p("f"), "f").unwrap();
        fs::write(p("g"), "g").unwrap();
        assert!(rename_checked(&p("f"), &p("g")).is_err());
        assert_eq!(fs::read_to_string(p("g")).unwrap(), "g");
        rename_checked(&p("f"), &p("h")).unwrap();
        assert!(!p("f").exists() && p("h").exists());
        fs::create_dir(p("d")).unwrap();
        fs::write(p("d/in"), "").unwrap();
        fs::create_dir(p("e")).unwrap();
        assert!(
            rename_checked(&p("d"), &p("e")).is_err(),
            "not even an empty folder"
        );
        assert!(p("d/in").exists() && p("e").is_dir());
        rename_checked(&p("d"), &p("k")).unwrap();
        assert!(p("k/in").exists() && !p("d").exists());
        // A link is moved as a link.
        symlink("k", p("l")).unwrap();
        rename_checked(&p("l"), &p("m")).unwrap();
        assert!(fs::symlink_metadata(p("m")).unwrap().is_symlink());
    }
}
