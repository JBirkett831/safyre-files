//! What to draw this frame, and what each spot on screen does when clicked.
//! Logical pixels, origin top left.

use std::time::SystemTime;

use crate::{
    model::{
        layout::{Oval, Slot, layout},
        ops::Clash,
        place::{Place, Ring, visible_rings},
        tree::truncate_label,
    },
    portal::pick::Kind,
    state::{Choice, Control, Naming, Reply, State, With},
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
        selected: bool,
        alpha: f32,
    },
    /// A white rounded backing for a bubble, question, field or the
    /// cluster: centre and size.
    Pill {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        alpha: f32,
    },
    /// The "put in" spot on a drop's lower rim.
    Spot { x: f32, y: f32, r: f32, alpha: f32 },
    /// A place you came through, around the one you're in.
    Ring {
        cx: f32,
        cy: f32,
        rx: f32,
        ry: f32,
        strength: f32,
    },
    /// A peeked picture, in its own colours: centre and size.
    Picture {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        pic: std::sync::Arc<crate::model::peek::Picture>,
        alpha: f32,
    },
    /// Text starting at `x` (left-aligned), its middle at `y`.
    Line {
        x: f32,
        y: f32,
        text: String,
        size: f32,
        grey: f32,
        alpha: f32,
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
    /// A folder drop's name: picks it up.
    Name(usize),
    /// A folder drop's "put in" spot.
    PutIn(usize),
    /// One of the carried beads in the cluster.
    Carried(usize),
    Menu(Menu),
    Choice(Choice),
    Answer(Clash),
    ForAll,
    /// The field being typed in.
    Field,
    /// Outside the window's oval (meniscus cuts it off): nothing.
    Outside,
    /// Outside an open bubble or field: closes it.
    Dismiss,
    /// Outside a question that must be answered: nothing.
    Block,
    /// The picker's controls.
    Control(Control),
    /// Show / hide hidden things.
    Hidden,
    /// An answer to a question about installing.
    Reply(Reply),
    /// In the Open with list.
    With(With),
    /// One of search's results.
    Hit(usize),
}

/// What can be done with what is carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Menu {
    Peek,
    OpenWith,
    Install,
    Uninstall,
    /// Said instead of Uninstall for what Safyre won't remove.
    System,
    Rename,
    RemoveDrop,
    PutBack,
    Trash,
    CopyPath,
    LetGo,
}

impl Menu {
    pub fn label(self) -> &'static str {
        match self {
            Menu::Peek => "Peek",
            Menu::OpenWith => "Open with…",
            Menu::Install => "Install",
            Menu::Uninstall => "Uninstall",
            Menu::System => "Part of the system",
            Menu::RemoveDrop => "Remove drop",
            Menu::Rename => "Rename",
            Menu::PutBack => "Put back",
            Menu::Trash => "Trash",
            Menu::CopyPath => "Copy path",
            Menu::LetGo => "Let go",
        }
    }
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
    /// The window's oval: clicks outside it are `Outside`.
    pub frame: Option<Oval>,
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
pub const UI_SIZE: f32 = 11.5;
/// Overlays keep this far inside the frame oval.
const SNUG: f32 = 0.95;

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

