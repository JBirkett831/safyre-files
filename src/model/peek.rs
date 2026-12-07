//! Peek: a quick look inside a file without opening an app. Nothing a
//! file holds is ever run: pictures are decoded here by Rust decoders with
//! limits, a PDF's first page is drawn by `pdftoppm` (an argument vector,
//! a timeout, a private folder), and text is only read.

use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use super::install::{Cmd, Runner};

/// Text read at most.
pub const TEXT_BYTES: usize = 64 * 1024;
/// Lines kept, and characters in each.
pub const TEXT_LINES: usize = 300;
pub const LINE_CHARS: usize = 300;
/// Pictures bigger than this on disk are not decoded.
pub const MAX_FILE: u64 = 64 * 1024 * 1024;
/// Nor more pixels than this, or wider or taller than `MAX_SIDE`.
pub const MAX_PIXELS: u64 = 50_000_000;
pub const MAX_SIDE: u32 = 20_000;
/// SVG files bigger than this are not drawn.
pub const MAX_SVG: u64 = 4 * 1024 * 1024;
/// What Peek shows is at most this many pixels on its longest side.
pub const SHOW: u32 = 1024;
/// How long `pdftoppm` may take.
pub const PDF_TIME: Duration = Duration::from_secs(15);

/// What Peek shows.
#[derive(Debug, Clone, PartialEq)]
pub enum Peek {
    /// The first lines of a text file; `cut`: there is more.
    Text {
        lines: Vec<String>,
        cut: bool,
    },
    Picture(Arc<Picture>),
    /// Nothing to show, and why.
    Nothing(String),
}

/// Premultiplied RGBA pixels.
#[derive(PartialEq)]
pub struct Picture {
    /// Different for every picture made (the window keeps one texture).
    pub id: u64,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Picture #{} {}x{}", self.id, self.width, self.height)
    }
}

/// Look inside `path`. `scratch`: a folder of our own where a PDF's page
/// is drawn (a fresh private folder is made in it and removed).
pub fn peek(path: &Path, runner: &dyn Runner, scratch: &Path) -> Peek {
    // A decoder that trips over a hostile file must not take the window.
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| look(path, runner, scratch)))
        .unwrap_or_else(|_| Peek::Nothing(UNREADABLE.into()))
}

const UNREADABLE: &str = "Couldn't read this file";
const TOO_BIG: &str = "This picture is too big to peek at";

fn nothing(why: &str) -> Peek {
    Peek::Nothing(why.into())
}

fn look(path: &Path, runner: &dyn Runner, scratch: &Path) -> Peek {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    const NOT_A_FILE: &str = "Peek looks inside files only";
    // Only regular files are opened at all: opening a device can do
    // things (reset a board on a serial port, rewind a tape).
    match std::fs::metadata(path) {
        Ok(m) if m.is_file() => {}
        Ok(_) => return nothing(NOT_A_FILE),
        Err(_) => return nothing(UNREADABLE),
    }
    let before = std::fs::metadata(path).ok();
    // Non-blocking and no terminal taken over, in case it was swapped
    // for something else since; then checked to be what was looked at.
    let flags = rustix::fs::OFlags::NONBLOCK | rustix::fs::OFlags::NOCTTY;
    let Ok(mut file) = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits() as i32)
        .open(path)
    else {
        return nothing(UNREADABLE);
    };
    let Ok(meta) = file.metadata() else {
        return nothing(UNREADABLE);
    };
    let same = before.is_some_and(|b| b.dev() == meta.dev() && b.ino() == meta.ino());
    if !meta.is_file() || !same {
        return nothing(NOT_A_FILE);
    }
    let mut head = Vec::new();
    if (&mut file).take(24).read_to_end(&mut head).is_err() {
        return nothing(UNREADABLE);
    }
    let svg = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("svg"));
    if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        if meta.len() > MAX_FILE {
            return nothing(TOO_BIG);
        }
        png_picture(file, &head)
    } else if head.starts_with(&[0xff, 0xd8, 0xff]) {
        if meta.len() > MAX_FILE {
            return nothing(TOO_BIG);
        }
        jpeg_picture(file, head)
    } else if head.starts_with(b"%PDF-") {
        pdf_page(path, runner, scratch)
    } else if svg {
        if meta.len() > MAX_SVG || head.starts_with(&[0x1f, 0x8b]) {
            return nothing(TOO_BIG);
        }
        svg_picture(file, head)
    } else if head.starts_with(b"GIF8") || head.get(8..12) == Some(b"WEBP") {
        nothing("Peek can't show this kind of picture yet")
    } else {
        text(file, head)
    }
}

