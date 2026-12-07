//! The Trash, as the freedesktop Trash spec has it: `files/` holds what was
//! thrown away, `info/NAME.trashinfo` says where it came from and when.
//! Things are kept for 30 days, then purged.

use std::{
    ffi::{OsStr, OsString},
    fs, io,
    os::unix::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use super::ops;

/// How long the Trash keeps things.
pub const KEEP: Duration = Duration::from_secs(30 * 24 * 3600);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trash {
    root: PathBuf,
    /// Copy-then-delete even within one filesystem (tests).
    pub(crate) force_copy: bool,
}

/// One thing in the Trash.
#[derive(Debug, Clone, PartialEq)]
pub struct Trashed {
    /// Where it is now, in `files/`.
    pub path: PathBuf,
    /// Its name before it was thrown away.
    pub name: String,
    /// Where it was (empty if its info is missing).
    pub from: PathBuf,
    pub when: SystemTime,
}

impl Trash {
    pub fn new(root: PathBuf) -> Trash {
        Trash {
            root,
            force_copy: false,
        }
    }

    /// `$XDG_DATA_HOME/Trash`, else `~/.local/share/Trash`.
    pub fn default_root() -> PathBuf {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| {
                PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share")
            })
            .join("Trash")
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn files(&self) -> PathBuf {
        self.root.join("files")
    }

    pub fn info_dir(&self) -> PathBuf {
        self.root.join("info")
    }

    fn info_of_name(&self, name: &OsStr) -> PathBuf {
        let mut n = name.to_os_string();
        n.push(".trashinfo");
        self.info_dir().join(n)
    }

    /// The name of `p` if it sits directly in `files/`.
    fn own_name<'a>(&self, p: &'a Path) -> Option<&'a OsStr> {
        (p.parent() == Some(&*self.files())).then(|| p.file_name())?
    }

    /// Throw `p` away: returns where it is now. `progress` gets bytes copied
    /// when it lives on another filesystem.
    pub fn put(
        &self,
        p: &Path,
        now: SystemTime,
        stop: &ops::Stop,
        progress: &mut dyn FnMut(u64),
    ) -> io::Result<PathBuf> {
        use std::os::unix::fs::DirBuilderExt;
        fs::symlink_metadata(p)?;
        let name = p
            .file_name()
            .ok_or_else(|| io::Error::other("can't throw that away"))?;
        for dir in [self.files(), self.info_dir()] {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)?;
        }
        let from = ops::real_place(p);
        let text = format!(
            "[Trash Info]\nPath={}\nDeletionDate={}\n",
            encode(from.as_os_str()),
            format_date(now)
        );
        for n in 1.. {
            let candidate = trash_name(name, n);
            let info = self.info_of_name(&candidate);
            let mut file = match fs::File::options().write(true).create_new(true).open(&info) {
                Ok(f) => f,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            };
            let target = self.files().join(&candidate);
            let moved = {
                use std::io::Write;
                file.write_all(text.as_bytes())
                    .and_then(|()| file.sync_all())
                    .and_then(|()| ops::move_to(p, &target, self.force_copy, stop, progress))
            };
            match moved {
                Ok(()) => return Ok(target),
                // A stray in files/ with no info: try the next name.
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    let _ = fs::remove_file(&info);
                }
                Err(e) => {
                    // Copied in, but some of the original stayed: the copy
                    // keeps its label.
                    if fs::symlink_metadata(&target).is_err() {
                        let _ = fs::remove_file(&info);
                    }
                    return Err(e);
                }
            }
        }
        unreachable!("names run out")
    }

    /// Everything in the Trash, newest first.
    pub fn list(&self) -> Vec<Trashed> {
        let Ok(read) = fs::read_dir(self.files()) else {
            return Vec::new();
        };
        let mut items: Vec<Trashed> = read
            .flatten()
            .filter_map(|e| self.trashed(&e.path()))
            .collect();
        items.sort_by(|a, b| b.when.cmp(&a.when).then_with(|| a.name.cmp(&b.name)));
        items
    }

    /// The original names of a few things in the Trash (no order), reading
    /// only that many info files: for the Trash drop at Home.
    pub fn peek(&self, n: usize) -> Vec<crate::model::tree::Inner> {
        let Ok(read) = fs::read_dir(self.files()) else {
            return Vec::new();
        };
        read.flatten()
            .take(n)
            .filter_map(|e| {
                let folder = fs::symlink_metadata(e.path()).is_ok_and(|m| m.is_dir());
                self.trashed(&e.path()).map(|t| crate::model::tree::Inner {
                    name: t.name,
                    folder,
                    icon: None,
                })
            })
            .collect()
    }

    /// What `p` (directly in `files/`) was.
    pub fn trashed(&self, p: &Path) -> Option<Trashed> {
        let own = self.own_name(p)?;
        let meta = fs::symlink_metadata(p).ok()?;
        let info = fs::read(self.info_of_name(own))
            .ok()
            .and_then(|b| parse_info(&b));
        let (from, when) = info.unwrap_or_else(|| {
            (
                PathBuf::new(),
                meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            )
        });
        let name = from
            .file_name()
            .unwrap_or(own)
            .to_string_lossy()
            .into_owned();
        Some(Trashed {
            path: p.to_path_buf(),
            name,
            from,
            when,
        })
    }

    /// `p` left `files/` (put back or moved out): drop its info.
    pub fn forget(&self, p: &Path) {
        if let Some(name) = self.own_name(p) {
            let _ = fs::remove_file(self.info_of_name(name));
        }
    }

    /// Delete for good what was thrown away more than 30 days before `now`.
    /// Things without info are left alone. Returns how many went.
    pub fn purge(&self, now: SystemTime) -> usize {
        let Ok(read) = fs::read_dir(self.info_dir()) else {
            return 0;
        };
        let mut gone = 0;
        for entry in read.flatten() {
            let info = entry.path();
            let file_name = entry.file_name();
            let Some(name) = file_name.as_bytes().strip_suffix(b".trashinfo") else {
                continue;
            };
            // "." and ".." would be files/ itself or the whole Trash.
            if matches!(name, b"" | b"." | b"..") {
                continue;
            }
            let Some((_, when)) = fs::read(&info).ok().and_then(|b| parse_info(&b)) else {
                continue;
            };
            if now.duration_since(when).unwrap_or_default() <= KEEP {
                continue;
            }
            let item = self.files().join(OsStr::from_bytes(name));
            let removed = match fs::symlink_metadata(&item) {
                Ok(_) => ops::remove_ours(&item).is_ok(),
                Err(_) => true,
            };
            if removed && fs::remove_file(&info).is_ok() {
                gone += 1;
            }
        }
        gone
    }
}

