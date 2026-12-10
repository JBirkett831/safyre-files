# Safyre Files F1 (Look around) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A Wayland app, `safyre-files`, that shows Home as drops and beads, zooms into folders with rings around you, glows new things for three days, and has working Recent and Applications drops.

**Architecture:** Pure model (`src/model/`: listing, glow, seen store, rings, layout, recent, apps) with unit tests; a pure scene (`src/scene.rs`) that turns state + window size into draw items and hit targets; a thin GL layer (`src/render/`) on winit + glutin + glow drawing SDF quads and fontdue text; `src/app.rs` wires input to state.

**Tech Stack:** Rust 2024, winit 0.30, glutin 0.32, glutin-winit 0.5, glow, fontdue 0.9, resvg (SVG icons), png, tempfile + filetime (tests).

**Spec:** /home/safyre/safyre-os/docs/superpowers/specs/2026-12-07-safyre-files-design.md (§4, §6 listing+launch, §7, §10, §11 F1, §12)

## Global Constraints

- Strictly black, white and grey. Font: Inter at `/usr/share/fonts/rsms-inter-fonts/Inter-Regular.ttf`, else `fc-match sans`.
- Glow: 1.0 for age < 24 h, 0.67 for < 48 h, 0.33 for < 72 h, 0 after; 0 once opened or moved through Safyre Files after it arrived. Folder glow-through = 0.5 × max glow inside (descendants, depth ≤ 3).
- Arrival = `statx` birth time (`Metadata::created()`), else ctime.
- Rings: at most 4 nearest shown; further ones merge into one outer ring labelled "Home › A › …".
- Recent: last 3 days, ≤ 40 items, newest first; skip dot dirs and `target`, `node_modules`, `.git`, `__pycache__`, `build`, `.cache`; project markers `.git`, `Cargo.toml`, `package.json`, `pyproject.toml`, `go.mod`, `*.sln`, `CMakeLists.txt`; opens in < 300 ms on the owner's Home.
- Clicks: click drop = zoom in; click drop's name = toggle select (F2 — in F1 a no-op); click bead = toggle select (F2 — F1 no-op); double-click bead / Enter = open.
- Everything stays inside the window's inscribed oval.
- `unsafe_code` denied crate-wide; allowed only in `src/render/` for GL/EGL calls (`glow::Context::from_loader_function`, shader calls), each with a `// SAFETY:` line.
- Commit gate: `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test` (one run, check status). Commit messages end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.
- Hidden (dot) entries hidden; Ctrl+H toggles.

## Review Focus

