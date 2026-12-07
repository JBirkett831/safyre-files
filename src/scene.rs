//! What to draw this frame, and what each spot on screen does when clicked.
//! Logical pixels, origin top left.

use std::time::SystemTime;

use crate::{
    model::{
        layout::{Oval, Slot, layout},
        place::{Ring, visible_rings},
        tree::truncate_label,
    },
    state::State,
};

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    /// A folder: centre and size.
    Drop {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        glow: f32,
        selected: bool,
        alpha: f32,
    },
    /// A file or app: centre and radius; `icon` is an app's icon name.
    Bead {
        x: f32,
        y: f32,
        r: f32,
        glow: f32,
        icon: Option<String>,
        alpha: f32,
    },
    /// A place you came through, around the one you're in.
    Ring {
        cx: f32,
        cy: f32,
        rx: f32,
        ry: f32,
        strength: f32,
    },
    /// Items after this are faded out past this oval's edge (None: not).
    Clip(Option<Oval>),
    /// Text centred on `x`, its middle at `y`.
    Label {
        x: f32,
        y: f32,
        text: String,
        /// Resting size; drawn scaled by `zoom`.
        size: f32,
        zoom: f32,
        max_w: f32,
        /// 0 = black, 1 = white.
        grey: f32,
        alpha: f32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Folder(usize),
    File(usize),
    Ring(usize),
    Empty,
}

/// A clickable area.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Area {
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    },
    /// The band within `width` of an oval's outline.
    Band {
        cx: f32,
        cy: f32,
        rx: f32,
        ry: f32,
        width: f32,
    },
}

