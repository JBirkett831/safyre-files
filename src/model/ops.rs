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
            if fs::symlink_metadata(to).is_ok() {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            fs::rename(from, to)
        }
        Err(e) => Err(e.into()),
    }
}

/// `rename(2)` also says EINVAL for a folder into its own child.
fn is_inside_rename(from: &Path, to: &Path) -> bool {
    to.parent().is_some_and(|dir| inside(dir, from))
}

fn is_cross_device(e: &io::Error) -> bool {
    e.raw_os_error() == Some(rustix::io::Errno::XDEV.raw_os_error())
}

/// Move `from` to `to` (which must not exist). Across filesystems, or with
/// `force_copy`, copy then remove the original; `progress` gets bytes copied.
pub fn move_to(
    from: &Path,
    to: &Path,
    force_copy: bool,
    progress: &mut dyn FnMut(u64),
) -> io::Result<()> {
    if !force_copy {
        match rename_noreplace(from, to) {
            Err(e) if is_cross_device(&e) => {}
            r => return r,
        }
    }
    copy_to(from, to, progress)?;
    // The copy must be on disk before the original goes.
    if let Some(dir) = to.parent()
        && let Ok(f) = fs::File::open(dir)
    {
        rustix::fs::syncfs(&f)?;
    }
    remove_tree(from)
        .map_err(|e| io::Error::other(format!("copied it, but couldn't remove the original: {e}")))
}

/// Copy `from` (a file, folder or link; links are copied as links) to `to`,
/// which must not exist. Built under a hidden partial name, renamed into
/// place when complete; the partial is removed if anything fails.
pub fn copy_to(from: &Path, to: &Path, progress: &mut dyn FnMut(u64)) -> io::Result<()> {
    if fs::symlink_metadata(to).is_ok() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    let partial = partial_name(to);
    let mut created = false;
    let r = copy_tree(from, &partial, progress, &mut created)
        .and_then(|()| rename_noreplace(&partial, to));
    if r.is_err() && created {
        let _ = remove_ours(&partial);
    }
    r
}

/// A hidden name next to `to` that doesn't exist yet.
fn partial_name(to: &Path) -> PathBuf {
    let dir = to.parent().unwrap_or(Path::new("."));
    let name = to.file_name().unwrap_or_default().to_string_lossy();
    (0..)
        .map(|n| dir.join(format!(".{name}.safyre-partial{n}")))
        .find(|p| fs::symlink_metadata(p).is_err())
        .expect("some number is free")
}

/// Copy one thing; `created` turns true once `to` itself exists (so it is
/// ours to clean up).
fn copy_tree(
    from: &Path,
    to: &Path,
    progress: &mut dyn FnMut(u64),
    created: &mut bool,
) -> io::Result<()> {
    let meta = fs::symlink_metadata(from)?;
    let kind = meta.file_type();
    if kind.is_symlink() {
        std::os::unix::fs::symlink(fs::read_link(from)?, to)?;
        *created = true;
    } else if kind.is_dir() {
        fs::create_dir(to)?;
        *created = true;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy_tree(
                &entry.path(),
                &to.join(entry.file_name()),
                progress,
                &mut false,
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
    } else {
        return Err(io::Error::other(format!(
            "{} isn't a file or a folder",
            from.file_name().unwrap_or_default().to_string_lossy()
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
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    if fs::symlink_metadata(dir.join(name)).is_err() {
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
        .find(|c| fs::symlink_metadata(dir.join(c)).is_err())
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
        move_to(&a, &to, false, &mut none).unwrap();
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
        move_to(&a, &to, true, &mut |n| bytes += n).unwrap();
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
        copy_to(&a, &to, &mut none).unwrap();
        assert_eq!(fs::read_to_string(a.join("top.txt")).unwrap(), "top");
        assert_eq!(fs::read_to_string(to.join("top.txt")).unwrap(), "top");
        assert!(fs::symlink_metadata(to.join("link")).unwrap().is_symlink());
        // Never onto something that exists.
        assert_eq!(
            copy_to(&a, &to, &mut none).unwrap_err().kind(),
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
        let r = move_to(&a, &to, true, &mut none);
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
        let r = copy_to(&a, &to, &mut none);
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
        move_to(&a, &to, false, &mut none).unwrap();
        assert!(!a.exists());
        assert_eq!(fs::read_to_string(to.join("b/c.txt")).unwrap(), "deep");
    }
}