- **Unreadable / vanishing entries** (permission denied folder, broken symlink, file deleted between list and draw): listing skips or shows them without panicking; zooming into an unreadable folder shows an empty drop with "Can't open this folder". Test in Task 1.
- **Huge folders** (500 files, e.g. `~/Downloads` over years): layout stays inside the oval, scrolls, no overlap, < 5 ms layout. Test in Task 3.
- **Weird names** (very long names, emoji, newlines, non-UTF-8 bytes): labels truncate with "…" to the item width; non-UTF-8 shown lossily, path kept as `OsString`. Test in Tasks 1 and 4 (`truncate_label`).
- **Recent on a big Home** (Claude's `~/.cargo`, huge `target/` trees): skip rules keep the scan under budget; a symlink loop does not hang. Test in Task 4.
- **Broken .desktop files** (missing Exec, bad encoding, `NoDisplay=true`, `Hidden=true`, duplicates in user and system dirs): skipped or user wins. Test in Task 5.

---

## File Structure

```
Cargo.toml
safyre-files.desktop            # launcher entry (Name=Files)
src/main.rs                     # args: [PATH]; runs app::run
src/lib.rs                      # #![deny(unsafe_code)], mod list
src/model/mod.rs
src/model/tree.rs               # Entry, list_dir, truncate_label
src/model/glow.rs               # glow(), folder_glow()
src/model/seen.rs               # Seen store (opened/moved times)
src/model/place.rs              # Place, Location (the ring stack), visible_rings()
src/model/layout.rs             # layout() of drops + beads inside an oval
src/model/recent.rs             # scan()
src/model/apps.rs               # App, load_apps(), exec_command()
src/scene.rs                    # build(state, size) -> Scene { items, targets }; hit()
src/state.rs                    # State: location, scroll, hidden, zoom anim; on_click/on_key
src/render/mod.rs               # Renderer: GL program, quads, draw(scene)
src/render/text.rs              # fontdue text -> textures (cache)
src/render/icons.rs             # app icons (png/svg) -> grey textures (cache)
src/render/shaders/quad.vert
src/render/shaders/shape.frag   # drop / bead / ring / glow / text / icon by `kind`
src/app.rs                      # winit ApplicationHandler, GL setup, event loop
tests/                          # (unit tests live in modules; fixtures via tempfile)
```

---

### Task 1: Repo, listing and glow

**Files:** Create `Cargo.toml`, `src/main.rs`, `src/lib.rs`, `src/model/{mod,tree,glow}.rs`, `.gitignore` (`/target`), `LICENSE` (MIT, "Safyre OS contributors").

**Interfaces:**
- Produces:
  - `pub enum Kind { Folder, File }`
  - `pub struct Entry { pub name: String /* lossy */, pub path: PathBuf, pub kind: Kind, pub born: SystemTime }`
  - `pub fn list_dir(dir: &Path, show_hidden: bool) -> io::Result<Vec<Entry>>` — folders first, then files; each group sorted case-insensitively; unreadable entries skipped; symlinks followed for kind, broken ones listed as File.
  - `pub fn truncate_label(name: &str, max_chars: usize) -> String` — keeps start, ends with "…" when cut; newlines become spaces.
  - `pub fn glow(born: SystemTime, seen: Option<SystemTime>, now: SystemTime) -> f32`
  - `pub fn folder_glow(dir: &Path, seen: &Seen, now: SystemTime) -> f32` (uses Task 2's `Seen`; implement in Task 2)

- [ ] **Step 1: tests** in `tree.rs`: `lists_folders_first_sorted` (make `b/`, `A/`, `z.txt`, `c.txt` → `["A","b","c.txt","z.txt"]`), `hides_dot_entries_unless_asked`, `unreadable_dir_is_an_error_not_a_panic` (chmod 000; skip if running as root), `broken_symlink_listed_as_file`, `truncate_label_cuts_with_ellipsis` (`("abcdefghij",5)` → `"abcd…"`, `("a\nb",9)` → `"a b"`). In `glow.rs`: `full_then_steps_then_gone` (age 1 h → 1.0, 30 h → 0.67, 50 h → 0.33, 73 h → 0.0), `seen_after_birth_ends_glow`, `seen_before_birth_ignored` (file replaced later still glows), `future_birth_counts_as_new` (clock skew → 1.0).
- [ ] **Step 2:** `cargo test` → fails to compile.
- [ ] **Step 3:** implement. `born` = `metadata.created()` else `UNIX_EPOCH + ctime` (`MetadataExt::ctime`).
- [ ] **Step 4:** `cargo test` → pass.
- [ ] **Step 5:** gate, commit `feat: list folders and work out glow`.

### Task 2: Seen store, places and rings

**Files:** Create `src/model/{seen,place}.rs`; finish `folder_glow` in `glow.rs`.

**Interfaces:**
- Produces:
  - `pub struct Seen` — `Seen::load(path: &Path) -> Seen` (missing/corrupt file → empty), `fn mark(&mut self, p: &Path, when: SystemTime)`, `fn get(&self, p: &Path) -> Option<SystemTime>`, `fn save(&self) -> io::Result<()>` (atomic: write tmp + rename). Default path `$XDG_STATE_HOME/safyre-files/seen.tsv` (`~/.local/state/...`); format `unix_secs\tpath` per line; entries older than 7 days dropped on save.
  - `pub enum Place { Home, Folder(PathBuf), Recent, Applications }`
  - `pub struct Location { stack: Vec<Place> }` — `Location::home()`, `fn enter(&mut self, p: Place)`, `fn back_to(&mut self, depth: usize)`, `fn up(&mut self) -> bool` (false at Home), `fn current(&self) -> &Place`, `fn names(&self) -> Vec<String>` ("Home", folder file names, "Recent", "Applications").
  - `pub enum Ring { Single { depth: usize, name: String }, Merged { depths: Vec<usize>, label: String } }`
  - `pub fn visible_rings(names: &[String]) -> Vec<Ring>` — one ring per ancestor (excludes current, `names.last()`); if > 4 ancestors, the outermost ones merge into one `Merged` ring first in the list, label `"Home › A › …"` (first two names then "…").
  - `folder_glow(dir, seen, now)`: max `glow` of entries up to depth 3 (skip dot dirs and Recent skip-list), × 0.5; stop early at 1.0; cap 2000 entries visited.

- [ ] **Step 1: tests:** `seen_roundtrip`, `corrupt_seen_file_is_empty`, `old_seen_entries_dropped_on_save`; `rings_none_at_home`, `rings_one_per_ancestor` (["Home","Documents","School"] → Single 0 "Home", Single 1 "Documents"), `rings_merge_beyond_four` (7 names → `[Merged{depths:[0,1],label:"Home › A › …"}, Single 2, Single 3, Single 4, Single 5]`), `back_to_and_up`; `folder_glow_half_of_newest_inside` (new file at depth 2 → 0.5), `folder_glow_zero_when_seen`.
- [ ] **Step 2:** run, fails. **Step 3:** implement. **Step 4:** pass.
- [ ] **Step 5:** gate, commit `feat: remember what was opened; rings around you`.

### Task 3: Layout inside the oval

**Files:** Create `src/model/layout.rs`.

**Interfaces:**
- Produces:
  - `pub struct Oval { pub cx: f32, pub cy: f32, pub rx: f32, pub ry: f32 }` (logical px)
  - `pub enum Slot { Drop, Bead }`
  - `pub struct Placed { pub index: usize, pub slot: Slot, pub x: f32, pub y: f32, pub w: f32, pub h: f32 }` (centre + size)
  - `pub struct Layout { pub items: Vec<Placed>, pub content_height: f32 }`
  - `pub fn layout(folders: usize, files: usize, area: Oval, scroll: f32) -> Layout`

Rules: drops first in rows of up to `cols = clamp(floor(2*rx / 150), 1, 6)`, size `w = min(150, 2*rx/cols) - 16`, `h = 0.82*w`; beads after the drops in rows, 22 px bead + label cell 96×44; rows are centred; each row's usable width is the oval's chord at that row's y (so rows near the top/bottom hold fewer items); content scrolls vertically by `scroll` (clamped by the caller to `0..=content_height - 2*ry*0.8`); items whose box leaves the oval are left out of `items` (not drawn, not hittable).

- [ ] **Step 1: tests:** `few_items_centred` (2 folders, 0 files in 800×500 oval: both y equal, symmetric about cx), `all_inside_oval` (property over folders 0..20 × files 0..60: every placed box's corners satisfy `((x-cx)/rx)²+((y-cy)/ry)² <= 1`), `no_overlaps` (same sweep, boxes pairwise disjoint), `huge_folder_scrolls` (0 folders, 500 files: `content_height > 2*ry`, scroll 300 shows a different first index than scroll 0), `huge_folder_is_fast` (500 files layout < 5 ms in release; `#[ignore]` in debug if needed — use `cfg!(debug_assertions)` to relax to 50 ms).
- [ ] **Step 2:** fails. **Step 3:** implement. **Step 4:** pass.
- [ ] **Step 5:** gate, commit `feat: lay out drops and beads inside the oval`.

### Task 4: Recent

**Files:** Create `src/model/recent.rs`.

**Interfaces:**
- Produces:
  - `pub struct RecentItem { pub path: PathBuf, pub kind: Kind, pub when: SystemTime, pub trail: String /* "Home › meniscus" */ }`
  - `pub fn scan(home: &Path, now: SystemTime) -> Vec<RecentItem>`

Rules (spec §7): walk Home (no symlink following, max depth 8, skip dot dirs + skip-list). A folder whose birth is within 3 days of `now` is a **new folder**; report only the outermost new folder on each branch (don't descend into it for more new folders, but its files don't produce separate items). A changed file (mtime within 3 days) that isn't inside a reported new folder rolls up to its nearest ancestor containing a project marker, else to the top-level folder under Home; a file directly in Home, or under Downloads/Desktop/Documents with no project above it, reports itself. Merge by path keeping the newest `when`. Sort newest first, take 40. `trail` = "Home › " + components joined by " › ".

Birth times can't be set in tests, so `scan` calls `pub(crate) fn scan_with(home: &Path, now: SystemTime, times: &dyn Times) -> Vec<RecentItem>` with `pub(crate) trait Times { fn born(&self, p: &Path) -> SystemTime; fn modified(&self, p: &Path) -> SystemTime; }`; the real impl reads metadata, the test impl is a `HashMap<PathBuf, (SystemTime, SystemTime)>` defaulting to "10 days ago".

- [ ] **Step 1: tests:** `new_folder_shows_as_itself` (`projects/` old, `projects/new-game/` born 1 h ago → one item `projects/new-game`), `only_outermost_new_folder`, `edits_roll_up_to_project` (`meniscus/Cargo.toml` + edited `meniscus/src/a.rs`,`b.rs` → one item `meniscus`), `edits_without_project_roll_up_to_top_folder`, `loose_download_shows_itself` (`Downloads/x.pdf`), `skips_target_and_dot_dirs`, `old_things_left_out`, `caps_at_40_newest_first`, `symlink_loop_terminates` (`a/loop -> ..`), `trail_reads_home_arrows`.
- [ ] **Step 2:** fails. **Step 3:** implement. **Step 4:** pass. **Step 5:** on the real Home, `cargo test --release -- --ignored recent_real_home_under_300ms` (an `#[ignore]` test timing `scan(dirs home)`) passes; note the time in Progress notes.
- [ ] **Step 6:** gate, commit `feat: Recent finds what changed lately`.

### Task 5: Applications

**Files:** Create `src/model/apps.rs`.

**Interfaces:**
- Produces:
  - `pub struct App { pub id: String /* desktop file id */, pub name: String, pub exec: String, pub icon: Option<String>, pub born: SystemTime }`
  - `pub fn load_apps(dirs: &[PathBuf]) -> Vec<App>` — dirs in priority order (first wins on duplicate id); sorted by name, case-insensitive.
  - `pub fn app_dirs() -> Vec<PathBuf>` — `$XDG_DATA_HOME/applications`, `~/.local/share/flatpak/exports/share/applications`, then each `$XDG_DATA_DIRS` entry + `/applications` (default `/usr/local/share:/usr/share`), plus `/var/lib/flatpak/exports/share/applications` if not already present.
  - `pub fn exec_command(exec: &str) -> Option<(String, Vec<String>)>` — split with quoting per the Desktop Entry spec, drop `%f %F %u %U %i %c %k`, `%%` → `%`; `None` if empty.
  - `pub fn find_icon(name: &str) -> Option<PathBuf>` — absolute path as-is; else search `~/.local/share/icons`, `/usr/share/icons/hicolor/{scalable,256x256,128x128,96x96,64x64,48x48}/apps/<name>.{svg,png}` (plus flatpak exports' `share/icons`), then `/usr/share/pixmaps/<name>.{png,svg}`.

Skipped: `NoDisplay=true`, `Hidden=true`, `Type` ≠ `Application`, no `Exec`, invalid UTF-8 file, `OnlyShowIn` not containing `meniscus` when present, `NotShowIn` containing it. `Name` from `[Desktop Entry]` only (ignore other groups / localised keys). `born` = the .desktop file's birth time (so new apps glow).

- [ ] **Step 1: tests:** `parses_name_exec_icon`, `skips_nodisplay_hidden_and_non_apps`, `user_dir_wins_duplicate_id`, `ignores_action_groups`, `exec_strips_field_codes` (`"firefox %u"` → `("firefox",[])`; `"sh -c \"echo %%\""` → `("sh",["-c","echo %"])`), `invalid_utf8_skipped`, `only_show_in_other_desktop_skipped`.
- [ ] **Step 2:** fails. **Step 3:** implement. **Step 4:** pass.
- [ ] **Step 5:** gate, commit `feat: list every app on the computer`.

### Task 6: State and scene

**Files:** Create `src/state.rs`, `src/scene.rs`.

**Interfaces:**
- Consumes: Tasks 1–5.
- Produces:
  - `pub struct State { pub location: Location, pub show_hidden: bool, pub scroll: f32, pub zoom: Option<Zoom>, pub seen: Seen, ... }` with
    - `State::new(start: Option<PathBuf>, home: PathBuf, seen: Seen) -> State`
    - `fn contents(&mut self, now: SystemTime) -> &Contents` — cached listing of the current place: `Contents { folders: Vec<Shown>, files: Vec<Shown>, error: Option<String> }`, `Shown { name, path: Option<PathBuf>, glow: f32, peek: Vec<String> /* first 4 child names, folders only */, app: Option<usize> /* index into apps */ }`. Home = 3 special drops (Recent, Downloads, Applications) first, then Home's folders/files (Downloads not repeated). Recent = its items (folders as drops, files as beads) with `trail` as peek line. Applications = apps as beads. Unreadable folder → empty + error `"Can't open this folder"`.
    - `fn on_action(&mut self, a: Action, now: SystemTime) -> Effect` where `pub enum Action { Enter(usize /*folder index*/), Ring(usize /*depth*/), Up, Open(usize /*file index*/), Scroll(f32), ToggleHidden }`, `pub enum Effect { None, Redraw, Spawn(String, Vec<String>) }`. `Open` on a file → mark seen + `Spawn("xdg-open",[path])`; on an app → mark seen (its .desktop path) + `Spawn(exec_command)`. `Enter` starts `Zoom { inward: true, started: now }`, `Ring`/`Up` `inward: false`; zoom lasts 420 ms.
  - `pub enum Item { Drop{x,y,w,h,glow,selected:bool}, Bead{x,y,r,glow,icon:Option<String>}, Ring{cx,cy,rx,ry,strength}, Label{x,y,text,size,max_w,grey}, Frame{cx,cy,rx,ry} }`
  - `pub enum Target { Folder(usize), File(usize), Ring(usize), Empty }`
  - `pub struct Scene { pub items: Vec<Item>, pub targets: Vec<(Rect, Target)> /* topmost last */ }`
  - `pub fn build(state: &mut State, w: f32, h: f32, now: SystemTime) -> Scene` — oval = window's inscribed oval shrunk 6%; rings from `visible_rings` drawn as concentric ovals stepping 7% (x) / 8% (y) inward each, label at the ring's top; contents laid out by `layout()` in the innermost oval (scaled `max(0.55, 1 - 0.14*depth_shown)`); current folder's name drawn bold at the top of the inner oval; error text centred when set. During a zoom, items scale about the centre (inward: from 0.6→1.0 and fade in; outward: 1.6→1.0).
  - `pub fn hit(scene: &Scene, x: f32, y: f32) -> Target` — last matching rect wins; rings hit only on their band (±8 px of the outline).

- [ ] **Step 1: tests (state):** `home_shows_special_drops_first`, `enter_and_ring_back`, `up_at_home_stays`, `open_file_spawns_xdg_open_and_marks_seen`, `open_app_spawns_its_exec`, `unreadable_folder_shows_error`, `toggle_hidden_relists`. **(scene):** `ring_click_goes_back` (build at depth 2, hit a point on ring 0's band → `Target::Ring(0)`), `drop_click_targets_folder`, `items_stay_inside_frame` (every item's box within the frame oval), `label_truncated_to_width`.
- [ ] **Step 2:** fails. **Step 3:** implement. **Step 4:** pass.
- [ ] **Step 5:** gate, commit `feat: state and scene for looking around`.

### Task 7: Renderer and window

**Files:** Create `src/render/{mod,text,icons}.rs`, `src/render/shaders/{quad.vert,shape.frag}`, `src/app.rs`; modify `src/main.rs`, `src/lib.rs`.

**Interfaces:**
- Consumes: `Scene`, `Item` (Task 6), `State::on_action`, `hit`.
- Produces: `pub fn run(start: Option<PathBuf>) -> anyhow::Result<()>` in `app.rs`.

Renderer: one shader program; each `Item` is a quad with uniforms `kind` (0 drop, 1 bead, 2 ring, 3 glow halo, 4 textured: text/icon, 5 frame), `half`, `px`, `glow`, plus a texture for kind 4. Looks (port from meniscus `water.frag`/`bead.frag`, black/white/grey): drop = white lens with grey rim darkening, top-left specular, faint bottom-right caustic, soft cast shadow; bead = small grey glass sphere with highlight; ring = 1.5 px line at 18 % black; glow = soft grey halo (`0.16 * glow`) around the item, pulsing ±20 % over 2.2 s only when `glow ≥ 0.67`; frame = nothing (the window background is the page white `#f7f7f6`, meniscus clips the oval). Icons: greyscale (`dot(rgb, vec3(0.299,0.587,0.114))`) at 70 % opacity. Text: Inter via fontdue at physical pixel size (scale factor from winit), grey `#555` names / `#111` current folder, cached textures keyed by (text, size, scale), max 512.

App loop: winit `ApplicationHandler`; window title "Files", app_id `safyre-files` (`with_name("safyre-files","")`); redraw on events and continuously while a zoom or a strong glow is animating (else idle); mouse: left click → `hit` → `Enter`/`Ring`/`Open` (double-click within 400 ms on the same File target → `Open`; single click on File does nothing in F1); wheel → `Scroll`; keys: Backspace/Escape → `Up`, Ctrl+H → `ToggleHidden`, Enter → `Open` on the hovered file. `Effect::Spawn` → `std::process::Command::spawn`, child reaped in a thread. `Seen` saved after each change.

- [ ] **Step 1:** build: `cargo build --release` succeeds.
- [ ] **Step 2:** under meniscus offscreen: `~/meniscus/target/release/meniscus --backend offscreen --shot-after 4 --scale 2 --out /tmp/…/f1-home.png -- target/release/safyre-files` → the PNG shows a drop with Recent, Downloads, Applications and Home's folders as lens drops, file beads with names. Look at it; fix anything unreadable.
- [ ] **Step 3:** same with `-- target/release/safyre-files ~/safyre-os/docs` (deep start: rings visible, labels on rings) and a folder with 300 files (generated in the scratchpad).
- [ ] **Step 4:** gate, commit `feat: draw drops, beads and rings; open files and apps`.

### Task 8: Packaging and owner check

**Files:** Create `safyre-files.desktop` (Name=Files, Exec=safyre-files, Icon=system-file-manager, Categories=System;FileManager;), `README.md`. In safyre-os: `packages/safyre-files/{safyre-files.spec,fetch-sources.sh}` modelled on `packages/meniscus/`; add to the Makefile's package list and COPR (new COPR package `safyre-files`, SCM, make_srpm, spec path).

- [ ] **Step 1:** create GitHub repo `JBirkett831/safyre-files` (public, MIT), push.
- [ ] **Step 2:** safyre-os package spec pins the pushed commit; `make srpms OUT=…` builds the SRPM; `make clean` first; check `git status` for untracked files before committing.
- [ ] **Step 3:** commit + push safyre-os; `copr-cli add-package-scm` then `build-package` → succeeded.
- [ ] **Step 4:** Progress notes: what the owner should try (open Files from the half-ring; go into Documents and back out by a ring; spot a fresh download glowing; open Recent; launch an app from Applications).

---

## Later milestones (outline; each gets its own plan)

- **F2 Move:** selection toggle (drop name / bead), carry cluster at the oval's edge with count, "let go of everything" + Esc, placing bubble (One by one / As one drop… / Copy here), "put in" spot on drops while carrying, clash dialog (Replace / Keep both / Skip, for all), cross-filesystem copy with progress, rename (F2 key / menu), Trash drop (freedesktop spec, 30-day purge, restore), new drop, copy path (wl-copy).
- **F3 Picker:** `org.freedesktop.impl.portal.FileChooser` via zbus in `safyre-files --portal`; D-Bus service file; `meniscus-portals.conf` in safyre-session routing FileChooser=safyre (others to wlr/gtk); Open/Choose folder start on Recent; Save starts on Applications for installer types else Downloads.
- **F4 Apps:** Install (AppImage → `~/.local/share/safyre/apps`, `.desktop` + icon; `.flatpakref` → `flatpak install --user`; `.rpm` → `pkexec dnf install` — check/add polkit agent to the session), uninstall rules, app grouping in `~/.config/safyre-files/app-groups.toml`, `~/Applications` installers as dim beads, browsers' "always ask where to save".
- **F5 Extras:** Peek (images, PDF via `pdftoppm`, text), Open with… (mimeapps.list), type-anywhere search.

## Progress notes

Tasks 1–7 done 2026-12-07 overnight (owner asleep, asked for no questions). Task 8: desktop entry + README done; package spec drafted on safyre-os branch `safyre-files-package` (commit pin PLACEHOLDER). Creating the public GitHub repo was blocked by the permission system: owner to approve, then push, pin, COPR.

Ledger (rulings, review, deferred minors):

```
# SDD ledger — plan: /home/safyre/safyre-files/docs/superpowers/plans/2026-12-07-safyre-files-f1-look-around.md
Pre-flight: Task 2 finishes folder_glow declared in Task 1 (ok); Task 6 consumes Tasks 1-5 as declared; Task 7 consumes Scene/hit/on_action (ok). Spec reachable.
Ruling: work on branch f1-look-around in the new repo — owner asleep, main left for merge — cheap if wrong.
Task 1: complete (commits 93d133d..ec9aea6, tests: cargo test → test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s)
Task 2: complete (commits ec9aea6..180b52b, tests: cargo test --lib → test result: ok. 21 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s)
Task 2: Ruling: gate script let a clippy error through (pipe to tail); fixed with pipefail, fix commit 0b5bf4a — none
Task 3: Ruling: items laid out in the oval's inscribed rectangle (rx/√2 × ry/√2), not per-row chords — rows don't reflow while scrolling and everything provably stays inside — costs some empty space at the oval's top/bottom middle
Task 3: complete (commits 180b52b..2ae97fa, tests: cargo test --lib → test result: ok. 28 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s)
Task 4: real-home timing 0 ms / 16 items — but this home is <3 days old, so every top folder is 'new' and not descended; true worst case not yet measured on an aged home
Task 4: complete (commits 2ae97fa..2aa4d11, tests: cargo test --lib → test result: ok. 39 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.00s)
Task 5: Ruling: App gained a 'file' field (its .desktop path) — needed to mark launched apps seen (Task 6) — none
Task 5: complete (commits 2aa4d11..1887577, tests: cargo test --lib → test result: ok. 50 passed; 0 failed; 2 ignored; 0 measured; 0 filtered out; finished in 0.01s)
Task 6: Ruling: State::new takes the app list (apps: Vec<App>) so tests control it; Shown gained `place` (where a folder drop goes) — plan's Shown had no way to express Recent/Applications targets — none
Task 6: Ruling: content oval sized by the rings' inset (RING_STEP 8%/10% per ring) instead of the plan's extra max(0.55,1-0.14*depth) scale — the rings already shrink it; double shrinking wasted space — content slightly larger than the mockup
Task 6: Ruling: entering a folder marks it seen (ends its own glow) — spec: opening ends the glow; entering is opening a folder — a new folder stops glowing once visited
Task 6: Ruling: empty folder shows "Nothing here" — an empty oval looked broken — none
Task 6: complete (commits 1887577..cc424c3, tests: cargo test --lib → test result: ok. 71 passed; 0 failed; 2 ignored; 0 measured; 0 filtered out; finished in 0.00s)
Task 7: Ruling: drops shrink in 15 px steps (150 → 90) to fit before scrolling, plus a "Scroll for more" hint — first live shot showed 8 of 15 Home folders with no sign of the rest — none
Task 7: Ruling: GL/EGL unsafe lives in src/render/ (mod.rs module-wide allow, gpu.rs two scoped allows) — per Global Constraints — none
Task 7: verified offscreen in meniscus at scale 2: Home (15 drops + 3 beads, peeks, Recent/Downloads/Applications) and ~/safyre-os/docs/superpowers/specs (4 named rings). Clicks/zoom/open NOT verifiable offscreen — owner check.
Task 7: complete (commits cc424c3..bf23294, tests: cargo test --lib → test result: ok. 78 passed; 0 failed; 2 ignored; 0 measured; 0 filtered out; finished in 0.13s)
Final review: fresh reviewer (opus) — 0 critical, 4 important, 13 minor.
Final: Ruling: regraded minor "Terminal=true/TryExec apps do nothing" to Important — owner's Applications shows every app, so dead beads are visible daily — fixed
Final: Ruling: regraded minor "text cache thrash during zoom" to Important — stutters every navigation — fixed
Final: fixed 2 s synchronous rescan — refresh_skips_relist_when_unchanged, walk_stops_after_budget, peek_names_folders_first_capped RED→GREEN, suite 88/88
Final: fixed double-click falls two levels — enter_ignored_while_zooming RED→GREEN, suite 88/88
Final: fixed apps glow after updates — first_run_nothing_glows, app_installed_later_is_new_and_updates_are_not RED→GREEN, suite 88/88
Final: Ruling: GL drop order fixed by reordering Gpu fields without a failing test — needs a real GPU + window to observe; Rust field drop order is defined — cost if wrong: crash on close
Final: fixed terminal/TryExec apps — tryexec_missing_skipped, terminal_apps_marked, terminal_app_runs_in_a_terminal RED→GREEN, suite 88/88
Final: fixed zoom text cache thrash — labels_keep_their_size_while_zooming RED→GREEN, suite 88/88
Final: minor (deferred): non-UTF-8 file names can't be opened (Spawn uses String)
Final: minor (deferred): Exec \\ and \s escapes / embedded field codes (--file=%f) not handled
Final: minor (deferred): label truncation by char count; CJK/emoji labels too wide, emoji show as boxes (Inter has none)
Final: minor (deferred): Recent items glow from edit time, so busy projects glow constantly
Final: minor (deferred): click index can go stale if a refresh lands in the same event batch
Final: minor (deferred): opening marks seen even if the launch fails; no feedback
Final: minor (deferred): launched apps share Files' process group (die with a terminal Files was started from)
Final: minor (deferred): start path breaks rings when $HOME is a symlink (home not canonicalised)
Final: minor (deferred): .expect on GL config panics instead of an error
Final: minor (deferred): weak glows also wobble with the pulse (plan: only ≥0.67); halo 0.24 vs plan 0.16
Minors pass (branch f1-minors, 2026-12-10): fixed non-UTF-8 names (64b3ea0, also F5's Open with), Exec \s/\\ escapes + codes inside an argument (77440d5), CJK/emoji label width (8eed016), Recent glows by birth not edit (278f886), stale click index (23e8c22), failed launch keeps glow + says so (a8b03ae), own process group (e3f692e), $HOME link (2e27499), only strong glows breathe (6fd0d9f). Skipped: emoji boxes (needs a fallback font; fontdue can't draw colour emoji); GL config .expect (glutin-winit's picker must return a Config). Gone: halo 0.24 (now the owner's golden 0.75 light).
```