/// What a folder holds, drawn small under its name: tiny drops for
/// folders, tiny beads for files (apps with their icons). Three in the
/// upper row, two in the lower, each row centred so it stays inside the
/// drop's oval.
fn minis(
    items: &mut Vec<Item>,
    inside: &[crate::model::tree::Inner],
    x: f32,
    y: f32,
    dw: f32,
    dh: f32,
    alpha: f32,
) {
    let cell = dw * 0.2;
    let gap = dw * 0.05;
    let rows = [(y + dh * 0.1, 3), (y + dh * 0.34, 2)];
    let mut rest = inside;
    for (ry, cap) in rows {
        let n = rest.len().min(cap);
        if n == 0 {
            break;
        }
        let (row, more) = rest.split_at(n);
        rest = more;
        let span = n as f32 * cell + (n - 1) as f32 * gap;
        for (k, inner) in row.iter().enumerate() {
            let mx = x - span / 2.0 + cell / 2.0 + k as f32 * (cell + gap);
            items.push(if inner.folder {
                Item::Drop {
                    x: mx,
                    y: ry,
                    w: cell,
                    h: cell * 0.82,
                    glow: 0.0,
                    selected: false,
                    alpha: alpha * 0.9,
                }
            } else {
                Item::Bead {
                    x: mx,
                    y: ry,
                    r: cell * 0.3,
                    glow: 0.0,
                    icon: inner.icon.clone(),
                    selected: false,
                    alpha: alpha * 0.9,
                }
            });
        }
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

    // A small "Show hidden" beside the name (Ctrl+H does the same).
    {
        let text = if state.show_hidden {
            "Hide hidden"
        } else {
            "Show hidden"
        };
        let frame = Oval {
            cx,
            cy,
            rx: frx,
            ry: fry,
        };
        let tw = text_w(text, PEEK_SIZE) + 8.0;
        let ty = cy - iry * 0.86;
        let right = cx + text_w(&place_name, TITLE_SIZE).min(irx * 0.9) / 2.0 + 18.0 + tw / 2.0;
        let spot = [(right, ty), (cx, ty + TITLE_SIZE * 1.3)]
            .into_iter()
            .find(|&(x, y)| box_inside(frame, x, y, tw, PEEK_SIZE * 2.0))
            .or_else(|| {
                fit(frame, cx, ty + TITLE_SIZE * 1.3, tw, PEEK_SIZE * 2.0).map(|(x, y, _)| (x, y))
            });
        if let Some((x, y)) = spot {
            scene
                .items
                .push(label(x, y, text, PEEK_SIZE, 1.0, tw, 0.5, alpha));
            scene
                .targets
                .push((rect(x, y, tw, PEEK_SIZE * 2.0), Target::Hidden));
        }
    }

    let area = Oval {
        cx,
        cy: cy + iry * 0.08,
        rx: irx * 0.97,
        ry: iry * 0.84,
    };
    let contents = state.shown(now);
    let (nf, nb) = (contents.folders.len(), contents.files.len());
    // Search flew to a file: scroll it into the middle once.
    if state.seek_found {
        state.seek_found = false;
        let j = contents
            .files
            .iter()
            .position(|f| f.path.is_some() && f.path == state.found);
        if let Some(j) = j {
            let full = layout(nf, nb, area, 0.0);
            let most = (full.content_height - full.view_height).max(0.0);
            // Items move up as much as it scrolls: look a view at a time,
            // then put it in the middle.
            let step = full.view_height.max(40.0);
            let mut best = (f32::INFINITY, 0.0);
            let mut at = 0.0;
            while at <= most + step {
                let at_ = at.min(most);
                if let Some(p) = layout(nf, nb, area, at_)
                    .items
                    .iter()
                    .find(|p| p.index == nf + j)
                {
                    best = (0.0, (at_ + p.y - area.cy).clamp(0.0, most));
                    break;
                }
                at += step;
            }
            state.scroll = best.1;
        }
    }
    let scroll = state.scroll;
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

    let carrying = !state.selection.is_empty();
    let mut rename_at = None;
    for p in &lay.items {
        let (x, y) = z(p.x, p.y);
        match p.slot {
            Slot::Drop => {
                let f = &contents.folders[p.index];
                let (dw, dh) = (p.w * scale, p.h * scale);
                // Search lights what matches (and, softer, what holds a
                // match) and dims the rest.
                let light = state.light(f);
                let alpha = if light == Some(0.0) {
                    alpha * 0.3
                } else {
                    alpha
                };
                scene.items.push(Item::Drop {
                    x,
                    y,
                    w: dw,
                    h: dh,
                    glow: f.glow.max(light.unwrap_or(0.0)),
                    selected: state.is_picked(f),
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
                if f.inside.is_empty() {
                    for (i, line) in f.peek.iter().enumerate() {
                        let ly = top + (15.0 + 12.0 * i as f32) * scale;
                        if ly > y + dh * 0.3 {
                            break;
                        }
                        scene.items.push(label(
                            x,
                            ly,
                            line,
                            PEEK_SIZE,
                            scale,
                            dw * 0.7,
                            0.55,
                            alpha,
                        ));
                    }
                } else {
                    minis(&mut scene.items, &f.inside, x, y, dw, dh, alpha);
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
                let name_h = NAME_SIZE * 1.7 * scale;
                scene.targets.push((
                    Area::Rect {
                        x: x - dw * 0.4,
                        y: top - name_h / 2.0,
                        w: dw * 0.8,
                        h: name_h,
                    },
                    Target::Name(p.index),
                ));
                let renaming = match state.typing.as_ref().map(|t| &t.what) {
                    Some(Naming::Rename(path)) => f.path.as_ref() == Some(path),
                    Some(Naming::RenameGroup(g)) => f.place == Some(Place::AppGroup(g.clone())),
                    _ => false,
                };
                if renaming {
                    rename_at = Some((x, top, dw.max(150.0)));
                }
                if carrying && state.picker.is_none() && state.accepts(f) {
                    let (sx, sy, r) = (x, y + dh * 0.5, SPOT_R * scale);
                    scene.items.push(Item::Spot {
                        x: sx,
                        y: sy,
                        r,
                        alpha,
                    });
                    let hr = r + 5.0;
                    scene.targets.push((
                        Area::Rect {
                            x: sx - hr,
                            y: sy - hr,
                            w: hr * 2.0,
                            h: hr * 2.0,
                        },
                        Target::PutIn(p.index),
                    ));
                }
            }
            Slot::Bead => {
                let j = p.index - nf;
                let f = &contents.files[j];
                let app = f.app.and_then(|i| state.apps.get(i));
                let icon = app.and_then(|a| a.icon.clone());
                // A faint bead: an installer that isn't installed.
                let faint = if f.dim { 0.4 } else { 1.0 };
                let light = state.light(f);
                let found = f.path.is_some() && f.path == state.found;
                let alpha = if light == Some(0.0) {
                    alpha * 0.3
                } else {
                    alpha
                };
                scene.items.push(Item::Bead {
                    x,
                    y: y - 8.0 * scale,
                    r: BEAD_R * scale * if icon.is_some() { 1.3 } else { 1.0 },
                    glow: if found {
                        1.0
                    } else {
                        f.glow.max(light.unwrap_or(0.0))
                    },
                    icon,
                    selected: state.is_picked(f),
                    alpha: alpha * faint,
                });
                // Being installed or uninstalled: how far, on the bead.
                let busy = state.app_busy.as_ref().filter(|b| {
                    f.path.as_ref() == Some(&b.path) || app.is_some_and(|a| a.file == b.path)
                });
                let busy_text = busy.map(|b| match b.progress {
                    Some(p) => format!("{} {}%", b.verb, (p * 100.0).round() as u32),
                    None => format!("{}…", b.verb),
                });
                if let Some(Naming::Rename(path)) = state.typing.as_ref().map(|t| &t.what)
                    && f.path.as_ref() == Some(path)
                {
                    rename_at = Some((x, y + 12.0 * scale, (p.w * scale).max(150.0)));
                }
                scene.items.push(label(
                    x,
                    y + 12.0 * scale,
                    busy_text.as_deref().unwrap_or(&f.name),
                    BEAD_LABEL_SIZE,
                    scale,
                    p.w * scale,
                    if busy_text.is_some() { 0.1 } else { 0.33 },
                    alpha
                        * if busy_text.is_some() {
                            1.0
                        } else {
                            faint.max(0.6)
                        },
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
    let frame = Oval {
        cx,
        cy,
        rx: frx,
        ry: fry,
    };
    scene.frame = Some(frame);
    overlays(state, &mut scene, frame, rename_at);
    scene
}

/// The "put in" spot's radius.
const SPOT_R: f32 = 7.0;
const ROW: f32 = 24.0;

/// Rough width of `text` at `size`.
fn text_w(text: &str, size: f32) -> f32 {
    text.chars().count() as f32 * size * 0.56
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> Area {
    Area::Rect {
        x: x - w / 2.0,
        y: y - h / 2.0,
        w,
        h,
    }
}

/// Whether a `w`×`h` box centred at (x, y) lies inside `o` shrunk by SNUG.
fn box_inside(o: Oval, x: f32, y: f32, w: f32, h: f32) -> bool {
    let snug = Oval {
        rx: o.rx * SNUG,
        ry: o.ry * SNUG,
        ..o
    };
    [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)]
        .iter()
        .all(|(sx, sy)| snug.contains(x + sx * w / 2.0, y + sy * h / 2.0))
}

/// Move a box toward the oval's middle until it fits, narrowing it if even
/// the middle is too small. Its centre and width, or None if nothing fits.
fn fit(o: Oval, x: f32, y: f32, w: f32, h: f32) -> Option<(f32, f32, f32)> {
    let mut w = w.min(o.rx * 2.0 * SNUG * 0.9);
    while w >= 24.0 {
        for k in 0..=20 {
            let t = 1.0 - k as f32 / 20.0;
            let (px, py) = (o.cx + (x - o.cx) * t, o.cy + (y - o.cy) * t);
            if box_inside(o, px, py, w, h) {
                return Some((px, py, w));
            }
        }
        w *= 0.85;
    }
    None
}

/// The lowest spot (centred across) where a `w`×`h` box fits.
fn fit_low(o: Oval, w: f32, h: f32) -> Option<(f32, f32, f32)> {
    let (rx, ry) = (o.rx * SNUG, o.ry * SNUG);
    let w = w.min(rx * 2.0 * 0.9);
    let t = (w / 2.0 / rx).min(1.0);
    let y = o.cy + ry * (1.0 - t * t).sqrt() - h / 2.0;
    fit(o, o.cx, y, w, h)
}

fn choice_label(c: Choice, in_trash: bool) -> &'static str {
    match c {
        Choice::OneByOne if in_trash => "Throw away here",
        Choice::OneByOne => "One by one",
        Choice::AsOneDrop => "As one drop…",
        Choice::CopyHere => "Copy here",
        Choice::NewDrop => "New drop…",
    }
}

/// The cluster, its menu, messages, and whatever is open on top.
fn overlays(state: &State, scene: &mut Scene, frame: Oval, rename_at: Option<(f32, f32, f32)>) {
    let ui = |x, y, text: &str, max_w, grey| label(x, y, text, UI_SIZE, 1.0, max_w, grey, 1.0);
    let mut top_of_low = frame.cy + frame.ry * SNUG;

    // The cluster: what is carried, at the bottom of the oval.
    let carried = &state.selection;
    let rows = if carried.is_empty() { 1.0 } else { 2.0 };
    let ph = ROW * rows + 8.0;
    if state.picker.is_some() {
        top_of_low = picker_pill(state, scene, frame);
    }
    let menu = menu(state);
    let low = if state.picker.is_none()
        && (!carried.is_empty() || state.busy.is_some() || state.app_busy.is_some())
    {
        // Too small a window: no cluster (Esc still lets go).
        fit_low(frame, (menu.len() as f32 * 80.0).max(330.0), ph)
    } else {
        None
    };
    if let Some((px, py, pw)) = low {
        scene.items.push(Item::Pill {
            x: px,
            y: py,
            w: pw,
            h: ph,
            alpha: 1.0,
        });
        top_of_low = py - ph / 2.0;
        let row1 = py - ph / 2.0 + 4.0 + ROW / 2.0;
        let mut text = if carried.is_empty() {
            String::new()
        } else {
            format!("{} carried", carried.len())
        };
        if let Some(b) = &state.busy {
            let busy = format!("{} {}%", b.verb, (b.progress * 100.0).round() as u32);
            text = if text.is_empty() {
                busy
            } else {
                format!("{text} · {busy}")
            };
        }
        if let Some(b) = &state.app_busy {
            let busy = match b.progress {
                Some(p) => format!("{} {}%", b.verb, (p * 100.0).round() as u32),
                None => format!("{}…", b.verb),
            };
            text = if text.is_empty() {
                busy
            } else {
                format!("{text} · {busy}")
            };
        }
        // As many beads as fit beside some of the text.
        let pitch = 16.0;
        let room = pw - 24.0;
        let full = text_w(&text, UI_SIZE);
        let mut shown = carried.len().min(5);
        while shown > 0 && shown as f32 * pitch + 8.0 + full.min(40.0) > room {
            shown -= 1;
        }
        let beads_w = shown as f32 * pitch;
        let tw = full.min(room - beads_w - 8.0).max(0.0);
        let left = px - (beads_w + 8.0 + tw) / 2.0;
        for (i, _) in carried.iter().take(shown).enumerate() {
            let bx = left + pitch * (i as f32 + 0.5);
            scene.items.push(Item::Bead {
                x: bx,
                y: row1,
                r: 6.0,
                glow: 0.0,
                icon: None,
                selected: false,
                alpha: 1.0,
            });
            scene
                .targets
                .push((rect(bx, row1, pitch, ROW), Target::Carried(i)));
        }
        scene.items.push(ui(
            left + beads_w + 8.0 + tw / 2.0,
            row1,
            &text,
            tw.max(10.0),
            0.25,
        ));
        if !carried.is_empty() {
            let row2 = row1 + ROW;
            let cell = (pw - 16.0) / menu.len() as f32;
            for (i, m) in menu.iter().enumerate() {
                let mx = px - pw / 2.0 + 8.0 + cell * (i as f32 + 0.5);
                scene.items.push(ui(mx, row2, m.label(), cell - 4.0, 0.1));
                scene
                    .targets
                    .push((rect(mx, row2, cell, ROW), Target::Menu(*m)));
            }
        }
    }

    // A note, just above the cluster.
    if let Some(msg) = &state.message {
        let w = text_w(msg, UI_SIZE) + 28.0;
        let spot = if top_of_low < frame.cy + frame.ry * SNUG {
            fit(frame, frame.cx, top_of_low - ROW / 2.0 - 6.0, w, ROW)
        } else {
            fit_low(frame, w, ROW)
        };
        if let Some((mx, my, mw)) = spot {
            scene.items.push(Item::Pill {
                x: mx,
                y: my,
                w: mw,
                h: ROW,
                alpha: 1.0,
            });
            scene.items.push(ui(mx, my, msg, mw - 16.0, 0.2));
        }
    }

    if let Some(search) = &state.search {
        search_pill(search, scene, frame);
    }

    // Whatever is open on top takes the clicks.
    let mut modal: Vec<(Area, Target)> = Vec::new();
    let mut under = Target::Dismiss;
    let whole = Area::Rect {
        x: frame.cx - frame.rx * 2.0,
        y: frame.cy - frame.ry * 2.0,
        w: frame.rx * 4.0,
        h: frame.ry * 4.0,
    };
    let overwrite = state.picker.as_ref().and_then(|p| p.overwrite.as_ref());
    if let Some(p) = &state.peek {
        peek_view(p, scene, frame);
    } else if let Some(o) = &state.open_with {
        open_with_list(state, o, scene, frame, &mut modal);
    } else if let Some(q) = &state.question {
        under = Target::Block;
        let h = ROW * 2.0 + 16.0;
        let (x, y, w) =
            fit(frame, frame.cx, frame.cy, 340.0, h).unwrap_or((frame.cx, frame.cy, 200.0));
        scene.items.push(Item::Pill {
            x,
            y,
            w,
            h,
            alpha: 1.0,
        });
        let r1 = y - h / 2.0 + 8.0 + ROW / 2.0;
        scene.items.push(ui(x, r1, &q.text(), w - 16.0, 0.1));
        let answers = q.answers();
        let cell = (w - 16.0) / answers.len() as f32;
        for (i, (r, text)) in answers.iter().enumerate() {
            let ax = x - w / 2.0 + 8.0 + cell * (i as f32 + 0.5);
            scene.items.push(ui(ax, r1 + ROW, text, cell - 4.0, 0.1));
            modal.push((rect(ax, r1 + ROW, cell, ROW), Target::Reply(*r)));
        }
    } else if let Some(path) = overwrite {
        under = Target::Block;
        let h = ROW * 2.0 + 16.0;
        let (x, y, w) =
            fit(frame, frame.cx, frame.cy, 340.0, h).unwrap_or((frame.cx, frame.cy, 200.0));
        scene.items.push(Item::Pill {
            x,
            y,
            w,
            h,
            alpha: 1.0,
        });
        let r1 = y - h / 2.0 + 8.0 + ROW / 2.0;
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let name = truncate_label(&name, chars_for(w - 140.0, UI_SIZE));
        scene.items.push(ui(
            x,
            r1,
            &format!("“{name}” is already there"),
            w - 16.0,
            0.1,
        ));
        let answers = [(Control::Replace, "Replace it"), (Control::Keep, "Don't")];
        let cell = (w - 16.0) / answers.len() as f32;
        for (i, (c, text)) in answers.iter().enumerate() {
            let ax = x - w / 2.0 + 8.0 + cell * (i as f32 + 0.5);
            scene.items.push(ui(ax, r1 + ROW, text, cell - 4.0, 0.1));
            modal.push((rect(ax, r1 + ROW, cell, ROW), Target::Control(*c)));
        }
    } else if let Some(ask) = &state.ask {
        under = Target::Block;
        let many = ask.left() > 1;
        let h = if many {
            ROW * 3.0 + 16.0
        } else {
            ROW * 2.0 + 16.0
        };
        // A question must stay answerable: in a window too small for it,
        // it sits in the middle anyway.
        let (x, y, w) =
            fit(frame, frame.cx, frame.cy, 340.0, h).unwrap_or((frame.cx, frame.cy, 200.0));
        scene.items.push(Item::Pill {
            x,
            y,
            w,
            h,
            alpha: 1.0,
        });
        let r1 = y - h / 2.0 + 8.0 + ROW / 2.0;
        let name = truncate_label(&ask.name(), chars_for(w - 140.0, UI_SIZE));
        scene.items.push(ui(
            x,
            r1,
            &format!("“{name}” is already there"),
            w - 16.0,
            0.1,
        ));
        let all = [
            (Clash::Replace, "Replace"),
            (Clash::KeepBoth, "Keep both"),
            (Clash::Skip, "Skip"),
        ];
        // Two carried things with one name: never Replace one with the other.
        let answers = if ask.among() { &all[1..] } else { &all[..] };
        let cell = (w - 16.0) / answers.len() as f32;
        for (i, (c, text)) in answers.iter().enumerate() {
            let ax = x - w / 2.0 + 8.0 + cell * (i as f32 + 0.5);
            scene.items.push(ui(ax, r1 + ROW, text, cell - 4.0, 0.1));
            modal.push((rect(ax, r1 + ROW, cell, ROW), Target::Answer(*c)));
        }
        if many {
            let text = format!(
                "{} The same for all {}",
                if ask.for_all { "●" } else { "○" },
                ask.left()
            );
            scene
                .items
                .push(ui(x, r1 + ROW * 2.0, &text, w - 16.0, 0.35));
            modal.push((rect(x, r1 + ROW * 2.0, w * 0.6, ROW), Target::ForAll));
        }
    } else if let Some(t) = &state.typing {
        let (fx, fy, fw) = match (t.at, rename_at) {
            (Some((x, y)), _) => (x, y, 180.0),
            (None, Some(at)) => at,
            (None, None) => (frame.cx, frame.cy, 180.0),
        };
        let h = ROW + 4.0;
        let (x, y, w) = fit(frame, fx, fy, fw, h).unwrap_or((frame.cx, frame.cy, fw));
        scene.items.push(Item::Pill {
            x,
            y,
            w,
            h,
            alpha: 1.0,
        });
        let shown = format!("{}|", t.text);
        // Keep the end (where you type) in view.
        let room = chars_for(w - 16.0, UI_SIZE);
        let shown = if shown.chars().count() > room {
            let skip = shown.chars().count() - room + 1;
            format!("…{}", shown.chars().skip(skip).collect::<String>())
        } else {
            shown
        };
        scene
            .items
            .push(label(x, y, &shown, UI_SIZE, 1.0, w - 8.0, 0.05, 1.0));
        modal.push((rect(x, y, w, h), Target::Field));
        let hint = match t.what {
            Naming::Rename(_) => None,
            Naming::NewDrop(_) => Some("Name the new drop"),
            Naming::AsOneDrop(_) => Some("Name the drop to hold them"),
            Naming::GoTo => Some("Type a path"),
            Naming::RenameGroup(_) => None,
            Naming::NewGroup => Some("Name the new drop"),
            Naming::AsOneGroup => Some("Name the drop to hold them"),
        };
        if let Some(hint) = hint
            && let Some((_, hy, _)) = fit(frame, x, y - h / 2.0 - UI_SIZE, w, UI_SIZE)
        {
            scene.items.push(ui(x, hy, hint, w, 0.45));
        }
    } else if let Some(b) = &state.bubble {
        let in_trash = *state.location.current() == Place::Trash;
        let h = ROW * b.choices.len() as f32 + 10.0;
        let (x, y, w) = fit(frame, b.x, b.y, 140.0, h).unwrap_or((frame.cx, frame.cy, 140.0));
        scene.items.push(Item::Pill {
            x,
            y,
            w,
            h,
            alpha: 1.0,
        });
        for (i, c) in b.choices.iter().enumerate() {
            let cy = y - h / 2.0 + 5.0 + ROW * (i as f32 + 0.5);
            scene
                .items
                .push(ui(x, cy, choice_label(*c, in_trash), w - 12.0, 0.1));
            modal.push((rect(x, cy, w, ROW), Target::Choice(*c)));
        }
    } else {
        return;
    }
    scene.targets.clear();
    scene.targets.push((whole, under));
    scene.targets.extend(modal);
}

/// Peek: a big pill in the middle with the file's name and what is in it.
/// A click anywhere closes it.
fn peek_view(p: &crate::state::PeekView, scene: &mut Scene, frame: Oval) {
    use crate::model::peek::Peek;
    let ui = |x, y, text: &str, max_w, grey| label(x, y, text, UI_SIZE, 1.0, max_w, grey, 1.0);
    let (bw, bh) = (frame.rx * 1.3, frame.ry * 1.3);
    let (x, y, w) = fit(frame, frame.cx, frame.cy, bw, bh).unwrap_or((frame.cx, frame.cy, bw));
    let h = bh;
    scene.items.push(Item::Pill {
        x,
        y,
        w,
        h,
        alpha: 1.0,
    });
    let top = y - h / 2.0 + 6.0 + ROW / 2.0;
    scene.items.push(ui(x, top, &p.name, w - 24.0, 0.35));
    // The room below the name.
    let (ax, ay) = (x, top + ROW / 2.0 + (h - ROW - 18.0) / 2.0 + 2.0);
    let (aw, ah) = (w - 24.0, h - ROW - 18.0);
    match &p.content {
        None => scene.items.push(ui(ax, ay, "Looking…", aw, 0.5)),
        Some(Peek::Nothing(why)) => scene.items.push(ui(ax, ay, why, aw, 0.4)),
        Some(Peek::Picture(pic)) => {
            let (pw, ph) = (pic.width as f32, pic.height as f32);
            // As big as fits, never blown up past twice its size.
            let k = (aw / pw).min(ah / ph).min(2.0);
            scene.items.push(Item::Picture {
                x: ax,
                y: ay,
                w: pw * k,
                h: ph * k,
                pic: pic.clone(),
                alpha: 1.0,
            });
        }
        Some(Peek::Text { lines, cut }) => {
            let size = UI_SIZE - 0.5;
            let fit_lines = ((ah / crate::state::PEEK_LINE).floor() as usize).max(1);
            let left = ax - aw / 2.0;
            let first_y = ay - ah / 2.0 + crate::state::PEEK_LINE / 2.0;
            let shown: Vec<&String> = lines.iter().skip(p.line).take(fit_lines).collect();
            let more = *cut && p.line + fit_lines >= lines.len();
            for (k, line) in shown.iter().enumerate() {
                let text = truncate_label(line, chars_for(aw, size));
                scene.items.push(Item::Line {
                    x: left,
                    y: first_y + crate::state::PEEK_LINE * k as f32,
                    text,
                    size,
                    grey: 0.15,
                    alpha: 1.0,
                });
            }
            if more && shown.len() < fit_lines {
                scene.items.push(Item::Line {
                    x: left,
                    y: first_y + crate::state::PEEK_LINE * shown.len() as f32,
                    text: "…".into(),
                    size,
                    grey: 0.5,
                    alpha: 1.0,
                });
            }
        }
    }
}

/// What is typed, and where Enter would fly: near the top of the oval,
/// over the contents (they stay clickable around it).
fn search_pill(search: &crate::state::Search, scene: &mut Scene, frame: Oval) {
    let ui = |x, y, text: &str, max_w, grey| label(x, y, text, UI_SIZE, 1.0, max_w, grey, 1.0);
    let rows = search.hits.len().max(1);
    let h = ROW * (rows as f32 + 1.0) + 8.0;
    let Some((x, y, w)) = fit(frame, frame.cx, frame.cy - frame.ry * 0.45, 340.0, h) else {
        return;
    };
    scene.items.push(Item::Pill {
        x,
        y,
        w,
        h,
        alpha: 1.0,
    });
    let top = y - h / 2.0 + 4.0 + ROW / 2.0;
    let typed = format!("{}|", search.query);
    let room = chars_for(w - 16.0, UI_SIZE);
    let typed = if typed.chars().count() > room {
        let skip = typed.chars().count() - room + 1;
        format!("…{}", typed.chars().skip(skip).collect::<String>())
    } else {
        typed
    };
    scene
        .items
        .push(label(x, top, &typed, UI_SIZE, 1.0, w - 16.0, 0.05, 1.0));
    scene.targets.push((rect(x, top, w, ROW), Target::Field));
    if search.hits.is_empty() {
        let text = if search.index.is_none() {
            "Looking…"
        } else {
            "Nothing called that"
        };
        scene.items.push(ui(x, top + ROW, text, w - 16.0, 0.5));
    }
    for (k, hit) in search.hits.iter().enumerate() {
        let ry = top + ROW * (k as f32 + 1.0);
        let chosen = k == search.chosen;
        let text = format!(
            "{}{} · {}",
            if chosen { "› " } else { "" },
            hit.name,
            hit.trail
        );
        scene
            .items
            .push(ui(x, ry, &text, w - 16.0, if chosen { 0.05 } else { 0.45 }));
        scene.targets.push((rect(x, ry, w, ROW), Target::Hit(k)));
    }
}

/// The Open with list: the file's name, a row per app, then "always use
/// it", every app / suited ones, and "More" when they don't all fit.
fn open_with_list(
    state: &State,
    o: &crate::state::OpenWith,
    scene: &mut Scene,
    frame: Oval,
    modal: &mut Vec<(Area, Target)>,
) {
    let ui = |x, y, text: &str, max_w, grey| label(x, y, text, UI_SIZE, 1.0, max_w, grey, 1.0);
    let offered = o.offered(&state.apps);
    let first = o.first.min(offered.len().saturating_sub(1));
    let left = offered.len() - first.min(offered.len());
    // As many rows as fit (at least one).
    let mut rows = left.clamp(1, 8);
    let place = loop {
        let h = ROW * (rows as f32 + 2.0) + 16.0;
        if let Some(p) = fit(frame, frame.cx, frame.cy, 300.0, h) {
            break Some((p, h));
        }
        if rows == 1 {
            break None;
        }
        rows -= 1;
    };
    let ((x, y, w), h) = place.unwrap_or(((frame.cx, frame.cy, 200.0), ROW * 3.0 + 16.0));
    scene.items.push(Item::Pill {
        x,
        y,
        w,
        h,
        alpha: 1.0,
    });
    let top = y - h / 2.0 + 8.0 + ROW / 2.0;
    let name = truncate_label(&o.name, chars_for(w - 110.0, UI_SIZE));
    scene
        .items
        .push(ui(x, top, &format!("Open “{name}” with"), w - 16.0, 0.35));
    let shown: Vec<usize> = offered.iter().skip(first).take(rows).copied().collect();
    if shown.is_empty() {
        scene
            .items
            .push(ui(x, top + ROW, "No apps found", w - 16.0, 0.5));
    }
    for (k, &i) in shown.iter().enumerate() {
        let ry = top + ROW * (k as f32 + 1.0);
        let app = &state.apps[i];
        let text = if o.default.as_deref() == Some(app.id.as_str()) {
            format!("{} · default", app.name)
        } else {
            app.name.clone()
        };
        scene.items.push(ui(x, ry, &text, w - 16.0, 0.05));
        modal.push((rect(x, ry, w - 8.0, ROW), Target::With(With::App(i))));
    }
    let fy = top + ROW * (rows.max(1) as f32 + 1.0);
    let mut foot: Vec<(Target, String)> = Vec::new();
    if o.mime.is_some() {
        let dot = if o.make_default { "●" } else { "○" };
        foot.push((Target::With(With::Default), format!("{dot} Always use it")));
    }
    if !o.suited.is_empty() {
        let t = if o.all { "Suited apps" } else { "All apps" };
        foot.push((Target::With(With::All), t.into()));
    }
    if offered.len() > rows {
        foot.push((Target::With(With::More(shown.len())), "More".into()));
    }
    if !foot.is_empty() {
        let cell = (w - 16.0) / foot.len() as f32;
        for (k, (t, text)) in foot.iter().enumerate() {
            let fx = x - w / 2.0 + 8.0 + cell * (k as f32 + 0.5);
            scene.items.push(ui(fx, fy, text, cell - 4.0, 0.3));
            modal.push((rect(fx, fy, cell, ROW), *t));
        }
    }
}

/// The picker's pill at the bottom of the oval: the name field or what is
/// chosen, then the filter, Cancel and Choose/Save; the app's title above.
/// Returns the top of what it drew.
fn picker_pill(state: &State, scene: &mut Scene, frame: Oval) -> f32 {
    let ui = |x, y, text: &str, max_w, grey| label(x, y, text, UI_SIZE, 1.0, max_w, grey, 1.0);
    let bottom = frame.cy + frame.ry * SNUG;
    let Some(p) = &state.picker else {
        return bottom;
    };
    let ph = ROW * 2.0 + 8.0;
    // The controls must stay reachable: in a tiny window, the middle.
    let (px, py, pw) = fit_low(frame, 340.0, ph).unwrap_or((frame.cx, frame.cy, 200.0));
    scene.items.push(Item::Pill {
        x: px,
        y: py,
        w: pw,
        h: ph,
        alpha: 1.0,
    });
    let row1 = py - ph / 2.0 + 4.0 + ROW / 2.0;
    let row2 = row1 + ROW;
    let room = pw - 24.0;
    match p.kind() {
        Kind::Save => {
            let shown = format!("{}|", p.name);
            let fit_chars = chars_for(room, UI_SIZE);
            let shown = if shown.chars().count() > fit_chars {
                let skip = shown.chars().count() - fit_chars + 1;
                format!("…{}", shown.chars().skip(skip).collect::<String>())
            } else {
                shown
            };
            scene
                .items
                .push(label(px, row1, &shown, UI_SIZE, 1.0, room, 0.05, 1.0));
            scene
                .targets
                .push((rect(px, row1, room, ROW), Target::Field));
        }
        kind => {
            let picked = state.picked_label();
            let here = state.here_label();
            let (text, grey) = match kind {
                Kind::Open if picked.is_empty() => ("Pick a file".to_string(), 0.5),
                Kind::Folder | Kind::SaveFiles if picked.is_empty() => match here {
                    Some(h) if kind == Kind::SaveFiles => (format!("Save in {h}"), 0.25),
                    Some(h) => (format!("This drop: {h}"), 0.25),
                    None => ("Pick a drop".to_string(), 0.5),
                },
                Kind::SaveFiles => (format!("Save in {picked}"), 0.1),
                _ => (picked, 0.1),
            };
            scene.items.push(ui(px, row1, &text, room, grey));
        }
    }
    let mut controls: Vec<(Control, String)> = Vec::new();
    if let Some(f) = p.filter_name()
        && p.pick.filters.len() > 1
    {
        controls.push((Control::Filter, format!("Show: {f}")));
    }
    controls.push((Control::Cancel, "Cancel".into()));
    controls.push((Control::Accept, p.accept_label()));
    let cell = (pw - 16.0) / controls.len() as f32;
    for (i, (c, text)) in controls.iter().enumerate() {
        let cx = px - pw / 2.0 + 8.0 + cell * (i as f32 + 0.5);
        let grey = if *c == Control::Accept { 0.0 } else { 0.3 };
        scene.items.push(ui(cx, row2, text, cell - 4.0, grey));
        scene
            .targets
            .push((rect(cx, row2, cell, ROW), Target::Control(*c)));
    }
    let mut top = py - ph / 2.0;
    // The app's title ("Save Image") just above.
    if !p.pick.title.is_empty()
        && let Some((tx, ty, tw)) = fit(
            frame,
            frame.cx,
            top - UI_SIZE,
            text_w(&p.pick.title, UI_SIZE) + 16.0,
            UI_SIZE * 1.6,
        )
    {
        scene.items.push(ui(tx, ty, &p.pick.title, tw, 0.4));
        top = ty - UI_SIZE * 0.8;
    }
    top
}

/// The actions offered for what is carried.
fn menu(state: &State) -> Vec<Menu> {
    let mut m = Vec::new();
    if state.installable().is_some() {
        m.push(Menu::Install);
    }
    match state.uninstallable() {
        Some((_, crate::model::install::Removal::Remove(_))) => m.push(Menu::Uninstall),
        Some((_, crate::model::install::Removal::System)) => m.push(Menu::System),
        None => {}
    }
    if state.can_peek() {
        m.push(Menu::Peek);
    }
    if state.can_open_with() {
        m.push(Menu::OpenWith);
    }
    if state.renamable().is_ok() {
        m.push(Menu::Rename);
    }
    if state.selection.iter().any(|p| p.group) {
        m.push(Menu::RemoveDrop);
    }
    let in_trash = |p: &std::path::Path| p.starts_with(state.trash.root());
    if state
        .selection
        .iter()
        .any(|p| !p.group && in_trash(&p.path))
    {
        m.push(Menu::PutBack);
    }
    let things = |p: &&crate::state::Picked| !p.app && !p.group;
    if state
        .selection
        .iter()
        .filter(things)
        .any(|p| !in_trash(&p.path))
    {
        m.push(Menu::Trash);
    }
    if state.selection.iter().any(|p| things(&p)) {
        m.push(Menu::CopyPath);
    }
    m.push(Menu::LetGo);
    m
}

pub fn hit(scene: &Scene, x: f32, y: f32) -> Target {
    let cut = scene.clip.is_some_and(|o| !o.contains(x, y));
    scene
        .targets
        .iter()
        .rev()
        .filter(|(_, t)| {
            !(cut
                && matches!(
                    t,
                    Target::Folder(_) | Target::File(_) | Target::Name(_) | Target::PutIn(_)
                ))
        })
        .find(|(a, _)| a.contains(x, y))
        .map_or_else(
            || match scene.frame {
                Some(o) if !o.contains(x, y) => Target::Outside,
                _ => Target::Empty,
            },
            |(_, t)| *t,
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ops::Clash, place::Place, seen::Seen};
    use std::fs;

    fn state(home: &std::path::Path) -> State {
        let mut s = State::new(
            None,
            home.to_path_buf(),
            Seen::default(),
            vec![],
            crate::model::trash::Trash::new(home.join(".local/share/Trash")),
        );
        s.media = home.join("no-media");
        s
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
        // Folders: Recent, Applications, Trash, Computer, Documents (no
        // Downloads here).
        let drops: Vec<(f32, f32)> = scene
            .items
            .iter()
            .filter_map(|i| match i {
                // Not the tiny ones drawn inside a drop.
                Item::Drop { x, y, w, .. } if *w > 40.0 => Some((*x, *y)),
                _ => None,
            })
            .collect();
        assert_eq!(drops.len(), 5);
        assert_eq!(hit(&scene, drops[2].0, drops[2].1), Target::Folder(2));
        assert_eq!(hit(&scene, 4.0, 4.0), Target::Outside);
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
                Item::Bead { x, y, r, .. } if *r >= BEAD_R => Some((*x, *y)),
                _ => None,
            })
            .unwrap();
        assert_eq!(hit(&scene, x, y), Target::File(0));
    }

    #[test]
    fn folder_drop_shows_what_is_inside_small() {
        let d = home();
        std::fs::write(d.path().join("Documents/notes.txt"), "").unwrap();
        let mut s = state(d.path());
        let scene = build(&mut s, W, H, settled());
        let docs = s
            .contents(settled())
            .folders
            .iter()
            .position(|f| f.name == "Documents")
            .unwrap();
        let ((x, y), (w, h)) = scene
            .targets
            .iter()
            .find_map(|(a, t)| match (a, t) {
                (Area::Rect { x, y, w, h }, Target::Folder(i)) if *i == docs => {
                    Some(((*x, *y), (*w, *h)))
                }
                _ => None,
            })
            .unwrap();
        let inside = |px: f32, py: f32| px > x && px < x + w && py > y && py < y + h;
        let tiny_drops = scene
            .items
            .iter()
            .filter(|i| matches!(i, Item::Drop { x, y, w, .. } if *w < 40.0 && inside(*x, *y)))
            .count();
        let tiny_beads = scene
            .items
            .iter()
            .filter(|i| matches!(i, Item::Bead { x, y, r, .. } if *r < BEAD_R && inside(*x, *y)))
            .count();
        assert_eq!((tiny_drops, tiny_beads), (1, 1));
        // No names listed in it any more.
        assert!(
            !scene
                .items
                .iter()
                .any(|i| matches!(i, Item::Label { text, .. } if text == "notes.txt"))
        );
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
                    Item::Ring { .. }
                    | Item::Clip(_)
                    | Item::Pill { .. }
                    | Item::Spot { .. }
                    | Item::Picture { .. }
                    | Item::Line { .. } => {}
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
        s.on_action(crate::state::Action::Enter(4), now);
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

    // ---- F2 ----

    use crate::state::{Action, Choice};

    fn targets_of(scene: &Scene, want: impl Fn(&Target) -> bool) -> Vec<(Area, Target)> {
        scene
            .targets
            .iter()
            .filter(|(_, t)| want(t))
            .copied()
            .collect()
    }

    fn centre(a: &Area) -> (f32, f32) {
        match *a {
            Area::Rect { x, y, w, h } => (x + w / 2.0, y + h / 2.0),
            Area::Band { cx, cy, .. } => (cx, cy),
        }
    }

    fn folder_named(s: &mut State, name: &str) -> usize {
        s.contents(settled())
            .folders
            .iter()
            .position(|f| f.name == name)
            .unwrap()
    }

    #[test]
    fn name_click_targets_pick() {
        let d = home();
        let mut s = state(d.path());
        let scene = build(&mut s, W, H, settled());
        let docs = folder_named(&mut s, "Documents");
        let names = targets_of(&scene, |t| *t == Target::Name(docs));
        assert_eq!(names.len(), 1);
        let (x, y) = centre(&names[0].0);
        assert_eq!(hit(&scene, x, y), Target::Name(docs));
        // The drop's middle still zooms.
        let drop = targets_of(&scene, |t| *t == Target::Folder(docs));
        let Area::Rect { x, y, w, h } = drop[0].0 else {
            panic!()
        };
        assert_eq!(hit(&scene, x + w / 2.0, y + h * 0.75), Target::Folder(docs));
    }

    #[test]
    fn picked_items_drawn_selected() {
        let d = home();
        let mut s = state(d.path());
        let docs = folder_named(&mut s, "Documents");
        s.on_action(Action::PickFolder(docs), settled());
        s.on_action(Action::PickFile(0), settled());
        let scene = build(&mut s, W, H, settled());
        let selected_drops = scene
            .items
            .iter()
            .filter(|i| matches!(i, Item::Drop { selected: true, .. }))
            .count();
        let selected_beads = scene
            .items
            .iter()
            .filter(|i| matches!(i, Item::Bead { selected: true, .. }))
            .count();
        assert_eq!(selected_drops, 1);
        // The file's own bead, plus none of the cluster's.
        assert_eq!(selected_beads, 1);
    }

    #[test]
    fn cluster_shows_count_and_unpicks() {
        let d = home();
        let mut s = state(d.path());
        assert!(
            targets_of(&build(&mut s, W, H, settled()), |t| matches!(
                t,
                Target::Carried(_)
            ))
            .is_empty()
        );
        let docs = folder_named(&mut s, "Documents");
        s.on_action(Action::PickFolder(docs), settled());
        s.on_action(Action::PickFile(0), settled());
        let scene = build(&mut s, W, H, settled());
        assert!(
            scene
                .items
                .iter()
                .any(|i| matches!(i, Item::Label { text, .. } if text == "2 carried"))
        );
        let carried = targets_of(&scene, |t| matches!(t, Target::Carried(_)));
        assert_eq!(carried.len(), 2);
        let (x, y) = centre(&carried[1].0);
        assert_eq!(hit(&scene, x, y), Target::Carried(1));
        let menu = targets_of(&scene, |t| matches!(t, Target::Menu(_)));
        let kinds: Vec<Target> = menu.iter().map(|(_, t)| *t).collect();
        assert!(kinds.contains(&Target::Menu(Menu::LetGo)));
        assert!(kinds.contains(&Target::Menu(Menu::Trash)));
        assert!(kinds.contains(&Target::Menu(Menu::CopyPath)));
        assert!(!kinds.contains(&Target::Menu(Menu::Rename)), "two picked");
        for (a, t) in &menu {
            let (x, y) = centre(a);
            assert_eq!(hit(&scene, x, y), *t);
        }
    }

    #[test]
    fn put_in_spots_only_while_carrying() {
        let d = home();
        let mut s = state(d.path());
        let spots = |scene: &Scene| {
            scene
                .items
                .iter()
                .filter(|i| matches!(i, Item::Spot { .. }))
                .count()
        };
        assert_eq!(spots(&build(&mut s, W, H, settled())), 0);
        s.on_action(Action::PickFile(0), settled());
        let scene = build(&mut s, W, H, settled());
        // Trash and Documents take things; Recent and Applications don't;
        // the Computer (/) only where we may write there (root, in the
        // package build).
        let root_writable = rustix::fs::access("/", rustix::fs::Access::WRITE_OK).is_ok();
        assert_eq!(spots(&scene), 2 + usize::from(root_writable));
        let docs = folder_named(&mut s, "Documents");
        let put = targets_of(&scene, |t| *t == Target::PutIn(docs));
        let (x, y) = centre(&put[0].0);
        assert_eq!(hit(&scene, x, y), Target::PutIn(docs));
    }

    fn inside_frame(w: f32, h: f32, x: f32, y: f32) -> bool {
        let (rx, ry) = (w / 2.0 * FRAME, h / 2.0 * FRAME);
        ((x - w / 2.0) / rx).powi(2) + ((y - h / 2.0) / ry).powi(2) <= 1.0001
    }

    fn pills_inside(scene: &Scene, w: f32, h: f32) {
        for item in &scene.items {
            if let Item::Pill {
                x, y, w: pw, h: ph, ..
            } = item
            {
                for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                    assert!(
                        inside_frame(w, h, x + sx * pw / 2.0, y + sy * ph / 2.0),
                        "{item:?} in {w}x{h}"
                    );
                }
            }
        }
    }

    #[test]
    fn bubble_inside_oval_even_at_the_edge() {
        let d = home();
        let mut s = state(d.path());
        s.on_action(Action::PickFile(0), settled());
        for (x, y) in [
            (2.0, 2.0),
            (W - 3.0, H / 2.0),
            (W / 2.0, H - 1.0),
            (W / 2.0, H / 2.0),
        ] {
            s.on_action(Action::EmptySpot(x, y), settled());
            let scene = build(&mut s, W, H, settled());
            pills_inside(&scene, W, H);
            let choices = targets_of(&scene, |t| matches!(t, Target::Choice(_)));
            assert_eq!(choices.len(), 3);
            for (a, t) in &choices {
                let (cx, cy) = centre(a);
                assert_eq!(hit(&scene, cx, cy), *t);
            }
        }
    }

    #[test]
    fn clash_question_has_choices() {
        let d = home();
        fs::write(d.path().join("Documents/todo.txt"), "old").unwrap();
        let mut s = state(d.path());
        s.on_action(Action::PickFile(0), settled());
        let docs = folder_named(&mut s, "Documents");
        s.on_action(Action::PutIn(docs), settled());
        assert!(s.ask.is_some());
        let scene = build(&mut s, W, H, settled());
        assert!(
            scene
                .items
                .iter()
                .any(|i| matches!(i, Item::Label { text, .. } if text.contains("todo.txt")))
        );
        let answers: Vec<Target> = targets_of(&scene, |t| matches!(t, Target::Answer(_)))
            .into_iter()
            .map(|(_, t)| t)
            .collect();
        assert_eq!(
            answers,
            [
                Target::Answer(Clash::Replace),
                Target::Answer(Clash::KeepBoth),
                Target::Answer(Clash::Skip)
            ]
        );
        // Only one question: no "for all".
        assert!(targets_of(&scene, |t| *t == Target::ForAll).is_empty());
        pills_inside(&scene, W, H);
    }

    #[test]
    fn modal_hides_other_targets() {
        let d = home();
        let mut s = state(d.path());
        s.on_action(Action::EmptySpot(W / 2.0, H / 2.0), settled());
        let scene = build(&mut s, W, H, settled());
        assert!(
            scene
                .targets
                .iter()
                .all(|(_, t)| matches!(t, Target::Choice(_) | Target::Dismiss))
        );
        assert_eq!(hit(&scene, 3.0, 3.0), Target::Dismiss);
        s.on_action(Action::Choose(Choice::NewDrop), settled());
        s.on_action(Action::Type("Ideas".into()), settled());
        let scene = build(&mut s, W, H, settled());
        assert!(
            scene
                .items
                .iter()
                .any(|i| matches!(i, Item::Label { text, .. } if text == "Ideas|"))
        );
        assert!(
            scene
                .targets
                .iter()
                .all(|(_, t)| matches!(t, Target::Field | Target::Dismiss))
        );
        assert!(
            scene
                .items
                .iter()
                .any(|i| matches!(i, Item::Label { text, .. } if text == "Name the new drop"))
        );
    }

    #[test]
    fn rename_field_sits_on_the_item() {
        let d = home();
        let mut s = state(d.path());
        s.on_action(Action::PickFile(0), settled());
        s.on_action(Action::Rename, settled());
        let scene = build(&mut s, W, H, settled());
        let bead = scene
            .items
            .iter()
            .find_map(|i| match i {
                Item::Bead {
                    x,
                    y,
                    selected: true,
                    ..
                } => Some((*x, *y)),
                _ => None,
            })
            .unwrap();
        let field = scene
            .items
            .iter()
            .find_map(|i| match i {
                Item::Label { x, y, text, .. } if text == "todo.txt|" => Some((*x, *y)),
                _ => None,
            })
            .unwrap();
        assert!((field.0 - bead.0).abs() < 1.0 && (field.1 - bead.1).abs() < 40.0);
    }

    #[test]
    fn everything_inside_frame_while_carrying() {
        let d = home();
        for i in 0..12 {
            fs::write(d.path().join(format!("f{i}")), "").unwrap();
        }
        let mut s = state(d.path());
        for i in 0..7 {
            s.on_action(Action::PickFile(i), settled());
        }
        s.message = Some("Something to say that is fairly long, to see it fit".into());
        for (w, h) in [(W, H), (420.0, 380.0), (1600.0, 1000.0)] {
            let scene = build(&mut s, w, h, settled());
            pills_inside(&scene, w, h);
            // A scrolling folder's contents are clipped at the oval; the
            // overlays after the clip must fit by themselves.
            let from = scene
                .items
                .iter()
                .rposition(|i| matches!(i, Item::Clip(None)))
                .map_or(0, |i| i + 1);
            for item in &scene.items[from..] {
                match item {
                    Item::Bead { x, y, .. }
                    | Item::Spot { x, y, .. }
                    | Item::Label { x, y, .. } => {
                        assert!(inside_frame(w, h, *x, *y), "{item:?} in {w}x{h}")
                    }
                    _ => {}
                }
            }
        }
    }

    #[test]
    fn same_names_among_carried_show_no_replace() {
        let d = home();
        fs::create_dir(d.path().join("other")).unwrap();
        fs::write(d.path().join("other/todo.txt"), "o").unwrap();
        let mut s = state(d.path());
        s.on_action(Action::PickFile(0), settled());
        s.location.enter(Place::Folder(d.path().join("other")));
        s.refresh();
        s.on_action(Action::PickFile(0), settled());
        s.location.up();
        s.refresh();
        let docs = folder_named(&mut s, "Documents");
        s.on_action(Action::PutIn(docs), settled());
        let scene = build(&mut s, W, H, settled());
        let answers: Vec<Target> = targets_of(&scene, |t| matches!(t, Target::Answer(_)))
            .into_iter()
            .map(|(_, t)| t)
            .collect();
        assert_eq!(
            answers,
            [Target::Answer(Clash::KeepBoth), Target::Answer(Clash::Skip)]
        );
    }

    #[test]
    fn corner_clicks_are_outside() {
        // meniscus clips the window to an oval: a corner isn't an empty spot.
        let d = home();
        let mut s = state(d.path());
        let scene = build(&mut s, W, H, settled());
        assert_eq!(hit(&scene, 2.0, 2.0), Target::Outside);
        assert_eq!(hit(&scene, W * 0.2, H / 2.0), Target::Empty);
    }

    #[test]
    fn tiny_windows_keep_overlays_inside() {
        let d = home();
        for i in 0..8 {
            fs::write(d.path().join(format!("f{i}")), "").unwrap();
        }
        let mut s = state(d.path());
        for i in 0..8 {
            s.on_action(Action::PickFile(i), settled());
        }
        s.message = Some("A note that is rather long for a tiny window".into());
        for (w, h) in [(160.0, 120.0), (240.0, 200.0), (300.0, 260.0)] {
            let scene = build(&mut s, w, h, settled());
            pills_inside(&scene, w, h);
            // The cluster's beads stay on its pill.
            let pill = scene.items.iter().find_map(|i| match i {
                Item::Pill { x, y, w, h, .. } => Some((*x, *y, *w, *h)),
                _ => None,
            });
            for (a, t) in &scene.targets {
                if let (Target::Carried(_), Some((px, _, pw, _))) = (t, pill) {
                    let (cx, _) = centre(a);
                    assert!((cx - px).abs() <= pw / 2.0, "{w}x{h}");
                }
            }
        }
    }

    // ---- F3: the picker ----

    fn picker(home: &std::path::Path, kind: Kind, name: &str) -> State {
        let pick = crate::portal::pick::Pick {
            kind,
            title: "Save Image".into(),
            name: name.into(),
            ..Default::default()
        };
        let mut s = State::picker(
            pick,
            home.to_path_buf(),
            Seen::default(),
            crate::model::trash::Trash::new(home.join(".local/share/Trash")),
            crate::model::mime::MimeDb::default(),
        );
        s.media = home.join("no-media");
        s
    }

    #[test]
    fn hidden_things_have_a_visible_toggle() {
        let d = home();
        for (w, h) in [(W, H), (420.0, 380.0)] {
            let mut s = state(d.path());
            let scene = build(&mut s, w, h, settled());
            let t = targets_of(&scene, |t| *t == Target::Hidden);
            assert_eq!(t.len(), 1, "{w}x{h}");
            let (x, y) = centre(&t[0].0);
            assert!(inside_frame(w, h, x, y));
            assert_eq!(hit(&scene, x, y), Target::Hidden);
            assert!(labels(&scene).contains(&"Show hidden".to_string()));
            s.show_hidden = true;
            assert!(labels(&build(&mut s, w, h, settled())).contains(&"Hide hidden".to_string()));
        }
        // In the picker too.
        let mut s = picker(d.path(), Kind::Save, "a");
        let scene = build(&mut s, W, H, settled());
        assert_eq!(targets_of(&scene, |t| *t == Target::Hidden).len(), 1);
    }

    #[test]
    fn the_path_field_has_a_hint() {
        let d = home();
        let mut s = state(d.path());
        s.on_action(Action::GoTo, settled());
        let scene = build(&mut s, W, H, settled());
        assert!(labels(&scene).contains(&"Type a path".to_string()));
    }

    fn labels(scene: &Scene) -> Vec<String> {
        scene
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Label { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn picker_pill_inside_oval_with_controls() {
        let d = home();
        for (w, h) in [(W, H), (420.0, 380.0), (260.0, 200.0)] {
            for kind in [Kind::Open, Kind::Folder, Kind::Save, Kind::SaveFiles] {
                let mut s = picker(d.path(), kind, "picture.png");
                let scene = build(&mut s, w, h, settled());
                pills_inside(&scene, w, h);
                let controls = targets_of(&scene, |t| matches!(t, Target::Control(_)));
                assert_eq!(
                    controls.len(),
                    2,
                    "{kind:?} {w}x{h}: Cancel and Choose/Save"
                );
                for (a, t) in &controls {
                    let (x, y) = centre(a);
                    assert!(inside_frame(w, h, x, y), "{t:?} {w}x{h}");
                    assert_eq!(hit(&scene, x, y), *t);
                }
            }
        }
        let mut s = picker(d.path(), Kind::Save, "picture.png");
        let l = labels(&build(&mut s, W, H, settled()));
        assert!(l.contains(&"picture.png|".to_string()), "{l:?}");
        assert!(l.contains(&"Save".to_string()) && l.contains(&"Cancel".to_string()));
        assert!(
            l.contains(&"Save Image".to_string()),
            "the app's title shows"
        );
        let mut s = picker(d.path(), Kind::Open, "");
        let l = labels(&build(&mut s, W, H, settled()));
        assert!(l.contains(&"Pick a file".to_string()) && l.contains(&"Choose".to_string()));
    }

    #[test]
    fn filter_control_only_with_a_choice_of_filters() {
        use crate::model::mime::{Filter, Rule};
        let d = home();
        let mut s = picker(d.path(), Kind::Open, "");
        let f = |n: &str| Filter {
            name: n.into(),
            rules: vec![Rule::Glob("*".into())],
        };
        let p = s.picker.as_mut().unwrap();
        p.pick.filters = vec![f("Images"), f("All")];
        p.filter = Some(0);
        let scene = build(&mut s, W, H, settled());
        assert_eq!(
            targets_of(&scene, |t| *t == Target::Control(Control::Filter)).len(),
            1
        );
        assert!(labels(&scene).contains(&"Show: Images".to_string()));
        s.picker.as_mut().unwrap().pick.filters.pop();
        let scene = build(&mut s, W, H, settled());
        assert!(targets_of(&scene, |t| *t == Target::Control(Control::Filter)).is_empty());
    }

    #[test]
    fn overwrite_question_is_modal() {
        let d = home();
        let mut s = picker(d.path(), Kind::Save, "todo.txt");
        // No Downloads here: Save opens at Home, where todo.txt is.
        s.on_action(Action::Confirm, settled());
        assert!(s.picker.as_ref().unwrap().overwrite.is_some());
        let scene = build(&mut s, W, H, settled());
        pills_inside(&scene, W, H);
        assert!(labels(&scene).contains(&"“todo.txt” is already there".to_string()));
        let answers = targets_of(&scene, |t| {
            matches!(t, Target::Control(Control::Replace | Control::Keep))
        });
        assert_eq!(answers.len(), 2);
        // Nothing else takes clicks.
        assert!(
            scene
                .targets
                .iter()
                .all(|(_, t)| matches!(t, Target::Block | Target::Control(_)))
        );
        assert_eq!(
            targets_of(&scene, |t| *t == Target::Control(Control::Accept)).len(),
            0
        );
    }

    #[test]
    fn no_put_in_or_cluster_in_picker() {
        let d = home();
        let mut s = picker(d.path(), Kind::Folder, "");
        s.on_action(Action::Up, settled());
        s.zoom = None;
        let i = folder_named(&mut s, "Documents");
        s.on_action(Action::PickFolder(i), settled());
        assert_eq!(s.selection.len(), 1);
        let scene = build(&mut s, W, H, settled());
        assert!(
            targets_of(&scene, |t| matches!(
                t,
                Target::PutIn(_) | Target::Carried(_) | Target::Menu(_)
            ))
            .is_empty()
        );
        assert!(!scene.items.iter().any(|i| matches!(i, Item::Spot { .. })));
        assert!(labels(&scene).contains(&"Documents".to_string()));
        // It is drawn picked.
        assert!(
            scene
                .items
                .iter()
                .any(|i| matches!(i, Item::Drop { selected: true, .. }))
        );
    }

    fn an_app(name: &str) -> crate::model::apps::App {
        crate::model::apps::App {
            id: format!("{name}.desktop"),
            name: name.into(),
            exec: name.into(),
            icon: None,
            file: format!("/usr/share/applications/{name}.desktop").into(),
            born: SystemTime::UNIX_EPOCH,
            terminal: false,
            flatpak: None,
            mime: vec![],
        }
    }

    fn menus(scene: &Scene) -> Vec<Menu> {
        scene
            .targets
            .iter()
            .filter_map(|(_, t)| match t {
                Target::Menu(m) => Some(*m),
                _ => None,
            })
            .collect()
    }

    fn texts(scene: &Scene) -> Vec<String> {
        scene
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Label { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    fn into_apps(s: &mut State) {
        let i = folder_named(s, "Applications");
        s.on_action(Action::Enter(i), SystemTime::now());
    }

    #[test]
    fn menu_offers_install_uninstall_or_system() {
        let d = home();
        fs::write(d.path().join("Krita.AppImage"), "x").unwrap();
        let mut s = state(d.path());
        s.apps = vec![an_app("Firefox"), an_app("tree")];
        s.ledger.add(crate::model::install::Record {
            tid: "1765100000".into(),
            kind: crate::model::install::Kind::Rpm,
            key: "tree".into(),
            desktops: vec!["tree.desktop".into()],
            from: Default::default(),
        });
        let k = s
            .contents(settled())
            .files
            .iter()
            .position(|f| f.name == "Krita.AppImage")
            .unwrap();
        s.on_action(Action::PickFile(k), settled());
        let m = menus(&build(&mut s, W, H, settled()));
        assert_eq!(m[0], Menu::Install);
        assert!(m.contains(&Menu::Trash) && !m.contains(&Menu::Uninstall));
        s.on_action(Action::LetGo, settled());
        into_apps(&mut s);
        s.on_action(Action::PickFile(0), settled());
        let m = menus(&build(&mut s, W, H, settled()));
        assert_eq!(m, [Menu::System, Menu::LetGo], "Firefox");
        s.on_action(Action::LetGo, settled());
        s.on_action(Action::PickFile(1), settled());
        let scene = build(&mut s, W, H, settled());
        assert_eq!(menus(&scene), [Menu::Uninstall, Menu::LetGo], "tree");
        assert!(texts(&scene).iter().any(|t| t == "Uninstall"));
    }

    #[test]
    fn dim_installer_beads_and_progress_on_the_bead() {
        let d = home();
        fs::create_dir_all(d.path().join("Applications")).unwrap();
        fs::write(d.path().join("Applications/Tool.AppImage"), "x").unwrap();
        let mut s = state(d.path());
        s.apps = vec![an_app("Firefox")];
        into_apps(&mut s);
        let scene = build(&mut s, W, H, settled());
        let alphas: Vec<f32> = scene
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Bead { alpha, .. } => Some(*alpha),
                _ => None,
            })
            .collect();
        assert_eq!(alphas.len(), 2);
        assert!(alphas[0] > 0.9, "the app: {alphas:?}");
        assert!(alphas[1] < 0.5, "the installer: {alphas:?}");
        // Installing it: its bead says how far.
        s.on_action(Action::Open(1), settled());
        assert!(texts(&build(&mut s, W, H, settled())).contains(&"Installing…".to_string()));
        s.on_report(crate::worker::Report::AppProgress(0.4), settled());
        let t = texts(&build(&mut s, W, H, settled()));
        assert!(t.contains(&"Installing 40%".to_string()), "{t:?}");
    }

    #[test]
    fn install_questions_are_modal_and_inside_oval() {
        let d = home();
        let mut s = state(d.path());
        s.question = Some(crate::state::Question::RemoveInstallers {
            installer: d.path().join("x.rpm"),
        });
        for (w, h) in [(W, H), (420.0, 300.0)] {
            let scene = build(&mut s, w, h, settled());
            let replies = targets_of(&scene, |t| matches!(t, Target::Reply(_)));
            assert_eq!(replies.len(), 2);
            for (a, t) in &replies {
                let (x, y) = centre(a);
                assert!(inside_frame(w, h, x, y));
                assert_eq!(hit(&scene, x, y), *t);
            }
            // Nothing else can be clicked meanwhile.
            assert_eq!(hit(&scene, 5.0, 5.0), Target::Block);
            assert!(
                texts(&scene)
                    .iter()
                    .any(|t| t.starts_with("Installed. Throw installers away"))
            );
        }
    }

    #[test]
    fn open_with_is_modal_and_inside_oval() {
        let d = home();
        let mut s = state(d.path());
        s.apps = (0..12).map(|i| an_app(&format!("App {i:02}"))).collect();
        s.open_with = Some(crate::state::OpenWith {
            path: d.path().join("a.png"),
            name: "a.png".into(),
            mime: Some("image/png".into()),
            suited: vec!["App 03.desktop".into(), "App 01.desktop".into()],
            all: false,
            first: 0,
            make_default: false,
            default: Some("App 03.desktop".into()),
        });
        for (w, h) in [(W, H), (420.0, 300.0)] {
            let scene = build(&mut s, w, h, settled());
            pills_inside(&scene, w, h);
            let apps = targets_of(&scene, |t| matches!(t, Target::With(With::App(_))));
            assert_eq!(
                apps.iter().map(|(_, t)| *t).collect::<Vec<_>>(),
                [Target::With(With::App(3)), Target::With(With::App(1))]
            );
            for (a, t) in targets_of(&scene, |t| matches!(t, Target::With(_))) {
                let (x, y) = centre(&a);
                assert!(inside_frame(w, h, x, y));
                assert_eq!(hit(&scene, x, y), t);
            }
            assert_eq!(
                targets_of(&scene, |t| *t == Target::With(With::Default)).len(),
                1
            );
            assert_eq!(
                targets_of(&scene, |t| *t == Target::With(With::All)).len(),
                1
            );
            assert!(texts(&scene).iter().any(|t| t == "App 03 · default"));
            assert_eq!(hit(&scene, 5.0, 5.0), Target::Dismiss);
        }
        // Every app: more than fit, so "More" pages on.
        s.open_with.as_mut().unwrap().all = true;
        let scene = build(&mut s, 420.0, 300.0, settled());
        pills_inside(&scene, 420.0, 300.0);
        let shown = targets_of(&scene, |t| matches!(t, Target::With(With::App(_)))).len();
        assert!((1..12).contains(&shown), "{shown}");
        assert_eq!(
            targets_of(&scene, |t| *t == Target::With(With::More(shown))).len(),
            1
        );
    }

    #[test]
    fn menu_offers_open_with_for_one_file() {
        let d = home();
        let mut s = state(d.path());
        let i = s
            .contents(settled())
            .files
            .iter()
            .position(|f| f.name == "todo.txt")
            .unwrap();
        s.on_action(Action::PickFile(i), settled());
        let scene = build(&mut s, W, H, settled());
        assert!(menus(&scene).contains(&Menu::OpenWith));
    }

    #[test]
    fn search_pill_lights_matches_inside_oval() {
        let d = home();
        fs::create_dir_all(d.path().join("Music")).unwrap();
        let mut s = state(d.path());
        s.on_action(Action::Type("doc".into()), settled());
        for (w, h) in [(W, H), (420.0, 300.0)] {
            let scene = build(&mut s, w, h, settled());
            pills_inside(&scene, w, h);
            assert!(
                texts(&scene).iter().any(|t| t == "doc|"),
                "{:?}",
                texts(&scene)
            );
            let hits = targets_of(&scene, |t| matches!(t, Target::Hit(_)));
            assert_eq!(hits.len(), 1);
            let (x, y) = centre(&hits[0].0);
            assert!(inside_frame(w, h, x, y));
            assert_eq!(hit(&scene, x, y), Target::Hit(0));
            assert!(texts(&scene).iter().any(|t| t.contains("Documents · Home")));
            // Documents lit, Music dimmed.
            let drops: Vec<(f32, f32)> = scene
                .items
                .iter()
                .filter_map(|i| match i {
                    Item::Drop { glow, alpha, .. } => Some((*glow, *alpha)),
                    _ => None,
                })
                .collect();
            assert!(drops.iter().any(|&(g, a)| g == 1.0 && a == 1.0));
            assert!(drops.iter().any(|&(_, a)| a < 0.5));
            // Drops can still be clicked meanwhile.
            assert!(!targets_of(&scene, |t| matches!(t, Target::Folder(_))).is_empty());
        }
    }

    #[test]
    fn found_bead_is_lit() {
        let d = home();
        let mut s = state(d.path());
        s.found = Some(d.path().join("todo.txt"));
        let scene = build(&mut s, W, H, settled());
        assert!(
            scene
                .items
                .iter()
                .any(|i| matches!(i, Item::Bead { glow, .. } if *glow == 1.0))
        );
    }

    #[test]
    fn found_file_is_scrolled_into_view() {
        let d = tempfile::tempdir().unwrap();
        for i in 0..300 {
            fs::write(d.path().join(format!("f{i:03}.txt")), "").unwrap();
        }
        let mut s = state(d.path());
        s.found = Some(d.path().join("f299.txt"));
        s.seek_found = true;
        let scene = build(&mut s, W, H, settled());
        let j = s
            .contents(settled())
            .files
            .iter()
            .position(|f| f.name == "f299.txt")
            .unwrap();
        let spot = targets_of(&scene, |t| *t == Target::File(j));
        assert_eq!(spot.len(), 1, "scrolled to it");
        let (x, y) = centre(&spot[0].0);
        assert_eq!(hit(&scene, x, y), Target::File(j));
        assert!(!s.seek_found, "only once");
    }

    #[test]
    fn peek_shows_picture_or_lines_inside_oval() {
        use crate::model::peek::{Peek, Picture};
        let d = home();
        let mut s = state(d.path());
        let pic = std::sync::Arc::new(Picture {
            id: 7,
            width: 400,
            height: 100,
            rgba: vec![0; 400 * 100 * 4],
        });
        s.peek = Some(crate::state::PeekView {
            path: d.path().join("todo.txt"),
            name: "todo.txt".into(),
            content: None,
            line: 0,
        });
        for (w, h) in [(W, H), (420.0, 300.0)] {
            let scene = build(&mut s, w, h, settled());
            pills_inside(&scene, w, h);
            assert!(texts(&scene).iter().any(|t| t == "Looking…"));
            assert_eq!(
                hit(&scene, w / 2.0, h / 2.0),
                Target::Dismiss,
                "a click closes it"
            );
        }
        s.peek.as_mut().unwrap().content = Some(Peek::Picture(pic.clone()));
        for (w, h) in [(W, H), (420.0, 300.0)] {
            let scene = build(&mut s, w, h, settled());
            pills_inside(&scene, w, h);
            let shown: Vec<_> = scene
                .items
                .iter()
                .filter_map(|i| match i {
                    Item::Picture {
                        x,
                        y,
                        w: pw,
                        h: ph,
                        pic: p,
                        ..
                    } => Some((*x, *y, *pw, *ph, p.id)),
                    _ => None,
                })
                .collect();
            assert_eq!(shown.len(), 1);
            let (x, y, pw, ph, id) = shown[0];
            assert_eq!(id, 7);
            assert!((pw / ph - 4.0).abs() < 0.01, "keeps its shape");
            for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                assert!(inside_frame(w, h, x + sx * pw / 2.0, y + sy * ph / 2.0));
            }
        }
        s.peek.as_mut().unwrap().content = Some(Peek::Text {
            lines: (0..200).map(|n| format!("line {n}")).collect(),
            cut: true,
        });
        s.peek.as_mut().unwrap().line = 10;
        let scene = build(&mut s, W, H, settled());
        let lines: Vec<(f32, String)> = scene
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Line { x, text, .. } => Some((*x, text.clone())),
                _ => None,
            })
            .collect();
        assert!(lines.len() > 5 && lines.len() < 200);
        assert_eq!(lines[0].1, "line 10");
        assert!(lines.iter().all(|l| l.0 == lines[0].0), "left-aligned");
        for i in &scene.items {
            if let Item::Line { x, y, .. } = i {
                assert!(inside_frame(W, H, *x, *y));
            }
        }
        s.peek.as_mut().unwrap().content = Some(Peek::Nothing("Can't".into()));
        let scene = build(&mut s, W, H, settled());
        assert!(texts(&scene).iter().any(|t| t == "Can't"));
        assert!(texts(&scene).iter().any(|t| t == "todo.txt"));
    }

    #[test]
    fn menu_offers_peek_for_one_file() {
        let d = home();
        let mut s = state(d.path());
        let i = s
            .contents(settled())
            .files
            .iter()
            .position(|f| f.name == "todo.txt")
            .unwrap();
        s.on_action(Action::PickFile(i), settled());
        let scene = build(&mut s, W, H, settled());
        assert!(menus(&scene).contains(&Menu::Peek));
    }
}
