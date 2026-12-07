//! The portal's `a{sv}` options in, its results out. Unknown keys and
//! values of the wrong type are ignored: a picker always opens.

use std::{collections::HashMap, ffi::OsString, os::unix::ffi::OsStringExt, path::PathBuf};

use zbus::zvariant::{OwnedValue, Value};

use super::pick::{Kind, Pick, Question};
use crate::model::mime::{Filter, Rule};

/// Which portal method asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    OpenFile,
    SaveFile,
    SaveFiles,
}

pub type Options = HashMap<String, OwnedValue>;

fn get<T>(o: &Options, key: &str) -> Option<T>
where
    T: TryFrom<OwnedValue>,
{
    T::try_from(o.get(key)?.try_clone().ok()?).ok()
}

/// A `filters` entry, `(name, [(0 = glob | 1 = mime, text)])`.
type Wire = (String, Vec<(u32, String)>);

fn filter_from(w: Wire) -> Filter {
    Filter {
        name: w.0,
        rules: w
            .1
            .into_iter()
            .filter_map(|(k, s)| match k {
                0 => Some(Rule::Glob(s)),
                1 => Some(Rule::Mime(s)),
                _ => None,
            })
            .collect(),
    }
}

fn filter_to(f: &Filter) -> Wire {
    (
        f.name.clone(),
        f.rules
            .iter()
            .map(|r| match r {
                Rule::Glob(g) => (0, g.clone()),
                Rule::Mime(m) => (1, m.clone()),
            })
            .collect(),
    )
}

/// A path sent as a NUL-terminated byte string.
fn path_from(bytes: Vec<u8>) -> Option<PathBuf> {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let mut bytes = bytes;
    bytes.truncate(end);
    (!bytes.is_empty()).then(|| PathBuf::from(OsString::from_vec(bytes)))
}

/// The request for the picker, and the app's extra questions.
pub fn parse(method: Method, title: &str, o: &Options) -> (Pick, Vec<Question>) {
    let flag = |k: &str| get::<bool>(o, k).unwrap_or(false);
    let kind = match method {
        Method::OpenFile if flag("directory") => Kind::Folder,
        Method::OpenFile => Kind::Open,
        Method::SaveFile => Kind::Save,
        Method::SaveFiles => Kind::SaveFiles,
    };
    let mut filters: Vec<Filter> = get::<Vec<Wire>>(o, "filters")
        .unwrap_or_default()
        .into_iter()
        .map(filter_from)
        .filter(|f| !f.rules.is_empty())
        .collect();
    // The filter to start with; alone (no list) it applies unconditionally.
    let filter = get::<Wire>(o, "current_filter")
        .map(filter_from)
        .filter(|f| !f.rules.is_empty())
        .map(|cur| match filters.iter().position(|f| *f == cur) {
            Some(i) => i,
            None => {
                filters.push(cur);
                filters.len() - 1
            }
        })
        .or((!filters.is_empty()).then_some(0));
    let questions = get::<Vec<(String, String, Vec<(String, String)>, String)>>(o, "choices")
        .unwrap_or_default()
        .into_iter()
        .map(|(id, label, options, default)| Question {
            id,
            label,
            options,
            default,
        })
        .collect();
    let pick = Pick {
        kind,
        title: title.to_string(),
        accept_label: get::<String>(o, "accept_label").filter(|s| !s.is_empty()),
        // Saving one file is one file.
        multiple: method == Method::OpenFile && flag("multiple"),
        filters: if kind == Kind::Open || kind == Kind::Save {
            filters
        } else {
            Vec::new()
        },
        filter: if kind == Kind::Open || kind == Kind::Save {
            filter
        } else {
            None
        },
        name: if method == Method::SaveFile {
            get::<String>(o, "current_name").unwrap_or_default()
        } else {
            String::new()
        },
        folder: get::<Vec<u8>>(o, "current_folder").and_then(path_from),
        file: if method == Method::SaveFile {
            get::<Vec<u8>>(o, "current_file").and_then(path_from)
        } else {
            None
        },
        files: if method == Method::SaveFiles {
            get::<Vec<Vec<u8>>>(o, "files")
                .unwrap_or_default()
                .into_iter()
                .filter_map(path_from)
                .map(PathBuf::into_os_string)
                .collect()
        } else {
            Vec::new()
        },
    };
    (pick, questions)
}

