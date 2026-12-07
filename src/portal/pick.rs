//! What a picker is asked, what it answers, and how both travel between
//! the portal service and the picker window (`safyre-files --pick`): one
//! `key value` per line, values percent-encoded, so any path or title fits.

use std::{
    ffi::{OsStr, OsString},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

use crate::model::{
    mime::{Filter, Rule},
    ops::free_name_among,
    trash::{decode, encode},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    /// Open files.
    #[default]
    Open,
    /// Choose folders (OpenFile with `directory`).
    Folder,
    /// Name one file to save.
    Save,
    /// Choose the folder to save several named files in.
    SaveFiles,
}

/// A request for the picker.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Pick {
    pub kind: Kind,
    pub title: String,
    /// What the confirm control says, if the app asked ("Upload").
    pub accept_label: Option<String>,
    pub multiple: bool,
    pub filters: Vec<Filter>,
    /// The filter in use at the start (index into `filters`).
    pub filter: Option<usize>,
    /// Save: the suggested name.
    pub name: String,
    /// The folder the app suggested.
    pub folder: Option<PathBuf>,
    /// Save: the file being saved again.
    pub file: Option<PathBuf>,
    /// SaveFiles: the names of the files to be saved.
    pub files: Vec<OsString>,
}

/// What the picker answers.
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    /// Paths chosen (SaveFiles: the folder), and the filter in use.
    Chosen {
        paths: Vec<PathBuf>,
        filter: Option<usize>,
    },
    Cancelled,
}

fn enc(s: &str) -> String {
    encode(OsStr::new(s))
}

fn enc_path(p: &Path) -> String {
    encode(p.as_os_str())
}

fn dec(s: &str) -> Result<String, String> {
    let raw = decode(s).ok_or_else(|| format!("bad value {s:?}"))?;
    Ok(raw.to_string_lossy().into_owned())
}

fn dec_os(s: &str) -> Result<OsString, String> {
    decode(s).ok_or_else(|| format!("bad value {s:?}"))
}

impl Pick {
    /// The request as lines.
    pub fn encode(&self) -> String {
        let mut out = String::new();
        let mut line = |k: &str, v: String| {
            out.push_str(k);
            if !v.is_empty() {
                out.push(' ');
                out.push_str(&v);
            }
            out.push('\n');
        };
        line(
            "kind",
            match self.kind {
                Kind::Open => "open",
                Kind::Folder => "folder",
                Kind::Save => "save",
                Kind::SaveFiles => "savefiles",
            }
            .into(),
        );
        line("title", enc(&self.title));
        if let Some(a) = &self.accept_label {
            line("accept", enc(a));
        }
        if self.multiple {
            line("multiple", String::new());
        }
        for f in &self.filters {
            line("filter", enc(&f.name));
            for r in &f.rules {
                match r {
                    Rule::Glob(g) => line("glob", enc(g)),
                    Rule::Mime(m) => line("mime", enc(m)),
                }
            }
        }
        if let Some(i) = self.filter {
            line("current", i.to_string());
        }
        line("name", enc(&self.name));
        if let Some(p) = &self.folder {
            line("folder", enc_path(p));
        }
        if let Some(p) = &self.file {
            line("file", enc_path(p));
        }
        for f in &self.files {
            line("files", encode(f));
        }
        out
    }

    /// Read a request; unknown keys are skipped.
    pub fn decode(text: &str) -> Result<Pick, String> {
        let mut p = Pick::default();
        let mut kind = None;
        for l in text.lines().filter(|l| !l.is_empty()) {
            let (k, v) = l.split_once(' ').unwrap_or((l, ""));
            match k {
                "kind" => {
                    kind = Some(match v {
                        "open" => Kind::Open,
                        "folder" => Kind::Folder,
                        "save" => Kind::Save,
                        "savefiles" => Kind::SaveFiles,
                        _ => return Err(format!("unknown kind {v:?}")),
                    })
                }
                "title" => p.title = dec(v)?,
                "accept" => p.accept_label = Some(dec(v)?),
                "multiple" => p.multiple = true,
                "filter" => p.filters.push(Filter {
                    name: dec(v)?,
                    rules: Vec::new(),
                }),
                "glob" | "mime" => {
                    let f = p.filters.last_mut().ok_or("a rule before any filter")?;
                    f.rules.push(if k == "glob" {
                        Rule::Glob(dec(v)?)
                    } else {
                        Rule::Mime(dec(v)?)
                    });
                }
                "current" => {
                    let i: usize = v.parse().map_err(|_| format!("bad filter {v:?}"))?;
                    p.filter = (i < p.filters.len()).then_some(i);
                }
                "name" => p.name = dec(v)?,
                "folder" => p.folder = Some(dec_os(v)?.into()),
                "file" => p.file = Some(dec_os(v)?.into()),
                "files" => p.files.push(dec_os(v)?),
                _ => {}
            }
        }
        p.kind = kind.ok_or("no kind")?;
        Ok(p)
    }
}