impl Area {
    pub fn contains(&self, px: f32, py: f32) -> bool {
        match *self {
            Area::Rect { x, y, w, h } => px >= x && px <= x + w && py >= y && py <= y + h,
            Area::Band {
                cx,
                cy,
                rx,
                ry,
                width,
            } => {
                let (dx, dy) = (px - cx, py - cy);
                let r = ((dx / rx).powi(2) + (dy / ry).powi(2)).sqrt();
                if r < 1e-6 {
                    return false;
                }
                // Distance to the outline along the line from the centre.
                let dist = (dx * dx + dy * dy).sqrt();
                (dist * (1.0 - 1.0 / r)).abs() <= width
            }
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Scene {
    pub items: Vec<Item>,
    /// Topmost last.
    pub targets: Vec<(Area, Target)>,
    /// True while something moves (zoom): keep drawing frames.
    pub animating: bool,
    /// Files and folders outside this oval are cut off, so can't be clicked.
    pub clip: Option<Oval>,
}

/// The window's oval is shrunk by this, leaving room for meniscus's ring.
pub const FRAME: f32 = 0.94;
/// Each ring steps inward by this share of the frame (x, y).
pub const RING_STEP: (f32, f32) = (0.08, 0.10);
pub const NAME_SIZE: f32 = 12.0;
pub const PEEK_SIZE: f32 = 9.5;
pub const TITLE_SIZE: f32 = 15.0;
pub const RING_LABEL_SIZE: f32 = 11.0;
pub const BEAD_R: f32 = 11.0;
pub const BEAD_LABEL_SIZE: f32 = 10.5;

/// Roughly how many characters of Inter fit in `w` at `size`.
pub fn chars_for(w: f32, size: f32) -> usize {
    ((w / (size * 0.56)).floor() as usize).max(1)
}

/// A label of resting `size`, drawn `zoom` times as big, at most `max_w`
/// wide on screen.
#[allow(clippy::too_many_arguments)]
fn label(
    x: f32,
    y: f32,
    text: &str,
    size: f32,
    zoom: f32,
    max_w: f32,
    grey: f32,
    alpha: f32,
) -> Item {
    Item::Label {
        x,
        y,
        text: truncate_label(text, chars_for(max_w / zoom.max(0.01), size)),
        size,
        zoom,
        max_w,
        grey,
        alpha,
    }
}

pub fn build(state: &mut State, w: f32, h: f32, now: SystemTime) -> Scene {
    let mut scene = Scene::default();
    let (cx, cy) = (w / 2.0, h / 2.0);
    let (frx, fry) = (w / 2.0 * FRAME, h / 2.0 * FRAME);

    // Rings around you, outermost first, each a step further in.
    let rings = visible_rings(&state.location.names());
    for (k, ring) in rings.iter().enumerate() {
        let rx = frx * (1.0 - RING_STEP.0 * k as f32);
        let ry = fry * (1.0 - RING_STEP.1 * k as f32);
        let (depth, text, strength) = match ring {
            Ring::Single { depth, name } => (*depth, name.clone(), 1.0),
            Ring::Merged { depths, label } => (*depths.last().unwrap_or(&0), label.clone(), 1.8),
        };
        scene.items.push(Item::Ring {
            cx,
            cy,
            rx,
            ry,
            strength,
        });
        let ly = cy - ry + RING_LABEL_SIZE;
        let max_w = rx * 0.7;
        scene
            .items
            .push(label(cx, ly, &text, RING_LABEL_SIZE, 1.0, max_w, 0.4, 1.0));
        scene.targets.push((
            Area::Band {
                cx,
                cy,
                rx,
                ry,
                width: 8.0,
            },
            Target::Ring(depth),
        ));
        scene.targets.push((
            Area::Rect {
                x: cx - max_w / 2.0,
                y: ly - RING_LABEL_SIZE,
                w: max_w,
                h: RING_LABEL_SIZE * 2.0,
            },
            Target::Ring(depth),
        ));
    }

    // The place you're in: its name at the top, its contents below.
    let n = rings.len() as f32;
    let (irx, iry) = (frx * (1.0 - RING_STEP.0 * n), fry * (1.0 - RING_STEP.1 * n));
    let place_name = state.location.current().name();
    let e = state.zoom_progress(now);
    scene.animating = state.zoom.is_some() && e < 1.0;
    if !scene.animating {
        state.zoom = None;
    }
    let inward = state.zoom.is_none_or(|z| z.inward);
    let scale = if inward { 0.6 + 0.4 * e } else { 1.6 - 0.6 * e };
    let alpha = 0.25 + 0.75 * e;
    scene.items.push(label(
        cx,
        cy - iry * 0.86,
        &place_name,
        TITLE_SIZE,
        1.0,
        irx * 0.9,
        0.07,
        alpha,
    ));

    let area = Oval {
        cx,
        cy: cy + iry * 0.08,
        rx: irx * 0.97,
        ry: iry * 0.84,
    };
    let scroll = state.scroll;
    let contents = state.contents(now).clone();
    let (nf, nb) = (contents.folders.len(), contents.files.len());
    let lay = layout(nf, nb, area, scroll);
    state.scroll = scroll.min((lay.content_height - lay.view_height).max(0.0));
    // A scrolling folder shows its contents through the oval: items going
    // out are cut off at its edge a bit at a time.
    if lay.scrolls {
        scene.clip = Some(area);
        scene.items.push(Item::Clip(Some(area)));
    }
    // Zooming scales everything about the content's centre.
    let z = |x: f32, y: f32| {
        (
            area.cx + (x - area.cx) * scale,
            area.cy + (y - area.cy) * scale,
        )
    };

    for p in &lay.items {
        let (x, y) = z(p.x, p.y);
        match p.slot {
            Slot::Drop => {
                let f = &contents.folders[p.index];
                let (dw, dh) = (p.w * scale, p.h * scale);
                scene.items.push(Item::Drop {
                    x,
                    y,
                    w: dw,
                    h: dh,
                    glow: f.glow,
                    selected: false,
                    alpha,
                });
                let top = y - dh * 0.18;
                scene.items.push(label(
                    x,
                    top,
                    &f.name,
                    NAME_SIZE,
                    scale,
                    dw * 0.8,
                    0.07,
                    alpha,
                ));
                for (i, line) in f.peek.iter().enumerate() {
                    let ly = top + (15.0 + 12.0 * i as f32) * scale;
                    if ly > y + dh * 0.3 {
                        break;
                    }
                    scene
                        .items
                        .push(label(x, ly, line, PEEK_SIZE, scale, dw * 0.7, 0.55, alpha));
                }
                scene.targets.push((
                    Area::Rect {
                        x: x - dw / 2.0,
                        y: y - dh / 2.0,
                        w: dw,
                        h: dh,
                    },
                    Target::Folder(p.index),
                ));
            }
            Slot::Bead => {
                let j = p.index - nf;
                let f = &contents.files[j];
                let icon = f
                    .app
                    .and_then(|i| state.apps.get(i))
                    .and_then(|a| a.icon.clone());
                scene.items.push(Item::Bead {
                    x,
                    y: y - 8.0 * scale,
                    r: BEAD_R * scale * if icon.is_some() { 1.3 } else { 1.0 },
                    glow: f.glow,
                    icon,
                    alpha,
                });
                scene.items.push(label(
                    x,
                    y + 12.0 * scale,
                    &f.name,
                    BEAD_LABEL_SIZE,
                    scale,
                    p.w * scale,
                    0.33,
                    alpha,
                ));
                scene.targets.push((
                    Area::Rect {
                        x: x - p.w * scale / 2.0,
                        y: y - p.h * scale / 2.0,
                        w: p.w * scale,
                        h: p.h * scale,
                    },
                    Target::File(j),
                ));
            }
        }
    }
    if lay.scrolls {
        scene.items.push(Item::Clip(None));
    }
    if let Some(err) = &contents.error {
        scene
            .items
            .push(label(area.cx, area.cy, err, 13.0, 1.0, irx, 0.4, alpha));
    } else if nf + nb == 0 {
        scene.items.push(label(
            area.cx,
            area.cy,
            "Nothing here",
            13.0,
            1.0,
            irx,
            0.6,
            alpha,
        ));
    }
    scene
}

pub fn hit(scene: &Scene, x: f32, y: f32) -> Target {
    let cut = scene.clip.is_some_and(|o| !o.contains(x, y));
    scene
        .targets
        .iter()
        .rev()
        .filter(|(_, t)| !(cut && matches!(t, Target::Folder(_) | Target::File(_))))
        .find(|(a, _)| a.contains(x, y))
        .map_or(Target::Empty, |(_, t)| *t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{place::Place, seen::Seen};
    use std::fs;

    fn state(home: &std::path::Path) -> State {
        State::new(
            None,
            home.to_path_buf(),
            Seen::default(),
            vec![],
            crate::model::trash::Trash::new(home.join(".local/share/Trash")),
        )
    }

    fn home() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir_all(d.path().join("Documents/School/Biology")).unwrap();
        fs::write(d.path().join("Documents/School/timetable.pdf"), "").unwrap();
        fs::write(d.path().join("todo.txt"), "").unwrap();
        d
    }

    const W: f32 = 800.0;
    const H: f32 = 500.0;

    fn settled() -> SystemTime {
        // Long after any zoom.
        SystemTime::now() + std::time::Duration::from_secs(5)
    }

    #[test]
    fn drop_click_targets_folder() {
        let d = home();
        let mut s = state(d.path());
        let scene = build(&mut s, W, H, settled());
        // Folders: Recent, Applications, Trash, Documents (no Downloads here).
        let drops: Vec<(f32, f32)> = scene
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Drop { x, y, .. } => Some((*x, *y)),
                _ => None,
            })
            .collect();
        assert_eq!(drops.len(), 4);
        assert_eq!(hit(&scene, drops[2].0, drops[2].1), Target::Folder(2));
        assert_eq!(hit(&scene, 4.0, 4.0), Target::Empty);
    }

    #[test]
    fn bead_click_targets_file() {
        let d = home();
        let mut s = state(d.path());
        let scene = build(&mut s, W, H, settled());
        let (x, y) = scene
            .items
            .iter()
            .find_map(|i| match i {
                Item::Bead { x, y, .. } => Some((*x, *y)),
                _ => None,
            })
            .unwrap();
        assert_eq!(hit(&scene, x, y), Target::File(0));
    }

    #[test]
    fn ring_click_goes_back() {
        let d = home();
        let mut s = state(d.path());
        s.location.enter(Place::Folder(d.path().join("Documents")));
        s.location
            .enter(Place::Folder(d.path().join("Documents/School")));
        s.refresh();
        let scene = build(&mut s, W, H, settled());
        let rings: Vec<(f32, f32, f32, f32)> = scene
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Ring { cx, cy, rx, ry, .. } => Some((*cx, *cy, *rx, *ry)),
                _ => None,
            })
            .collect();
        assert_eq!(rings.len(), 2);
        let (cx, cy, rx, _) = rings[0];
        // On the outer ring's left edge.
        assert_eq!(hit(&scene, cx - rx, cy), Target::Ring(0));
        let (cx, cy, rx, _) = rings[1];
        assert_eq!(hit(&scene, cx - rx + 2.0, cy), Target::Ring(1));
        // Between the rings is not a ring.
        let between = cx - rx - (rings[0].2 - rx) / 2.0;
        assert_ne!(hit(&scene, between, cy), Target::Ring(0));
    }

    #[test]
    fn items_stay_inside_frame() {
        let d = home();
        for i in 0..40 {
            fs::write(d.path().join(format!("file-{i}.txt")), "").unwrap();
        }
        let mut s = state(d.path());
        for (w, h) in [(W, H), (300.0, 300.0), (1600.0, 1000.0)] {
            let scene = build(&mut s, w, h, settled());
            if scene.clip.is_some() {
                // Scrolling: contents are cut off at the oval instead.
                continue;
            }
            let (rx, ry) = (w / 2.0 * FRAME, h / 2.0 * FRAME);
            let inside = |x: f32, y: f32| {
                ((x - w / 2.0) / rx).powi(2) + ((y - h / 2.0) / ry).powi(2) <= 1.0001
            };
            for item in &scene.items {
                match item {
                    Item::Drop {
                        x, y, w: dw, h: dh, ..
                    } => {
                        for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                            assert!(inside(x + sx * dw / 2.0, y + sy * dh / 2.0), "{item:?}");
                        }
                    }
                    Item::Bead { x, y, .. } | Item::Label { x, y, .. } => {
                        assert!(inside(*x, *y), "{item:?}")
                    }
                    Item::Ring { .. } | Item::Clip(_) => {}
                }
            }
        }
    }

    #[test]
    fn label_truncated_to_width() {
        let d = home();
        fs::write(d.path().join(format!("{}.txt", "long".repeat(30))), "").unwrap();
        let mut s = state(d.path());
        let scene = build(&mut s, W, H, settled());
        let label = scene
            .items
            .iter()
            .find_map(|i| match i {
                Item::Label {
                    text, size, max_w, ..
                } if text.starts_with("longlong") => Some((text.clone(), *size, *max_w)),
                _ => None,
            })
            .unwrap();
        assert!(label.0.ends_with('…'));
        assert!(label.0.chars().count() <= chars_for(label.2, label.1));
    }

    #[test]
    fn current_folder_named_at_top() {
        let d = home();
        let mut s = state(d.path());
        s.location.enter(Place::Folder(d.path().join("Documents")));
        s.refresh();
        let scene = build(&mut s, W, H, settled());
        assert!(scene.items.iter().any(|i| matches!(
            i,
            Item::Label { text, size, .. } if text == "Documents" && *size == TITLE_SIZE
        )));
    }

    #[test]
    fn zooming_animates_then_settles() {
        let d = home();
        let mut s = state(d.path());
        let now = SystemTime::now();
        s.on_action(crate::state::Action::Enter(3), now);
        assert!(build(&mut s, W, H, now).animating);
        assert!(!build(&mut s, W, H, now + std::time::Duration::from_secs(1)).animating);
    }

    #[test]
    fn big_folder_clips_and_cut_off_parts_dont_click() {
        let d = home();
        let mut s = state(d.path());
        assert!(build(&mut s, W, H, settled()).clip.is_none());
        for i in 0..300 {
            fs::write(d.path().join(format!("f{i}")), "").unwrap();
        }
        s.refresh();
        s.scroll = 137.0;
        let scene = build(&mut s, W, H, settled());
        let o = scene.clip.expect("scrolling folder clips");
        assert!(matches!(scene.items.last(), Some(Item::Clip(None))));
        // Some file is cut by the edge: the part inside clicks, the part
        // cut off doesn't.
        let mut inside = false;
        let mut cut = false;
        for (area, target) in &scene.targets {
            let (Area::Rect { x, y, w, h }, Target::File(_)) = (area, target) else {
                continue;
            };
            for i in 0..=8 {
                for j in 0..=8 {
                    let (px, py) = (x + w * i as f32 / 8.0, y + h * j as f32 / 8.0);
                    if o.contains(px, py) {
                        inside |= hit(&scene, px, py) == *target;
                    } else {
                        cut = true;
                        assert_ne!(hit(&scene, px, py), *target);
                    }
                }
            }
        }
        assert!(inside && cut);
    }

    #[test]
    fn labels_keep_their_size_while_zooming() {
        // Text is drawn once at its resting size and scaled, so zooming
        // doesn't redraw every name at a dozen sizes.
        let d = home();
        let mut s = state(d.path());
        let now = SystemTime::now();
        s.on_action(crate::state::Action::Enter(3), now);
        let scene = build(&mut s, W, H, now + crate::state::ZOOM_TIME / 3);
        let names: Vec<(f32, f32)> = scene
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Label {
                    size, zoom, text, ..
                } if text != "Documents" => Some((*size, *zoom)),
                _ => None,
            })
            .collect();
        assert!(!names.is_empty());
        assert!(names.iter().all(|(size, _)| {
            [NAME_SIZE, PEEK_SIZE, BEAD_LABEL_SIZE, RING_LABEL_SIZE, 13.0].contains(size)
        }));
        assert!(names.iter().any(|(_, zoom)| *zoom < 1.0));
    }

    #[test]
    fn error_shown_in_the_middle() {
        let d = home();
        let mut s = state(d.path());
        s.location.enter(Place::Folder(d.path().join("missing")));
        s.refresh();
        let scene = build(&mut s, W, H, settled());
        assert!(scene.items.iter().any(|i| matches!(
            i,
            Item::Label { text, .. } if text == "Can't open this folder"
        )));
    }
}