fn text(file: std::fs::File, mut bytes: Vec<u8>) -> Peek {
    if file
        .take((TEXT_BYTES + 1 - bytes.len()) as u64)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return nothing(UNREADABLE);
    }
    let mut cut = bytes.len() > TEXT_BYTES;
    bytes.truncate(TEXT_BYTES);
    if bytes.contains(&0) {
        return nothing("Peek can't show what is inside this file");
    }
    let text = String::from_utf8_lossy(&bytes);
    let mut lines = Vec::new();
    for line in text.lines() {
        if lines.len() == TEXT_LINES {
            cut = true;
            break;
        }
        lines.push(clean_line(line));
    }
    Peek::Text { lines, cut }
}

/// A line as it may be shown: tabs as four spaces; control characters and
/// marks that turn text around (which could disguise it) taken out.
fn clean_line(line: &str) -> String {
    let turning = |c: char| matches!(c, '\u{200e}' | '\u{200f}' | '\u{061c}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    let mut out = String::new();
    for c in line.chars() {
        if c == '\t' {
            out.push_str("    ");
        } else if !c.is_control() && !turning(c) {
            out.push(c);
        }
    }
    out.chars().take(LINE_CHARS).collect()
}

fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Whether a picture this size may be decoded.
fn fits(w: u64, h: u64) -> bool {
    w > 0 && h > 0 && w <= MAX_SIDE as u64 && h <= MAX_SIDE as u64 && w * h <= MAX_PIXELS
}

/// Premultiply straight RGBA and scale it down to at most `SHOW` pixels on
/// its longest side (each pixel the average of those it covers).
fn finish(w: u32, h: u32, mut rgba: Vec<u8>) -> Peek {
    for p in rgba.as_chunks_mut::<4>().0 {
        let a = p[3] as u16;
        for c in &mut p[..3] {
            *c = ((*c as u16 * a + 127) / 255) as u8;
        }
    }
    let long = w.max(h);
    if long <= SHOW {
        return picture(w, h, rgba);
    }
    let ow = ((w as u64 * SHOW as u64) / long as u64).max(1) as u32;
    let oh = ((h as u64 * SHOW as u64) / long as u64).max(1) as u32;
    let mut out = vec![0u8; (ow * oh * 4) as usize];
    for oy in 0..oh {
        let y0 = (oy as u64 * h as u64 / oh as u64) as u32;
        let y1 = (((oy + 1) as u64 * h as u64 / oh as u64) as u32).max(y0 + 1);
        for ox in 0..ow {
            let x0 = (ox as u64 * w as u64 / ow as u64) as u32;
            let x1 = (((ox + 1) as u64 * w as u64 / ow as u64) as u32).max(x0 + 1);
            let mut sum = [0u64; 4];
            for y in y0..y1 {
                let row = (y * w) as usize * 4;
                for x in x0..x1 {
                    let i = row + x as usize * 4;
                    for (k, s) in sum.iter_mut().enumerate() {
                        *s += rgba[i + k] as u64;
                    }
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as u64;
            let o = ((oy * ow + ox) * 4) as usize;
            for k in 0..4 {
                out[o + k] = ((sum[k] + n / 2) / n) as u8;
            }
        }
    }
    picture(ow, oh, out)
}

fn picture(width: u32, height: u32, rgba: Vec<u8>) -> Peek {
    Peek::Picture(Arc::new(Picture {
        id: next_id(),
        width,
        height,
        rgba,
    }))
}

fn png_picture(file: std::fs::File, head: &[u8]) -> Peek {
    // The size is in the header: checked before anything is decoded.
    let be = |r: std::ops::Range<usize>| {
        head.get(r)
            .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as u64)
    };
    match (head.get(12..16), be(16..20), be(20..24)) {
        (Some(b"IHDR"), Some(w), Some(h)) if fits(w, h) => {}
        (Some(b"IHDR"), Some(_), Some(_)) => return nothing(TOO_BIG),
        _ => return nothing(UNREADABLE),
    }
    let mut data = head.to_vec();
    if file.take(MAX_FILE).read_to_end(&mut data).is_err() {
        return nothing(UNREADABLE);
    }
    png_bytes_picture(&data).unwrap_or_else(|| nothing(UNREADABLE))
}

fn png_bytes_picture(data: &[u8]) -> Option<Peek> {
    let limits = png::Limits {
        bytes: (MAX_PIXELS * 8) as usize,
    };
    let mut decoder = png::Decoder::new_with_limits(data, limits);
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let (w, h) = (reader.info().width, reader.info().height);
    if !fits(w as u64, h as u64) {
        return Some(nothing(TOO_BIG));
    }
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    let px = &buf[..info.buffer_size()];
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    match info.color_type {
        png::ColorType::Rgba => rgba.extend_from_slice(px),
        png::ColorType::Rgb => px
            .as_chunks::<3>()
            .0
            .iter()
            .for_each(|p| rgba.extend_from_slice(&[p[0], p[1], p[2], 255])),
        png::ColorType::GrayscaleAlpha => px
            .as_chunks::<2>()
            .0
            .iter()
            .for_each(|p| rgba.extend_from_slice(&[p[0], p[0], p[0], p[1]])),
        png::ColorType::Grayscale => px
            .iter()
            .for_each(|&p| rgba.extend_from_slice(&[p, p, p, 255])),
        png::ColorType::Indexed => return None,
    }
    if rgba.len() != (w * h * 4) as usize {
        return None;
    }
    Some(finish(w, h, rgba))
}

fn jpeg_picture(file: std::fs::File, mut data: Vec<u8>) -> Peek {
    use zune_jpeg::zune_core::{colorspace::ColorSpace, options::DecoderOptions};
    if file.take(MAX_FILE).read_to_end(&mut data).is_err() {
        return nothing(UNREADABLE);
    }
    let options = DecoderOptions::default()
        .set_max_width(MAX_SIDE as usize)
        .set_max_height(MAX_SIDE as usize)
        .set_strict_mode(true)
        .jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut d = zune_jpeg::JpegDecoder::new_with_options(&data[..], options);
    if d.decode_headers().is_err() {
        return nothing(UNREADABLE);
    }
    let Some(info) = d.info() else {
        return nothing(UNREADABLE);
    };
    let (w, h) = (info.width as u32, info.height as u32);
    if !fits(w as u64, h as u64) {
        return nothing(TOO_BIG);
    }
    match d.decode() {
        Ok(px) if px.len() == (w * h * 4) as usize => finish(w, h, px),
        _ => nothing(UNREADABLE),
    }
}

fn svg_picture(file: std::fs::File, mut data: Vec<u8>) -> Peek {
    use resvg::{tiny_skia, usvg};
    if file.take(MAX_SVG).read_to_end(&mut data).is_err() {
        return nothing(UNREADABLE);
    }
    // Only what the drawing itself says: no other files, no embedded
    // pictures (they would be decoded without our limits).
    let options = usvg::Options {
        resources_dir: None,
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..usvg::Options::default()
    };
    let Ok(tree) = usvg::Tree::from_data(&data, &options) else {
        return nothing(UNREADABLE);
    };
    let size = tree.size();
    let scale = SHOW as f32 / size.width().max(size.height());
    let w = ((size.width() * scale).round() as u32).clamp(1, SHOW);
    let h = ((size.height() * scale).round() as u32).clamp(1, SHOW);
    let Some(mut pixmap) = tiny_skia::Pixmap::new(w, h) else {
        return nothing(UNREADABLE);
    };
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    // tiny-skia's pixels are premultiplied already.
    picture(w, h, pixmap.take())
}

fn pdf_page(path: &Path, runner: &dyn Runner, scratch: &Path) -> Peek {
    use std::os::unix::fs::DirBuilderExt;
    // Every name is passed whole; a path that could look like an option
    // never reaches pdftoppm.
    let Ok(path) = std::path::absolute(path) else {
        return nothing(UNREADABLE);
    };
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = scratch.join(format!(
        ".peek-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    if std::fs::DirBuilder::new().mode(0o700).create(&dir).is_err() {
        return nothing(UNREADABLE);
    }
    let out: PathBuf = dir.join("page");
    let cmd = Cmd::new(
        "pdftoppm",
        [
            "-f".into(),
            "1".into(),
            "-l".into(),
            "1".into(),
            "-singlefile".into(),
            "-png".into(),
            "-scale-to".into(),
            SHOW.to_string().into(),
            path.into_os_string(),
            out.clone().into_os_string(),
        ]
        .into_iter()
        .collect::<Vec<std::ffi::OsString>>(),
    )
    .timeout(PDF_TIME)
    .cwd(&dir);
    let peek = match runner.run(&cmd, &mut |_| {}) {
        Err(_) => nothing("Peeking at PDFs needs pdftoppm"),
        Ok(done) if !done.ok() => nothing("Couldn't draw this PDF"),
        Ok(_) => {
            let page = out.with_extension("png");
            match std::fs::File::open(&page) {
                Ok(f) if f.metadata().is_ok_and(|m| m.len() <= MAX_FILE) => {
                    let mut data = Vec::new();
                    match f.take(MAX_FILE).read_to_end(&mut data) {
                        Ok(_) => png_bytes_picture(&data)
                            .unwrap_or_else(|| nothing("Couldn't draw this PDF")),
                        Err(_) => nothing("Couldn't draw this PDF"),
                    }
                }
                _ => nothing("Couldn't draw this PDF"),
            }
        }
    };
    let _ = std::fs::remove_dir_all(&dir);
    peek
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::install::run::fake::FakeRunner;
    use std::fs;

    fn png_bytes(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut e = png::Encoder::new(&mut out, w, h);
            e.set_color(png::ColorType::Rgba);
            e.set_depth(png::BitDepth::Eight);
            let mut wr = e.write_header().unwrap();
            wr.write_image_data(rgba).unwrap();
        }
        out
    }

    fn picture(p: Peek) -> Arc<Picture> {
        match p {
            Peek::Picture(p) => p,
            other => panic!("not a picture: {other:?}"),
        }
    }

    fn nothing() -> FakeRunner {
        FakeRunner::default()
    }

    #[test]
    fn text_peek_is_bounded_and_clean() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("notes.txt");
        let mut text = String::from("first\tline\r\n\u{202e}evil\u{1b}[31m\n");
        text.push_str(&"x".repeat(1000));
        text.push('\n');
        for i in 0..5000 {
            text.push_str(&format!("line {i}\n"));
        }
        fs::write(&f, &text).unwrap();
        let Peek::Text { lines, cut } = peek(&f, &nothing(), d.path()) else {
            panic!("text")
        };
        assert_eq!(lines[0], "first    line");
        assert_eq!(lines[1], "evil[31m", "control and direction marks go");
        assert_eq!(lines[2].chars().count(), LINE_CHARS);
        assert_eq!(lines.len(), TEXT_LINES);
        assert!(cut);
        let short = d.path().join("short");
        fs::write(&short, "a\nb").unwrap();
        assert_eq!(
            peek(&short, &nothing(), d.path()),
            Peek::Text {
                lines: vec!["a".into(), "b".into()],
                cut: false
            }
        );
    }

    #[test]
    fn binary_is_not_text() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("prog");
        fs::write(&f, b"\x7fELF\x02\x01\x01\0\0\0\0").unwrap();
        assert!(matches!(peek(&f, &nothing(), d.path()), Peek::Nothing(_)));
        assert!(matches!(
            peek(d.path(), &nothing(), d.path()),
            Peek::Nothing(_)
        ));
        assert!(matches!(
            peek(&d.path().join("gone"), &nothing(), d.path()),
            Peek::Nothing(_)
        ));
    }

    #[test]
    fn png_peek_scaled_down() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("wide picture.png");
        let (w, h) = (2048, 4);
        let mut px = Vec::new();
        for _ in 0..w * h {
            px.extend_from_slice(&[255, 0, 0, 255]);
        }
        fs::write(&f, png_bytes(w, h, &px)).unwrap();
        let p = picture(peek(&f, &nothing(), d.path()));
        assert_eq!((p.width, p.height), (SHOW, 2));
        assert_eq!(&p.rgba[..4], &[255, 0, 0, 255]);
        // Half transparent: premultiplied.
        fs::write(&f, png_bytes(1, 1, &[200, 100, 0, 128])).unwrap();
        let p2 = picture(peek(&f, &nothing(), d.path()));
        assert_eq!(p2.rgba, [100, 50, 0, 128]);
        assert_ne!(p.id, p2.id);
    }

    #[test]
    fn huge_png_refused_before_decoding() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("bomb.png");
        // A real header claiming 30000 x 30000, then nothing.
        let mut bytes = png_bytes(1, 1, &[0, 0, 0, 0]);
        // IHDR width/height live at bytes 16..24; the CRC no longer fits,
        // so make a fresh one by encoding the header ourselves.
        bytes.truncate(8);
        let mut ihdr = b"IHDR".to_vec();
        ihdr.extend_from_slice(&30000u32.to_be_bytes());
        ihdr.extend_from_slice(&30000u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        bytes.extend_from_slice(&13u32.to_be_bytes());
        bytes.extend_from_slice(&ihdr);
        bytes.extend_from_slice(&crc32(&ihdr).to_be_bytes());
        fs::write(&f, bytes).unwrap();
        assert_eq!(
            peek(&f, &nothing(), d.path()),
            Peek::Nothing("This picture is too big to peek at".into())
        );
    }

    fn crc32(data: &[u8]) -> u32 {
        let mut c = 0xffff_ffffu32;
        for &b in data {
            c ^= b as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xedb8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
        }
        !c
    }

    #[test]
    fn jpeg_peek() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("photo.JPG");
        fs::write(
            &f,
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/data/red-blue.jpg"
            )),
        )
        .unwrap();
        let p = picture(peek(&f, &nothing(), d.path()));
        assert_eq!((p.width, p.height), (40, 20));
        let at = |x: usize, y: usize| &p.rgba[(y * 40 + x) * 4..(y * 40 + x) * 4 + 4];
        assert!(
            at(5, 10)[0] > 200 && at(5, 10)[2] < 60,
            "red {:?}",
            at(5, 10)
        );
        assert!(
            at(35, 10)[2] > 200 && at(35, 10)[0] < 60,
            "blue {:?}",
            at(35, 10)
        );
        // Cut short: refused, never a panic.
        let bytes = fs::read(&f).unwrap();
        fs::write(&f, &bytes[..200]).unwrap();
        assert!(matches!(peek(&f, &nothing(), d.path()), Peek::Nothing(_)));
    }

    #[test]
    fn svg_peek_no_external_files() {
        let d = tempfile::tempdir().unwrap();
        let secret = d.path().join("secret.png");
        fs::write(&secret, png_bytes(1, 1, &[0, 255, 0, 255])).unwrap();
        let f = d.path().join("drawing.svg");
        fs::write(
            &f,
            format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="20" height="10"><rect width="10" height="10" fill="red"/><image x="10" width="10" height="10" xlink:href="{}"/></svg>"#,
                secret.display()
            ),
        )
        .unwrap();
        let p = picture(peek(&f, &nothing(), d.path()));
        assert_eq!(p.width, 2 * p.height);
        let w = p.width as usize;
        let at = |x: usize, y: usize| &p.rgba[(y * w + x) * 4..(y * w + x) * 4 + 4];
        assert_eq!(at(w / 4, p.height as usize / 2), &[255, 0, 0, 255]);
        assert_eq!(
            at(3 * w / 4, p.height as usize / 2)[3],
            0,
            "the file wasn't read"
        );
    }

    #[test]
    fn pdf_peek_through_runner() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("-rf; $(boom) report.pdf");
        fs::write(&f, "%PDF-1.4\n...").unwrap();
        let runner = FakeRunner::default();
        let page = png_bytes(2, 1, &[0, 0, 0, 255, 255, 255, 255, 255]);
        runner.on_do("pdftoppm", 0, "", move |cmd| {
            let out = PathBuf::from(cmd.args.last().unwrap());
            fs::write(out.with_extension("png"), &page).unwrap();
        });
        let p = picture(peek(&f, &runner, d.path()));
        assert_eq!((p.width, p.height), (2, 1));
        let calls = runner.calls.lock().unwrap().clone();
        assert_eq!(calls.len(), 1);
        let c = &calls[0];
        assert_eq!(c.program, "pdftoppm");
        assert_eq!(c.timeout, Some(PDF_TIME));
        let args: Vec<String> = c
            .args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            &args[..args.len() - 2],
            [
                "-f",
                "1",
                "-l",
                "1",
                "-singlefile",
                "-png",
                "-scale-to",
                "1024"
            ]
        );
        assert_eq!(args[args.len() - 2], f.to_string_lossy(), "the name, whole");
        // Its private folder is gone afterwards.
        let left: Vec<_> = fs::read_dir(d.path())
            .unwrap()
            .flatten()
            .filter(|e| e.path() != f)
            .collect();
        assert!(left.is_empty(), "{left:?}");
    }

    #[test]
    fn pdf_failure_says_so() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("broken.pdf");
        fs::write(&f, "%PDF-1.4\n").unwrap();
        let runner = FakeRunner::default();
        runner.on("pdftoppm", 1, "");
        assert_eq!(
            peek(&f, &runner, d.path()),
            Peek::Nothing("Couldn't draw this PDF".into())
        );
        // No pdftoppm at all.
        assert_eq!(
            peek(&f, &FakeRunner::default(), d.path()),
            Peek::Nothing("Peeking at PDFs needs pdftoppm".into())
        );
    }

    #[test]
    fn fifo_never_blocks() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("pipe.txt");
        rustix::fs::mkfifoat(rustix::fs::CWD, &f, rustix::fs::Mode::from(0o600)).unwrap();
        assert!(matches!(peek(&f, &nothing(), d.path()), Peek::Nothing(_)));
    }

    #[test]
    fn real_pdftoppm_reads_a_made_pdf() {
        if !crate::model::apps::in_path("pdftoppm") {
            eprintln!("pdftoppm missing: skipped");
            return;
        }
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("one page.pdf");
        let content = "0 0 0 rg 10 10 80 30 re f";
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 50] /Contents 4 0 R >>".to_string(),
            format!(
                "<< /Length {} >>\nstream\n{content}\nendstream",
                content.len()
            ),
        ];
        let mut pdf = String::from("%PDF-1.4\n");
        let mut offsets = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.push_str(&format!("{} 0 obj\n{o}\nendobj\n", i + 1));
        }
        let xref = pdf.len();
        pdf.push_str(&format!(
            "xref\n0 {}\n0000000000 65535 f \n",
            objs.len() + 1
        ));
        for o in offsets {
            pdf.push_str(&format!("{o:010} 00000 n \n"));
        }
        pdf.push_str(&format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objs.len() + 1
        ));
        fs::write(&f, pdf).unwrap();
        let runner = crate::model::install::SystemRunner;
        let p = picture(peek(&f, &runner, d.path()));
        assert_eq!((p.width, p.height), (SHOW, SHOW / 2));
        let w = p.width as usize;
        let at = |x: usize, y: usize| p.rgba[(y * w + x) * 4];
        assert!(at(w / 2, p.height as usize / 2) < 30, "the black box");
        assert!(at(2, 2) > 220, "white page");
    }
}
