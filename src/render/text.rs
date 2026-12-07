//! Text drawn with Inter (Safyre's font) through fontdue, rasterised at the
//! screen's real pixel size so it stays sharp. Strings are cached.

use std::{collections::HashMap, path::Path, process::Command};

/// Where Safyre installs Inter.
const INTER: &str = "/usr/share/fonts/rsms-inter-fonts/Inter-Regular.ttf";
const MAX_CACHED: usize = 512;

/// A rasterised string: white RGBA pixels with coverage in alpha.
pub struct Raster {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

pub struct Fonts {
    font: Option<fontdue::Font>,
}

impl Fonts {
    /// Inter, or whatever fontconfig calls "sans". With no font, no text.
    pub fn load() -> Fonts {
        let path = if Path::new(INTER).is_file() {
            Some(INTER.to_string())
        } else {
            Command::new("fc-match")
                .args(["-f", "%{file}", "sans"])
                .output()
                .ok()
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .filter(|p| Path::new(p).is_file())
        };
        let font = path.and_then(|p| {
            let bytes = std::fs::read(&p).ok()?;
            fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default()).ok()
        });
        if font.is_none() {
            eprintln!("safyre-files: no font found, names won't show");
        }
        Fonts { font }
    }

    /// `text` at `px` physical pixels.
    pub fn raster(&self, text: &str, px: f32) -> Option<Raster> {
        let font = self.font.as_ref()?;
        let lm = font.horizontal_line_metrics(px)?;
        let baseline = lm.ascent.ceil() + 1.0;
        let height = (lm.ascent - lm.descent).ceil() as usize + 2;
        let mut width = 0.0;
        let mut prev = None;
        let mut glyphs = Vec::new();
        for c in text.chars() {
            if let Some(p) = prev {
                width += font.horizontal_kern(p, c, px).unwrap_or(0.0);
            }
            let (m, bitmap) = font.rasterize(c, px);
            glyphs.push((width, m, bitmap));
            width += m.advance_width;
            prev = Some(c);
        }
        let width = width.ceil() as usize + 2;
        if width <= 2 {
            return None;
        }
        let mut rgba = vec![0u8; width * height * 4];
        for (pen, m, bitmap) in glyphs {
            let x0 = (pen + m.xmin as f32).round() as i64 + 1;
            let y0 = (baseline - (m.height as f32 + m.ymin as f32)) as i64;
            for gy in 0..m.height {
                for gx in 0..m.width {
                    let (x, y) = (x0 + gx as i64, y0 + gy as i64);
                    if x < 0 || y < 0 || x >= width as i64 || y >= height as i64 {
                        continue;
                    }
                    let a = bitmap[gy * m.width + gx];
                    let i = (y as usize * width + x as usize) * 4;
                    let a = rgba[i + 3].saturating_add(a);
                    rgba[i..i + 4].copy_from_slice(&[a, a, a, a]);
                }
            }
        }
        Some(Raster {
            width: width as u32,
            height: height as u32,
            rgba,
        })
    }
}

/// A cache of anything keyed by text and size; cleared when full.
pub struct Cache<T> {
    map: HashMap<(String, u32), T>,
}

impl<T> Default for Cache<T> {
    fn default() -> Self {
        Cache {
            map: HashMap::new(),
        }
    }
}

impl<T> Cache<T> {
    pub fn get_or(
        &mut self,
        key: (&str, u32),
        make: impl FnOnce() -> T,
        drop: impl FnMut(T),
    ) -> &T {
        if !self.map.contains_key(&(key.0.to_string(), key.1)) && self.map.len() >= MAX_CACHED {
            self.clear(drop);
        }
        self.map
            .entry((key.0.to_string(), key.1))
            .or_insert_with(make)
    }

    pub fn clear(&mut self, drop: impl FnMut(T)) {
        self.map.drain().map(|(_, v)| v).for_each(drop);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rasters_some_ink() {
        let fonts = Fonts::load();
        if fonts.font.is_none() {
            return;
        }
        let r = fonts.raster("Documents", 24.0).unwrap();
        assert!(r.width > 60 && r.height >= 24);
        assert!(r.rgba.chunks(4).any(|p| p[3] > 200));
        assert!(fonts.raster("", 24.0).is_none());
    }

    #[test]
    fn cache_clears_when_full() {
        let mut c: Cache<u32> = Cache::default();
        let mut dropped = 0;
        for i in 0..MAX_CACHED as u32 + 1 {
            c.get_or((&i.to_string(), 1), || i, |_| dropped += 1);
        }
        assert_eq!(dropped, MAX_CACHED);
    }
}
