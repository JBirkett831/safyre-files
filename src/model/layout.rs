//! Where each drop and bead goes inside the window's oval.
//!
//! When everything fits, rows follow the oval's curve: each row holds as
//! many cells as fit across the oval at that height, so the folder fills
//! round, short rows at the top and bottom and long ones through the
//! middle, and every cell stays wholly inside. Drops (folders) come first,
//! then beads (files) in label-sized cells; rows and the block are centred.
//!
//! When it doesn't fit even with the smallest drops, the rows keep one
//! width (the oval's width at `BAND` of the way out) and scroll through the
//! oval. Items at the top and bottom are then only partly inside: the
//! drawing clips them at the oval, so they slide out of view a bit at a
//! time instead of vanishing whole.

/// The oval to fit inside, in logical px.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Oval {
    pub cx: f32,
    pub cy: f32,
    pub rx: f32,
    pub ry: f32,
}

impl Oval {
    /// Half the oval's width at `dy` from its centre (0 outside it).
    pub fn half_chord(&self, dy: f32) -> f32 {
        let t = dy / self.ry;
        if t.abs() >= 1.0 {
            0.0
        } else {
            self.rx * (1.0 - t * t).sqrt()
        }
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        ((x - self.cx) / self.rx).powi(2) + ((y - self.cy) / self.ry).powi(2) <= 1.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    Drop,
    Bead,
}

/// One placed item: `index` counts folders first, then files.
#[derive(Debug, Clone, Copy)]
pub struct Placed {
    pub index: usize,
    pub slot: Slot,
    /// Centre and size of its whole cell (a bead's cell includes its label).
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Debug, Clone)]
pub struct Layout {
    /// Items at least partly inside the oval.
    pub items: Vec<Placed>,
    /// Height of everything laid out, to clamp scrolling.
    pub content_height: f32,
    /// Height of the band it scrolls through (equal to `content_height`
    /// when everything fits).
    pub view_height: f32,
    /// True when it scrolls: items may poke out and must be clipped.
    pub scrolls: bool,
}

/// Largest drop width, and the gap between drops.
pub const DROP_MAX: f32 = 150.0;
/// Smallest drop cell, before scrolling takes over.
pub const DROP_MIN: f32 = 90.0;
const DROP_GAP: f32 = 16.0;
/// A bead's cell: the bead plus its name under it.
pub const BEAD_CELL: (f32, f32) = (96.0, 44.0);
const BEAD_BOX: (f32, f32) = (88.0, 40.0);
const SECTION_GAP: f32 = 12.0;
/// When scrolling, rows are as wide as the oval this far (share of ry)
/// from its middle, and scroll through a band twice that high.
pub const BAND: f32 = 0.6;
/// Rows that fit nothing are skipped by this much.
const SKIP: f32 = 4.0;

/// What one kind of item needs: its box, and the cell it sits in.
#[derive(Clone, Copy)]
struct Kind {
    slot: Slot,
    w: f32,
    h: f32,
    pitch_x: f32,
    pitch_y: f32,
}

fn kinds(cell: f32) -> (Kind, Kind) {
    let w = (cell - DROP_GAP).max(0.0);
    let h = 0.82 * w;
    (
        Kind {
            slot: Slot::Drop,
            w,
            h,
            pitch_x: cell,
            pitch_y: h + DROP_GAP,
        },
        Kind {
            slot: Slot::Bead,
            w: BEAD_BOX.0,
            h: BEAD_BOX.1,
            pitch_x: BEAD_CELL.0,
            pitch_y: BEAD_CELL.1,
        },
    )
}

/// How many cells of `k` fit in a row `half` px either side of the middle.
fn fit_in_row(k: Kind, half: f32) -> usize {
    // n cells span (n-1)*pitch + w.
    if half * 2.0 < k.w {
        0
    } else {
        ((half * 2.0 - k.w) / k.pitch_x).floor() as usize + 1
    }
}

