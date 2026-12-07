//! `safyre-files [FOLDER]`: open Safyre Files at Home, or in FOLDER.

use std::path::PathBuf;

fn main() {
    let mut start = None;
    for arg in std::env::args_os().skip(1) {
        match arg.to_str() {
            Some("-h" | "--help") => {
                println!("usage: safyre-files [FOLDER]");
                return;
            }
            _ => {
                let p = PathBuf::from(arg);
                start = Some(std::fs::canonicalize(&p).unwrap_or(p));
            }
        }
    }
    if let Err(e) = safyre_files::app::run(start) {
        eprintln!("safyre-files: {e:#}");
        std::process::exit(1);
    }
}
