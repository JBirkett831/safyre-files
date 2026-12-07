//! `safyre-files [FOLDER]`: open Safyre Files at Home, or in FOLDER.
//! `safyre-files --portal`: the system file chooser (a D-Bus service).
//! `safyre-files --pick`: one picker window; the request comes on stdin and
//! the answer goes to stdout (the portal starts these).

use std::path::PathBuf;

const USAGE: &str = "usage: safyre-files [FOLDER] | --portal | --pick";

fn main() {
    let mut start = None;
    for arg in std::env::args_os().skip(1) {
        match arg.to_str() {
            Some("-h" | "--help") => {
                println!("{USAGE}");
                return;
            }
            Some("--portal") => exit_on(safyre_files::portal::service::run()),
            Some("--pick") => exit_on(safyre_files::app::run_picker()),
            Some(s) if s.starts_with("--") => {
                eprintln!("safyre-files: unknown option {s}\n{USAGE}");
                std::process::exit(2);
            }
            _ => {
                let p = PathBuf::from(arg);
                start = Some(std::fs::canonicalize(&p).unwrap_or(p));
            }
        }
    }
    exit_on(safyre_files::app::run(start));
}

fn exit_on(r: anyhow::Result<()>) -> ! {
    if let Err(e) = r {
        eprintln!("safyre-files: {e:#}");
        std::process::exit(1);
    }
    std::process::exit(0);
}