/// Placed rows: (kind, first index, count, row top).
type Rows = Vec<(Kind, usize, usize, f32)>;

/// Packs `folders` then `files` in rows from `top` down; each row's width
/// is `half(top, bottom)`. Returns the rows and where the last one ends, or
/// None if they run past `limit`.
fn pack(
    folders: usize,
    files: usize,
    cell: f32,
    top: f32,
    limit: f32,
    half: impl Fn(f32, f32) -> f32,
) -> Option<(Rows, f32)> {
    let (drop, bead) = kinds(cell);
    let mut rows = Vec::new();
    let mut y = top;
    for (k, first, count) in [(drop, 0, folders), (bead, folders, files)] {
        if count == 0 {
            continue;
        }
        if !rows.is_empty() {
            y += SECTION_GAP;
        }
        let mut done = 0;
        let mut caps = Vec::new();
        while done < count {
            if y + k.h > limit {
                return None;
            }
            let cap = fit_in_row(k, half(y, y + k.h));
            let cap = if k.slot == Slot::Drop {
                cap.min(8)
            } else {
                cap
            };
            if cap == 0 {
                y += SKIP;
                continue;
            }
            caps.push((cap, y));
            done += cap.min(count - done);
            y += k.pitch_y;
        }
        // Share the items out over these rows by how long each row is, so
        // the last row isn't a stub and the block comes out round.
        let mut index = first;
        for (_, top, n) in share(count, &caps) {
            if n > 0 {
                rows.push((k, index, n, top));
                index += n;
            }
        }
    }
    Some((rows, y))
}

/// `count` items over rows of the given capacities, in proportion to them
/// (largest remainders first), never more than a row holds.
fn share(count: usize, caps: &[(usize, f32)]) -> Vec<(usize, f32, usize)> {
    let total = caps.iter().map(|c| c.0).sum::<usize>().max(1);
    let mut out: Vec<(usize, f32, usize)> = caps
        .iter()
        .map(|&(cap, top)| (cap, top, count * cap / total))
        .collect();
    let mut left = count - out.iter().map(|r| r.2).sum::<usize>();
    let mut order: Vec<usize> = (0..out.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse((count * out[i].0) % total));
    while left > 0 {
        let before = left;
        for &i in &order {
            if left > 0 && out[i].2 < out[i].0 {
                out[i].2 += 1;
                left -= 1;
            }
        }
        if left == before {
            break;
        }
    }
    out
}

fn place(rows: Rows, cx: f32, keep: impl Fn(f32, f32) -> bool) -> Vec<Placed> {
    let mut items = Vec::new();
    for (k, first, n, top) in rows {
        let y = top + k.h / 2.0;
        if !keep(y - k.h / 2.0, y + k.h / 2.0) {
            continue;
        }
        let span = (n - 1) as f32 * k.pitch_x;
        for i in 0..n {
            items.push(Placed {
                index: first + i,
                slot: k.slot,
                x: cx - span / 2.0 + k.pitch_x * i as f32,
                y,
                w: k.w,
                h: k.h,
            });
        }
    }
    items
}