/// The `n`th name to try for `name` in the Trash: `a.txt`, `a.2.txt`, …,
/// shortened (on a character boundary) so `NAME.trashinfo` fits in 255
/// bytes.
fn trash_name(name: &OsStr, n: u32) -> OsString {
    const MAX: usize = 255 - ".trashinfo".len();
    let (stem, ext) = split_ext(name);
    let (stem, ext) = if ext.len() > 16 {
        (name.as_bytes(), &[][..])
    } else {
        (stem, ext)
    };
    let suffix = if n == 1 {
        String::new()
    } else {
        format!(".{n}")
    };
    let room = MAX - ext.len() - suffix.len();
    let mut cut = stem.len().min(room);
    if let Ok(text) = std::str::from_utf8(stem) {
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
    }
    let mut v = stem[..cut].to_vec();
    v.extend_from_slice(suffix.as_bytes());
    v.extend_from_slice(ext);
    OsString::from_vec(v)
}

/// `a.txt` → (`a`, `.txt`); dot files and names without a dot have no ext.
fn split_ext(name: &OsStr) -> (&[u8], &[u8]) {
    let b = name.as_bytes();
    match b.iter().rposition(|&c| c == b'.').filter(|&i| i > 0) {
        Some(i) => b.split_at(i),
        None => (b, &[]),
    }
}

fn parse_info(bytes: &[u8]) -> Option<(PathBuf, SystemTime)> {
    let text = std::str::from_utf8(bytes).ok()?;
    let mut lines = text.lines();
    if lines.next()?.trim() != "[Trash Info]" {
        return None;
    }
    let (mut path, mut when) = (None, None);
    for line in lines {
        if let Some(v) = line.strip_prefix("Path=") {
            path = Some(PathBuf::from(decode(v)?));
        } else if let Some(v) = line.strip_prefix("DeletionDate=") {
            when = parse_date(v.trim());
        } else if line.starts_with('[') {
            break;
        }
    }
    Some((path?, when?))
}

pub(crate) fn encode(s: &OsStr) -> String {
    let mut out = String::new();
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub(crate) fn decode(s: &str) -> Option<OsString> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    Some(OsString::from_vec(out))
}

/// Days since 1970-01-01 → (year, month, day). (Howard Hinnant's method.)
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// (year, month, day) → days since 1970-01-01.
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `YYYY-MM-DDThh:mm:ss`. The spec asks for local time; this is UTC (no
/// time zone database here): at most a few hours off on a 30-day clock.
fn format_date(t: SystemTime) -> String {
    let secs = t
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let (y, m, d) = civil(secs.div_euclid(86_400));
    let s = secs.rem_euclid(86_400);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}",
        s / 3600,
        s / 60 % 60,
        s % 60
    )
}