impl Answer {
    /// The answer as lines: `ok` / `cancel`, the paths and filter, `end`.
    pub fn encode(&self) -> String {
        match self {
            Answer::Cancelled => "cancel\nend\n".into(),
            Answer::Chosen { paths, filter } => {
                let mut out = String::from("ok\n");
                for p in paths {
                    out.push_str(&format!("path {}\n", enc_path(p)));
                }
                if let Some(i) = filter {
                    out.push_str(&format!("filter {i}\n"));
                }
                out.push_str("end\n");
                out
            }
        }
    }

    /// Whether `text` holds a complete answer yet.
    pub fn complete(text: &str) -> bool {
        Answer::decode(text).is_ok()
    }

    /// Read the last complete answer in `text` (`ok`/`cancel` … `end`);
    /// lines outside it (a library's chatter) are ignored. A block with
    /// anything unexpected inside is no answer: never a wrong choice.
    pub fn decode(text: &str) -> Result<Answer, String> {
        let lines: Vec<&str> = text.lines().collect();
        let mut last = Err("no answer".to_string());
        for (i, l) in lines.iter().enumerate() {
            if *l != "ok" && *l != "cancel" {
                continue;
            }
            let Some(len) = lines[i + 1..].iter().position(|l| *l == "end") else {
                continue;
            };
            let block = Answer::block(l, &lines[i + 1..i + 1 + len]);
            if block.is_ok() || last.is_err() {
                last = block;
            }
        }
        last
    }

    fn block(head: &str, body: &[&str]) -> Result<Answer, String> {
        if head == "cancel" {
            return if body.is_empty() {
                Ok(Answer::Cancelled)
            } else {
                Err("unexpected lines after cancel".into())
            };
        }
        let mut paths = Vec::new();
        let mut filter = None;
        for l in body {
            let (k, v) = l.split_once(' ').unwrap_or((l, ""));
            match k {
                "path" => {
                    let p = PathBuf::from(dec_os(v)?);
                    if !p.is_absolute() {
                        return Err(format!("not an absolute path: {p:?}"));
                    }
                    paths.push(p);
                }
                "filter" => filter = Some(v.parse().map_err(|_| format!("bad filter {v:?}"))?),
                _ => return Err(format!("unexpected {l:?}")),
            }
        }
        if paths.is_empty() {
            return Err("nothing chosen".into());
        }
        Ok(Answer::Chosen { paths, filter })
    }
}

/// `file:///home/a/My%20notes.txt`: every byte but letters, digits,
/// `-._~` and `/` percent-encoded.
pub fn file_uri(p: &Path) -> String {
    format!("file://{}", enc_path(p))
}

/// Things that are installed rather than opened (spec §6).
pub fn is_installer(name: &str) -> bool {
    let n = name.to_lowercase();
    [".appimage", ".flatpakref", ".rpm"]
        .iter()
        .any(|e| n.ends_with(e))
}

/// Where Save opens, and the name in the field: the file being saved
/// again stays where it is; else the folder the app suggests; else
/// installers go to `~/Applications`, everything else to `~/Downloads`
/// (Home if there is none).
pub fn suggest_save(
    home: &Path,
    name: &str,
    file: Option<&Path>,
    folder: Option<&Path>,
) -> (PathBuf, String) {
    if let Some(f) = file
        && let (Some(dir), Some(n)) = (f.parent(), f.file_name())
        && f.is_absolute()
    {
        return (dir.to_path_buf(), n.to_string_lossy().into_owned());
    }
    if let Some(d) = folder
        && d.is_absolute()
        && d.is_dir()
    {
        return (d.to_path_buf(), name.to_string());
    }
    let downloads = home.join("Downloads");
    let dir = if is_installer(name) {
        home.join("Applications")
    } else if downloads.is_dir() {
        downloads
    } else {
        home.to_path_buf()
    };
    (dir, name.to_string())
}