pub fn layout(folders: usize, files: usize, area: Oval, scroll: f32) -> Layout {
    let (top, bottom) = (area.cy - area.ry, area.cy + area.ry);
    // A row's room: the oval's width at whichever of its edges is further
    // from the middle, less a hair so float error can't poke out.
    let round = |a: f32, b: f32| {
        let dy = (a - area.cy).abs().max((b - area.cy).abs());
        area.half_chord(dy) - 0.5
    };

    // Drops shrink, a step at a time, until everything fits round.
    let mut cell = DROP_MAX;
    loop {
        if pack(folders, files, cell, top, bottom, round).is_some() {
            // Centre the block about the oval's middle, and settle: rows
            // further down have different room, so it can shift again.
            // The block runs from the first row's top to the last's bottom.
            let span = |rows: &Rows| match (rows.first(), rows.last()) {
                (Some(f), Some(l)) => (f.3, l.3 + l.0.h),
                _ => (area.cy, area.cy),
            };
            let mut rows = pack(folders, files, cell, top, bottom, round)
                .map(|r| r.0)
                .unwrap_or_default();
            for _ in 0..6 {
                let (first, last) = span(&rows);
                let shift = area.cy - (first + last) / 2.0;
                if shift.abs() < 0.5 {
                    break;
                }
                match pack(folders, files, cell, first + shift, bottom, round) {
                    Some((r, _)) if r.first().is_some_and(|f| f.3 >= top) => rows = r,
                    _ => break,
                }
            }
            let (first, last) = span(&rows);
            let used = last - first;
            let items = place(rows, area.cx, |_, _| true);
            return Layout {
                items,
                content_height: used,
                view_height: used,
                scrolls: false,
            };
        }
        if cell <= DROP_MIN {
            break;
        }
        cell = (cell - 15.0).max(DROP_MIN);
    }

    // Too much: fixed-width rows scrolling through the middle band.
    let band = BAND * area.ry;
    let half = area.half_chord(band);
    let (drop, bead) = kinds(cell);
    if (folders > 0 && fit_in_row(drop, half) == 0) || (files > 0 && fit_in_row(bead, half) == 0) {
        // Too small to show anything.
        return Layout {
            items: Vec::new(),
            content_height: 0.0,
            view_height: 0.0,
            scrolls: false,
        };
    }
    let (rows, end) =
        pack(folders, files, cell, 0.0, f32::INFINITY, |_, _| half).unwrap_or_default();
    let content_height = end;
    let view_height = 2.0 * band;
    let start = area.cy - band - scroll.clamp(0.0, (content_height - view_height).max(0.0));
    let rows = rows
        .into_iter()
        .map(|(k, f, n, y)| (k, f, n, y + start))
        .collect();
    // Keep only rows that reach into the oval (a big folder has thousands).
    let items = place(rows, area.cx, |a, b| b > top && a < bottom)
        .into_iter()
        .filter(|p| p.w > 1.0)
        .collect();
    Layout {
        items,
        content_height,
        view_height,
        scrolls: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OVAL: Oval = Oval {
        cx: 400.0,
        cy: 250.0,
        rx: 400.0,
        ry: 250.0,
    };

    fn inside(o: &Oval, x: f32, y: f32) -> bool {
        ((x - o.cx) / o.rx).powi(2) + ((y - o.cy) / o.ry).powi(2) <= 1.0 + 1e-4
    }

    #[test]
    fn few_items_centred() {
        let l = layout(2, 0, OVAL, 0.0);
        assert_eq!(l.items.len(), 2);
        assert_eq!(l.items[0].y, l.items[1].y);
        let mid = (l.items[0].x + l.items[1].x) / 2.0;
        assert!((mid - OVAL.cx).abs() < 0.5, "{mid}");
        assert!((l.items[0].y - OVAL.cy).abs() < 0.5);
        assert_eq!(l.items[0].slot, Slot::Drop);
    }

    #[test]
    fn all_inside_oval() {
        for folders in 0..20 {
            for files in (0..60).step_by(7) {
                for o in [
                    OVAL,
                    Oval {
                        cx: 100.0,
                        cy: 100.0,
                        rx: 100.0,
                        ry: 100.0,
                    },
                ] {
                    let l = layout(folders, files, o, 0.0);
                    if l.scrolls {
                        continue;
                    }
                    for p in l.items {
                        for (dx, dy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                            let x = p.x + dx * p.w / 2.0;
                            let y = p.y + dy * p.h / 2.0;
                            assert!(inside(&o, x, y), "{folders}/{files}: {p:?}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn no_overlaps() {
        for folders in 0..20 {
            for files in (0..60).step_by(7) {
                let items = layout(folders, files, OVAL, 0.0).items;
                for (i, a) in items.iter().enumerate() {
                    for b in &items[i + 1..] {
                        let apart = (a.x - b.x).abs() >= (a.w + b.w) / 2.0 - 1e-3
                            || (a.y - b.y).abs() >= (a.h + b.h) / 2.0 - 1e-3;
                        assert!(apart, "{a:?} {b:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn indices_count_folders_then_files() {
        let l = layout(3, 2, OVAL, 0.0);
        let got: Vec<(usize, Slot)> = l.items.iter().map(|p| (p.index, p.slot)).collect();
        assert_eq!(
            got,
            [
                (0, Slot::Drop),
                (1, Slot::Drop),
                (2, Slot::Drop),
                (3, Slot::Bead),
                (4, Slot::Bead)
            ]
        );
    }

    #[test]
    fn many_folders_shrink_to_fit() {
        let l = layout(12, 0, OVAL, 0.0);
        assert_eq!(l.items.len(), 12);
        assert!(l.content_height <= l.view_height);
    }

    #[test]
    fn drops_never_shrink_below_minimum() {
        let l = layout(200, 0, OVAL, 0.0);
        assert!(l.items.iter().all(|p| p.w >= DROP_MIN - DROP_GAP - 1e-3));
        assert!(l.content_height > l.view_height);
    }

    #[test]
    fn huge_folder_scrolls() {
        let top = layout(0, 500, OVAL, 0.0);
        assert!(top.content_height > top.view_height);
        let lower = layout(0, 500, OVAL, 300.0);
        assert_ne!(top.items[0].index, lower.items[0].index);
        assert!(!top.items.is_empty() && !lower.items.is_empty());
    }

    #[test]
    fn fills_round_not_square() {
        // A round folder holds more than the square inside it would: the
        // middle rows reach out toward the oval's sides.
        let o = Oval {
            cx: 200.0,
            cy: 200.0,
            rx: 200.0,
            ry: 200.0,
        };
        let l = layout(0, 20, o, 0.0);
        assert!(!l.scrolls);
        assert_eq!(l.items.len(), 20);
        let widest = l
            .items
            .iter()
            .map(|p| (p.x - o.cx).abs())
            .fold(0.0, f32::max);
        assert!(widest > 200.0 * std::f32::consts::FRAC_1_SQRT_2, "{widest}");
        // Rows near the top and bottom are shorter than the middle one.
        let row = |y: f32| l.items.iter().filter(|p| (p.y - y).abs() < 1.0).count();
        let ys: Vec<f32> = l.items.iter().map(|p| p.y).collect();
        let (lo, hi) = (ys[0], ys[ys.len() - 1]);
        let mid = ys
            .iter()
            .copied()
            .min_by(|a, b| (a - o.cy).abs().total_cmp(&(b - o.cy).abs()))
            .unwrap();
        assert!(row(lo) < row(mid) && row(hi) <= row(mid));
    }

    #[test]
    fn scrolling_items_slide_out_partly() {
        // While scrolling, an item on its way out is still laid out while
        // part of it is inside the oval (the drawing clips the rest).
        let l = layout(0, 500, OVAL, 137.0);
        assert!(l.scrolls);
        let top = OVAL.cy - OVAL.ry;
        assert!(
            l.items
                .iter()
                .any(|p| p.y - p.h / 2.0 < top && p.y + p.h / 2.0 > top),
            "some row straddles the top of the oval"
        );
        // Nothing wholly outside is kept.
        assert!(l.items.iter().all(|p| p.y + p.h / 2.0 > top));
    }

    #[test]
    fn huge_folder_is_fast() {
        let start = std::time::Instant::now();
        let _ = layout(50, 500, OVAL, 120.0);
        let limit = if cfg!(debug_assertions) { 50 } else { 5 };
        assert!(start.elapsed().as_millis() < limit);
    }

    #[test]
    fn tiny_oval_places_nothing_rather_than_overflowing() {
        let o = Oval {
            cx: 10.0,
            cy: 10.0,
            rx: 10.0,
            ry: 10.0,
        };
        assert!(layout(3, 3, o, 0.0).items.is_empty());
    }
}