fn owned<'a>(v: impl Into<Value<'a>>) -> OwnedValue {
    OwnedValue::try_from(v.into()).expect("no file descriptors in plain values")
}

/// The results of a chosen answer: `uris`, and `choices` / `current_filter`
/// when the app sent them.
pub fn results(
    pick: &Pick,
    questions: &[Question],
    uris: Vec<String>,
    filter: Option<usize>,
) -> HashMap<String, OwnedValue> {
    let mut r = HashMap::new();
    r.insert("uris".to_string(), owned(uris));
    if !questions.is_empty() {
        r.insert(
            "choices".to_string(),
            owned(super::pick::default_answers(questions)),
        );
    }
    if let Some(f) = filter.and_then(|i| pick.filters.get(i)) {
        r.insert("current_filter".to_string(), owned(filter_to(f)));
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(v: Vec<(&str, Value<'static>)>) -> Options {
        v.into_iter()
            .map(|(k, v)| (k.to_string(), owned(v)))
            .collect()
    }

    fn wire(name: &str, rules: &[(u32, &str)]) -> Wire {
        (
            name.into(),
            rules.iter().map(|(k, s)| (*k, s.to_string())).collect(),
        )
    }

    #[test]
    fn open_options_parsed() {
        let o = opts(vec![
            ("accept_label", Value::from("_Upload")),
            ("modal", Value::from(true)),
            (
                "filters",
                Value::from(vec![
                    wire("Images", &[(0, "*.png"), (1, "image/*")]),
                    wire("Text", &[(1, "text/plain")]),
                    wire("Odd", &[(7, "?")]),
                ]),
            ),
            ("current_name", Value::from("ignored.txt")),
        ]);
        let (p, q) = parse(Method::OpenFile, "Open Image", &o);
        assert_eq!(p.kind, Kind::Open);
        assert_eq!(p.title, "Open Image");
        assert_eq!(p.accept_label.as_deref(), Some("_Upload"));
        assert!(!p.multiple);
        assert_eq!(
            p.filters.len(),
            2,
            "a filter with no rule we know is left out"
        );
        assert_eq!(
            p.filters[0].rules,
            [Rule::Glob("*.png".into()), Rule::Mime("image/*".into())]
        );
        assert_eq!(p.filter, Some(0));
        assert_eq!(p.name, "");
        assert!(q.is_empty());
    }

    #[test]
    fn folder_and_multiple() {
        let o = opts(vec![
            ("directory", Value::from(true)),
            ("multiple", Value::from(true)),
            (
                "filters",
                Value::from(vec![wire("Images", &[(0, "*.png")])]),
            ),
        ]);
        let (p, _) = parse(Method::OpenFile, "", &o);
        assert_eq!(p.kind, Kind::Folder);
        assert!(p.multiple);
        assert!(p.filters.is_empty(), "folders aren't filtered");
        let (p, _) = parse(Method::SaveFile, "", &o);
        assert_eq!(p.kind, Kind::Save);
        assert!(!p.multiple);
    }

    #[test]
    fn current_filter_alone_applies() {
        let o = opts(vec![(
            "current_filter",
            Value::from(wire("PDF", &[(1, "application/pdf")])),
        )]);
        let (p, _) = parse(Method::OpenFile, "", &o);
        assert_eq!(p.filters.len(), 1);
        assert_eq!(p.filter, Some(0));
    }

    #[test]
    fn current_filter_matched_into_list() {
        let o = opts(vec![
            (
                "filters",
                Value::from(vec![
                    wire("Images", &[(0, "*.png")]),
                    wire("PDF", &[(1, "application/pdf")]),
                ]),
            ),
            (
                "current_filter",
                Value::from(wire("PDF", &[(1, "application/pdf")])),
            ),
        ]);
        assert_eq!(parse(Method::SaveFile, "", &o).0.filter, Some(1));
        let o2 = opts(vec![
            (
                "filters",
                Value::from(vec![wire("Images", &[(0, "*.png")])]),
            ),
            ("current_filter", Value::from(wire("Other", &[(0, "*.x")]))),
        ]);
        let (p, _) = parse(Method::OpenFile, "", &o2);
        assert_eq!(p.filters.len(), 2, "an unlisted current filter is added");
        assert_eq!(p.filter, Some(1));
    }

    #[test]
    fn byte_paths_strip_nul() {
        let o = opts(vec![
            ("current_name", Value::from("report.pdf")),
            ("current_folder", Value::from(b"/h/Docs\0".to_vec())),
            (
                "current_file",
                Value::from(b"/h/Docs/old \xff.pdf\0".to_vec()),
            ),
            (
                "files",
                Value::from(vec![b"a.txt\0".to_vec(), b"\0".to_vec(), b"b.txt".to_vec()]),
            ),
        ]);
        let (p, _) = parse(Method::SaveFile, "", &o);
        assert_eq!(p.name, "report.pdf");
        assert_eq!(p.folder, Some(PathBuf::from("/h/Docs")));
        assert_eq!(
            p.file,
            Some(PathBuf::from(OsString::from_vec(
                b"/h/Docs/old \xff.pdf".to_vec()
            )))
        );
        assert!(p.files.is_empty(), "files only for SaveFiles");
        let (p, _) = parse(Method::SaveFiles, "", &o);
        assert_eq!(p.files, [OsString::from("a.txt"), OsString::from("b.txt")]);
        assert_eq!(p.name, "");
        assert_eq!(p.file, None);
    }

    #[test]
    fn wrong_types_ignored() {
        let o = opts(vec![
            ("multiple", Value::from("yes")),
            ("directory", Value::from(1u32)),
            ("filters", Value::from("*.png")),
            ("current_folder", Value::from("/h")),
            ("choices", Value::from(3i32)),
            ("whatever", Value::from(true)),
        ]);
        let (p, q) = parse(Method::OpenFile, "t", &o);
        assert_eq!(p.kind, Kind::Open);
        assert!(!p.multiple && p.filters.is_empty() && p.folder.is_none() && q.is_empty());
    }

    #[test]
    fn results_have_uris_filter_choices() {
        let o = opts(vec![
            (
                "filters",
                Value::from(vec![
                    wire("Images", &[(0, "*.png")]),
                    wire("PDF", &[(1, "application/pdf")]),
                ]),
            ),
            (
                "choices",
                Value::from(vec![(
                    "enc".to_string(),
                    "Encoding".to_string(),
                    vec![("utf8".to_string(), "UTF-8".to_string())],
                    String::new(),
                )]),
            ),
        ]);
        let (p, q) = parse(Method::OpenFile, "", &o);
        assert_eq!(q.len(), 1);
        let r = results(&p, &q, vec!["file:///h/a".into()], Some(1));
        assert_eq!(get::<Vec<String>>(&r, "uris").unwrap(), ["file:///h/a"]);
        assert_eq!(
            get::<Vec<(String, String)>>(&r, "choices").unwrap(),
            [("enc".to_string(), "utf8".to_string())]
        );
        assert_eq!(
            get::<Wire>(&r, "current_filter").unwrap(),
            wire("PDF", &[(1, "application/pdf")])
        );
        let r = results(&p, &[], vec![], None);
        assert!(!r.contains_key("choices") && !r.contains_key("current_filter"));
        assert_eq!(r["uris"].value_signature(), "as");
    }
}