/// Where SaveFiles' files go in `dir`: their own names, or "name (2)" when
/// taken there or by an earlier one (never an existing file). Names are
/// cut to their last part, so none leaves `dir`.
pub fn save_files_targets(dir: &Path, names: &[OsString]) -> Vec<PathBuf> {
    let mut taken: Vec<OsString> = Vec::new();
    names
        .iter()
        .map(|n| {
            let base = Path::new(n)
                .file_name()
                .filter(|b| !b.as_bytes().is_empty())
                .map_or_else(|| OsString::from("file"), OsStr::to_os_string);
            let free = free_name_among(dir, &base, false, &taken);
            taken.push(free.clone());
            dir.join(free)
        })
        .collect()
}

/// One of the app's extra questions ("Encoding: UTF-8 / Latin-1").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub id: String,
    pub label: String,
    pub options: Vec<(String, String)>,
    pub default: String,
}

/// The picker doesn't show the app's extra questions: each is answered
/// with its default (or its first option; a yes/no one with "false").
pub fn default_answers(questions: &[Question]) -> Vec<(String, String)> {
    questions
        .iter()
        .map(|q| {
            let v = if !q.default.is_empty() {
                q.default.clone()
            } else if let Some((id, _)) = q.options.first() {
                id.clone()
            } else {
                "false".into()
            };
            (q.id.clone(), v)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStringExt;

    fn odd() -> PathBuf {
        PathBuf::from(OsString::from_vec(b"/h/odd 100% #1?\n\xff.txt".to_vec()))
    }

    #[test]
    fn pick_round_trips_through_lines() {
        let p = Pick {
            kind: Kind::Save,
            title: "Save “Image”\nnow".into(),
            accept_label: Some("_Save".into()),
            multiple: true,
            filters: vec![
                Filter {
                    name: "Images".into(),
                    rules: vec![Rule::Glob("*.png".into()), Rule::Mime("image/*".into())],
                },
                Filter {
                    name: "All".into(),
                    rules: vec![Rule::Glob("*".into())],
                },
            ],
            filter: Some(1),
            name: "a b.png".into(),
            folder: Some("/h/Pictures".into()),
            file: Some(odd()),
            files: vec![OsString::from_vec(b"x\xfe".to_vec()), "y".into()],
        };
        let text = p.encode();
        assert_eq!(text.lines().count(), text.matches('\n').count());
        assert_eq!(Pick::decode(&text).unwrap(), p);
        assert!(Pick::decode("title x\n").is_err(), "no kind");
        assert!(Pick::decode("kind open\nfuture-key 1\n").is_ok());
    }

    #[test]
    fn answer_round_trips() {
        for a in [
            Answer::Cancelled,
            Answer::Chosen {
                paths: vec![odd(), "/h/b".into()],
                filter: Some(2),
            },
            Answer::Chosen {
                paths: vec!["/h".into()],
                filter: None,
            },
        ] {
            assert_eq!(Answer::decode(&a.encode()).unwrap(), a);
        }
    }

    #[test]
    fn garbage_answer_is_an_error() {
        for bad in [
            "",
            "yes\n",
            "ok\n",
            "ok\npath relative/x\n",
            "ok\npath /a\nrm -rf\nend\n",
            "ok\npath /a%zz\nend\n",
            "ok\nend\n",
            // Not complete: the picker died while writing.
            "ok\npath /a\n",
            "cancel\n",
        ] {
            assert!(Answer::decode(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn stray_lines_around_the_answer_are_ignored() {
        let a = Answer::Chosen {
            paths: vec!["/h/a".into()],
            filter: Some(1),
        };
        let noisy = format!(
            "libEGL warning: something\nok\n{}MESA: more noise\n",
            a.encode()
        );
        assert_eq!(Answer::decode(&noisy).unwrap(), a);
        // The last complete answer counts.
        let two = format!("{}{}", Answer::Cancelled.encode(), a.encode());
        assert_eq!(Answer::decode(&two).unwrap(), a);
        let broken_last = format!("{}ok\npath /b\n", a.encode());
        assert_eq!(Answer::decode(&broken_last).unwrap(), a);
        assert_eq!(
            Answer::decode("noise\ncancel\nend\n").unwrap(),
            Answer::Cancelled
        );
    }

    #[test]
    fn complete_says_when_an_answer_is_in() {
        assert!(!Answer::complete("ok\npath /a\n"));
        assert!(Answer::complete("x\nok\npath /a\nend\n"));
        assert!(
            !Answer::complete("ok\nend\n"),
            "an empty choice is no answer"
        );
    }

    #[test]
    fn file_uri_percent_encodes() {
        assert_eq!(file_uri(Path::new("/h/a-b_c.~d")), "file:///h/a-b_c.~d");
        assert_eq!(
            file_uri(&odd()),
            "file:///h/odd%20100%25%20%231%3F%0A%FF.txt"
        );
        assert_eq!(file_uri(Path::new("/h/é")), "file:///h/%C3%A9");
    }

    #[test]
    fn save_suggestion_installers_to_applications() {
        let h = tempfile::tempdir().unwrap();
        let home = h.path();
        // No Downloads: Home.
        assert_eq!(
            suggest_save(home, "a.pdf", None, None),
            (home.to_path_buf(), "a.pdf".into())
        );
        std::fs::create_dir(home.join("Downloads")).unwrap();
        assert_eq!(
            suggest_save(home, "a.pdf", None, None).0,
            home.join("Downloads")
        );
        for n in ["Krita.AppImage", "x.appimage", "app.flatpakref", "foo.RPM"] {
            assert_eq!(
                suggest_save(home, n, None, None).0,
                home.join("Applications"),
                "{n}"
            );
        }
        assert_eq!(
            suggest_save(home, "rpm-notes.txt", None, None).0,
            home.join("Downloads")
        );
    }

    #[test]
    fn save_suggestion_current_file_wins() {
        let h = tempfile::tempdir().unwrap();
        let f = h.path().join("Docs/essay.odt");
        assert_eq!(
            suggest_save(h.path(), "ignored.rpm", Some(&f), Some(h.path())),
            (h.path().join("Docs"), "essay.odt".into())
        );
        // A relative one is no use.
        assert_eq!(
            suggest_save(h.path(), "x.txt", Some(Path::new("essay.odt")), None).1,
            "x.txt"
        );
    }

    #[test]
    fn save_suggestion_takes_the_apps_folder() {
        // Chromium and Electron apps pass Save As as folder + name.
        let h = tempfile::tempdir().unwrap();
        let docs = h.path().join("Docs");
        std::fs::create_dir(&docs).unwrap();
        assert_eq!(
            suggest_save(h.path(), "x.rpm", None, Some(&docs)),
            (docs.clone(), "x.rpm".into())
        );
        // A folder that isn't there (or relative) is no use.
        let gone = h.path().join("gone");
        assert_eq!(
            suggest_save(h.path(), "x.rpm", None, Some(&gone)).0,
            h.path().join("Applications")
        );
        assert_eq!(
            suggest_save(h.path(), "x.txt", None, Some(Path::new("Docs"))).0,
            h.path().to_path_buf()
        );
    }

    #[test]
    fn save_files_never_name_an_existing_file() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("a.txt"), "").unwrap();
        let got = save_files_targets(
            d.path(),
            &[
                "a.txt".into(),
                "b.txt".into(),
                "b.txt".into(),
                "../../etc/c".into(),
                "".into(),
            ],
        );
        let names: Vec<_> = got
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["a (2).txt", "b.txt", "b (2).txt", "c", "file"]);
        assert!(got.iter().all(|p| p.parent() == Some(d.path())));
    }

    #[test]
    fn choices_answered_with_defaults() {
        let q = |id: &str, opts: &[&str], def: &str| Question {
            id: id.into(),
            label: id.into(),
            options: opts
                .iter()
                .map(|o| (o.to_string(), o.to_string()))
                .collect(),
            default: def.into(),
        };
        assert_eq!(
            default_answers(&[
                q("enc", &["utf8", "latin1"], "latin1"),
                q("fmt", &["png", "jpg"], ""),
                q("ro", &[], ""),
                q("ro2", &[], "true"),
            ]),
            [
                ("enc".to_string(), "latin1".to_string()),
                ("fmt".into(), "png".into()),
                ("ro".into(), "false".into()),
                ("ro2".into(), "true".into()),
            ]
        );
    }
}