fn parse_date(s: &str) -> Option<SystemTime> {
    let s = s.get(..19)?;
    let num = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, mo, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, mi, se) = (num(11..13)?, num(14..16)?, num(17..19)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || &s[4..5] != "-" || &s[10..11] != "T" {
        return None;
    }
    let secs = days_from_civil(y, mo as u32, d as u32) * 86_400 + h * 3600 + mi * 60 + se;
    Some(SystemTime::UNIX_EPOCH + Duration::from_secs(u64::try_from(secs).ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ops::Stop;

    fn none(_: u64) {}

    fn setup() -> (tempfile::TempDir, Trash) {
        let d = tempfile::tempdir().unwrap();
        let t = Trash::new(d.path().join("Trash"));
        (d, t)
    }

    #[test]
    fn put_writes_info_and_moves() {
        let (d, t) = setup();
        let f = d.path().join("notes.txt");
        fs::write(&f, "n").unwrap();
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_765_100_000);
        let at = t.put(&f, now, &Stop::default(), &mut none).unwrap();
        assert!(!f.exists());
        assert_eq!(at, t.files().join("notes.txt"));
        assert_eq!(fs::read_to_string(&at).unwrap(), "n");
        let info = fs::read_to_string(t.info_dir().join("notes.txt.trashinfo")).unwrap();
        let real = fs::canonicalize(d.path()).unwrap().join("notes.txt");
        assert!(info.starts_with("[Trash Info]\n"), "{info}");
        assert!(
            info.contains(&format!("Path={}\n", real.display())),
            "{info}"
        );
        // 1765100000 = 2025-12-07T09:33:20 UTC.
        assert!(info.contains("DeletionDate=2025-12-07T09:33:20"), "{info}");
        let back = t.trashed(&at).unwrap();
        assert_eq!(back.from, real);
        assert_eq!(back.name, "notes.txt");
        assert_eq!(back.when, now);
    }

    #[test]
    fn two_same_names_both_kept() {
        let (d, t) = setup();
        for sub in ["x", "y"] {
            fs::create_dir(d.path().join(sub)).unwrap();
            fs::write(d.path().join(sub).join("a.txt"), sub).unwrap();
            t.put(
                &d.path().join(sub).join("a.txt"),
                SystemTime::now(),
                &Stop::default(),
                &mut none,
            )
            .unwrap();
        }
        let mut names: Vec<_> = fs::read_dir(t.files())
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        names.sort();
        assert_eq!(names, ["a.2.txt", "a.txt"]);
        let list = t.list();
        assert!(list.iter().all(|i| i.name == "a.txt"));
    }

    #[test]
    fn percent_encoding_round_trips() {
        let (d, t) = setup();
        let name = OsString::from_vec(b"odd 100% #1 \xff.txt".to_vec());
        let f = d.path().join(&name);
        fs::write(&f, "o").unwrap();
        let at = t
            .put(&f, SystemTime::now(), &Stop::default(), &mut none)
            .unwrap();
        let info = fs::read(t.info_dir().join({
            let mut n = name.clone();
            n.push(".trashinfo");
            n
        }))
        .unwrap();
        let text = String::from_utf8(info).expect("info is plain ASCII");
        assert!(text.contains("odd%20100%25%20%231%20%FF.txt"), "{text}");
        let back = t.trashed(&at).unwrap();
        assert_eq!(back.from.file_name().unwrap(), name.as_os_str());
    }

    #[test]
    fn list_shows_original_names_newest_first() {
        let (d, t) = setup();
        let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        for (i, n) in ["old.txt", "new.txt"].iter().enumerate() {
            let f = d.path().join(n);
            fs::write(&f, "").unwrap();
            t.put(
                &f,
                t0 + Duration::from_secs(i as u64 * 60),
                &Stop::default(),
                &mut none,
            )
            .unwrap();
        }
        // Something in files/ with no info at all still shows.
        fs::write(t.files().join("stray"), "").unwrap();
        let names: Vec<_> = t.list().into_iter().map(|i| i.name).collect();
        assert!(names.contains(&"stray".to_string()));
        let known: Vec<_> = names.iter().filter(|n| *n != "stray").collect();
        assert_eq!(known, ["new.txt", "old.txt"]);
    }

    #[test]
    fn purge_only_older_than_30_days() {
        let (d, t) = setup();
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_765_100_000);
        let day = Duration::from_secs(86_400);
        for (n, age) in [("old", 31), ("young", 29)] {
            let f = d.path().join(n);
            fs::create_dir(&f).unwrap();
            fs::write(f.join("inside"), "").unwrap();
            t.put(&f, now - day * age, &Stop::default(), &mut none)
                .unwrap();
        }
        fs::write(t.files().join("stray"), "").unwrap();
        assert_eq!(t.purge(now), 1);
        assert!(!t.files().join("old").exists());
        assert!(!t.info_dir().join("old.trashinfo").exists());
        assert!(t.files().join("young/inside").exists());
        assert!(t.files().join("stray").exists(), "no info: left alone");
    }

    #[test]
    fn failed_put_leaves_no_info() {
        let (d, t) = setup();
        let missing = d.path().join("missing");
        assert!(
            t.put(&missing, SystemTime::now(), &Stop::default(), &mut none)
                .is_err()
        );
        assert_eq!(
            fs::read_dir(t.info_dir()).map(|r| r.count()).unwrap_or(0),
            0
        );
    }

    #[test]
    fn forget_removes_info() {
        let (d, t) = setup();
        let f = d.path().join("f");
        fs::write(&f, "").unwrap();
        let at = t
            .put(&f, SystemTime::now(), &Stop::default(), &mut none)
            .unwrap();
        fs::remove_file(&at).unwrap();
        t.forget(&at);
        assert!(!t.info_dir().join("f.trashinfo").exists());
        // Only things directly in files/ have info.
        t.forget(&d.path().join("elsewhere"));
    }

    #[test]
    fn dates_round_trip() {
        for secs in [0u64, 951_782_400, 1_765_100_000, 4_102_444_800] {
            let t = SystemTime::UNIX_EPOCH + Duration::from_secs(secs);
            assert_eq!(parse_date(&format_date(t)), Some(t), "{secs}");
        }
        assert_eq!(
            format_date(SystemTime::UNIX_EPOCH + Duration::from_secs(951_782_400)),
            "2000-02-29T00:00:00"
        );
        assert_eq!(parse_date("garbage"), None);
    }

    #[test]
    fn purge_ignores_dot_names() {
        // An info file called "...trashinfo" names the item "..": that is
        // the Trash itself, and must never be removed.
        let (d, t) = setup();
        let f = d.path().join("keep");
        fs::write(&f, "").unwrap();
        t.put(&f, SystemTime::now(), &Stop::default(), &mut none)
            .unwrap();
        let old = "[Trash Info]\nPath=/x\nDeletionDate=2000-01-01T00:00:00\n";
        fs::write(t.info_dir().join("...trashinfo"), old).unwrap();
        fs::write(t.info_dir().join("..trashinfo"), old).unwrap();
        t.purge(SystemTime::now());
        assert!(t.files().join("keep").exists());
        assert!(t.info_dir().join("keep.trashinfo").exists());
    }

    #[test]
    fn long_names_trashed_twice() {
        let (d, t) = setup();
        let name = "é".repeat(125) + ".txt"; // 254 bytes: NAME.trashinfo is too long
        for sub in ["x", "y"] {
            let f = d.path().join(sub).join(&name);
            fs::create_dir_all(f.parent().unwrap()).unwrap();
            fs::write(&f, sub).unwrap();
            let at = t
                .put(&f, SystemTime::now(), &Stop::default(), &mut none)
                .unwrap();
            assert_eq!(t.trashed(&at).unwrap().name, name);
            assert!(std::str::from_utf8(at.file_name().unwrap().as_bytes()).is_ok());
        }
        assert_eq!(t.list().len(), 2);
    }

    #[test]
    fn copied_but_original_kept_stays_labelled() {
        use std::os::unix::fs::PermissionsExt;
        if crate::model::ops::tests::is_root() {
            return;
        }
        let (d, mut t) = setup();
        t.force_copy = true;
        let a = d.path().join("a");
        fs::create_dir_all(a.join("ro")).unwrap();
        fs::write(a.join("ro/f"), "f").unwrap();
        fs::set_permissions(a.join("ro"), fs::Permissions::from_mode(0o555)).unwrap();
        let r = t.put(&a, SystemTime::now(), &Stop::default(), &mut none);
        fs::set_permissions(a.join("ro"), fs::Permissions::from_mode(0o755)).unwrap();
        assert!(r.is_err());
        assert!(a.join("ro/f").exists());
        // The copy in the Trash still says where it came from.
        let list = t.list();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "a");
        assert!(t.info_dir().join("a.trashinfo").exists());
    }

    #[test]
    fn peek_reads_only_a_few() {
        let (d, t) = setup();
        for i in 0..6 {
            let f = d.path().join(format!("f{i}"));
            fs::write(&f, "").unwrap();
            t.put(&f, SystemTime::now(), &Stop::default(), &mut none)
                .unwrap();
        }
        assert_eq!(t.peek(4).len(), 4);
        assert_eq!(Trash::new(d.path().join("none")).peek(4).len(), 0);
    }
}
