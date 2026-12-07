//! Where each drop and bead goes inside the window's oval.
//!
//! Everything is placed in the largest rectangle that fits inside the oval
//! (half-sizes rx/√2 by ry/√2), so nothing can reach the drop's clipped
//! edge whatever its shape. Drops (folders) come first in rows, then beads
//! (files) in rows of label-sized cells; rows are centred, and the whole
//! block is centred when it fits, else it scrolls.

/// The oval to fit inside, in logical px.
#[derive(Debug, Clone, Copy)]
pub struct Oval {
    pub cx: f32,
    pub cy: f32,
    pub rx: f32,
    pub ry: f32,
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
    pub items: Vec<Placed>,
    /// Height of everything laid out, to clamp scrolling.
    pub content_height: f32,
    /// Height of the visible area.
    pub view_height: f32,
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

/// One row: what it holds, its items' size, and its height.
struct Row {
    slot: Slot,
    indices: Vec<usize>,
    w: f32,
    h: f32,
    pitch: f32,
}

/// The rows with drop cells of `cell` px, their total height, and how many
/// drops fit across.
fn rows_for(folders: usize, files: usize, width: f32, cell: f32) -> (Vec<Row>, f32, usize) {
    let drop_cols = ((width / cell).floor() as usize).clamp(1, 8);
    let drop_w = (cell.min(width / drop_cols as f32) - DROP_GAP).max(0.0);
    let drop_h = 0.82 * drop_w;
    let mut rows = Vec::new();
    for chunk in (0..folders).collect::<Vec<_>>().chunks(drop_cols) {
        rows.push(Row {
            slot: Slot::Drop,
            indices: chunk.to_vec(),
            w: drop_w,
            h: drop_h,
            pitch: drop_h + DROP_GAP,
        });
    }
    let bead_cols = ((width / BEAD_CELL.0).floor() as usize).max(1);
    for chunk in (folders..folders + files)
        .collect::<Vec<_>>()
        .chunks(bead_cols)
    {
        rows.push(Row {
            slot: Slot::Bead,
            indices: chunk.to_vec(),
            w: BEAD_BOX.0,
            h: BEAD_BOX.1,
            pitch: BEAD_CELL.1,
        });
    }
    let mut height = 0.0;
    for (i, r) in rows.iter().enumerate() {
        if i > 0 && rows[i - 1].slot != r.slot {
            height += SECTION_GAP;
        }
        height += r.pitch;
    }
    (rows, height, drop_cols)
}

pub fn layout(folders: usize, files: usize, area: Oval, scroll: f32) -> Layout {
    let half_w = area.rx * std::f32::consts::FRAC_1_SQRT_2;
    let half_h = area.ry * std::f32::consts::FRAC_1_SQRT_2;
    let (left, top) = (area.cx - half_w, area.cy - half_h);
    let (width, height) = (2.0 * half_w, 2.0 * half_h);

    // Drops shrink, a step at a time, until everything fits; below
    // DROP_MIN the folder scrolls instead.
    let mut cell = DROP_MAX;
    let (mut rows, mut content_height, mut drop_cols) = rows_for(folders, files, width, cell);
    while content_height > height && cell > DROP_MIN {
        cell = (cell - 15.0).max(DROP_MIN);
        (rows, content_height, drop_cols) = rows_for(folders, files, width, cell);
    }
    let bead_cols = ((width / BEAD_CELL.0).floor() as usize).max(1);
    // Centred when it fits; else from the top, moved by the scroll.
    let start = if content_height <= height {
        top + (height - content_height) / 2.0
    } else {
        top - scroll.clamp(0.0, content_height - height)
    };

    let mut items = Vec::new();
    let mut y = start;
    let mut prev = None;
    for Row {
        slot,
        indices,
        w,
        h,
        pitch,
    } in rows
    {
        if prev.is_some_and(|p| p != slot) {
            y += SECTION_GAP;
        }
        prev = Some(slot);
        let cell_w = width
            / if slot == Slot::Drop {
                drop_cols
            } else {
                bead_cols
            } as f32;
        let row_w = cell_w * indices.len() as f32;
        let cy = y + pitch / 2.0;
        for (i, index) in indices.into_iter().enumerate() {
            let cx = area.cx - row_w / 2.0 + cell_w * (i as f32 + 0.5);
            let fits = w > 1.0
                && w <= cell_w
                && cy - h / 2.0 >= top - 1e-3
                && cy + h / 2.0 <= top + height + 1e-3
                && cx - w / 2.0 >= left - 1e-3;
            if fits {
                items.push(Placed {
                    index,
                    slot,
                    x: cx,
                    y: cy,
                    w,
                    h,
                });
            }
        }
        y += pitch;
    }
    Layout {
        items,
        content_height,
        view_height: height,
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
                    for p in layout(folders, files, o, 0.0).items {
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
