# Safyre Files F2 (Move) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Select things with toggle clicks, carry them as a cluster while you look around, and place them (one by one, as one drop, or as copies) anywhere, including onto a drop's "put in" spot; never overwrite silently; rename in place, throw away into a freedesktop Trash and put back, make new drops, copy paths.

**Architecture:** File operations are pure model code (`src/model/ops.rs`, `src/model/trash.rs`) with tempdir tests. `State` decides *what* to do (selection, bubbles, clash questions, refusals) and hands a finished `Job` out as `Effect::Run(job)`; `src/worker.rs` runs jobs on one background thread and sends `Report`s back through a channel, waking the window through winit's `EventLoopProxy`, so big copies never freeze drawing. The scene draws the selection, cluster, bubble, clash question and messages; everything stays in the window's inscribed oval.

**Tech Stack:** as F1, plus `rustix` (fs feature) for `renameat2(RENAME_NOREPLACE)`.

**Spec:** /home/safyre/safyre-os/docs/superpowers/specs/2026-12-07-safyre-files-design.md (§5, §9 rename/Trash/new drop/copy path, §11 F2, §12)

## Global Constraints

- Never lose data. Every placement goes through `rename` with `RENAME_NOREPLACE` (fallback when the filesystem can't: check, then rename); across filesystems (`EXDEV`) copy into a hidden partial name in the target folder, rename it into place without replacing, then delete the original. On any error: stop, remove only our own partial copy, leave everything not yet moved where it was, report the error, keep those items selected.
- Name clash is never silent: Replace / Keep both / Skip, with "for all". **Replace sends the old item to the Trash** (not deleted for good). A clash that appears after the question was answered stops the job with an error.
- A folder can't be placed in itself or inside its own child (move or copy). Moving something to where it already is does nothing.
- Symlinks are moved and copied as links, never followed.
- Trash: freedesktop Trash spec, root injectable (`Trash::new(root)`); default `$XDG_DATA_HOME/Trash` (`~/.local/share/Trash`). Tests never touch the real one. Things on another filesystem are copied into the home Trash (the spec allows it). Items older than 30 days are purged at start-up on the worker thread.
- Apps stay in Applications: app beads can be selected, but placing, trashing or renaming them is refused with "Apps stay in Applications" (they stay selected). Recent isn't a real folder: placing there is refused. Nothing but apps lives in Applications: placing there is refused. Inside the Trash only the Trash itself takes things (placing there = trashing).
- Clicks (spec §4.1): click drop = zoom; click drop's name = toggle select; click bead = toggle select; double-click bead = open, selection back as before. Esc: cancel the open question/bubble/typing, else let go of everything, else go up. Backspace (not typing) = up. F2 = rename. Plain typing never renames.
- File operations off the UI thread: one worker thread, one job at a time; a second placement while one runs says "One thing at a time".
- Everything drawn stays inside the window's inscribed oval. Black, white and grey only.
- Commit gate: `set -o pipefail; cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test`, `CARGO_BUILD_JOBS=2`. Commit messages end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.

## Review Focus

- **Moving a folder into itself / its own child**, by placing or via put-in: refused before anything moves. Tasks 1, 3.
- **Same place:** moving into the folder it's already in is a no-op, not a clash; copying there is a clash (Keep both makes "name (2)"; Replace = Skip). Tasks 1, 3.
- **Cross-device:** copy, rename into place, delete; a failure mid-copy leaves the original whole and no partial behind. Tested by forcing the copy path (`Job::force_copy`) and, when `/tmp` and the target dir are different filesystems, for real. Task 1.
- **Read-only target:** error, nothing moved, item stays selected. Task 3.
- **Replace a folder that holds the thing being placed:** refused (it would trash the source). Task 3.
- **Clash for all / duplicates within the selection** (two `notes.txt` from different folders into one place). Task 3.
- **Symlinks:** a link to a folder is moved as a link; copy keeps the link. Task 1.
- **Trash names** (two `a.txt` trashed), percent-encoded paths, restore onto an existing name asks. Tasks 2, 4.

---

## File Structure

```
src/model/ops.rs     # rename_noreplace, move_to, copy_tree, free_name, Job, Item, Clash, plan_clashes, run
src/model/trash.rs   # Trash: put, list, trashed, forget, purge; trashinfo read/write; UTC dates
src/worker.rs        # Worker: thread + channels; Report { Progress(f32), Done(Outcome) }
src/state.rs         # selection, bubble, clash question, typing, messages, Effect::Run / Copy, on_report
src/scene.rs         # selected rings, name targets, cluster + menu, bubble, put-in spots, clash, field, message
src/render/          # pill + spot kinds, selected ring
src/app.rs           # worker wiring (EventLoopProxy), keys (F2, Esc, typing), double-click keeps selection
```

---

### Task 1: Moving and copying one thing safely

**Files:** Create `src/model/ops.rs`; add `rustix = { version = "1", features = ["fs"] }`.

**Interfaces:**
- `pub fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()>` — `renameat2(NOREPLACE)`; `EINVAL`/`ENOSYS` → check-then-rename.
- `pub fn move_to(from: &Path, to: &Path, force_copy: bool, progress: &mut dyn FnMut(u64)) -> io::Result<()>` — rename; on `EXDEV` (or `force_copy`) copy to a partial, rename into place, delete original.
- `pub fn copy_to(from: &Path, to: &Path, progress: &mut dyn FnMut(u64)) -> io::Result<()>` — copy tree to a hidden partial next to `to`, then rename into place; partial removed on error.
- `pub fn tree_size(p: &Path) -> u64` (no link following).
- `pub fn free_name(dir: &Path, name: &OsStr) -> OsString` — `notes.txt` → `notes (2).txt`, `.bashrc` → `.bashrc (2)`, folders `Photos (2)`.
- `pub fn inside(dir: &Path, item: &Path) -> bool` — `dir` is `item` or under it (canonical, link itself not resolved).

- [ ] **Step 1: tests:** `rename_noreplace_refuses_existing`, `move_within_fs_renames`, `forced_copy_moves_tree_and_removes_original` (nested folders, mtime kept, link kept as link), `copy_keeps_original`, `copy_failure_leaves_no_partial_and_original_whole` (target dir read-only; skip as root), `free_name_counts_up`, `inside_detects_self_and_child` (and a link to the folder is not "inside"), `real_cross_device_move` (only when `/tmp` and `CARGO_TARGET_TMPDIR`… differ in `st_dev`).
- [ ] **Step 2:** fails. **Step 3:** implement. **Step 4:** pass. **Step 5:** gate, commit `feat: move and copy one thing without ever replacing it`.

### Task 2: Trash

**Files:** Create `src/model/trash.rs`.

**Interfaces:**
- `#[derive(Clone)] pub struct Trash { root }`, `Trash::new(root)`, `Trash::default_root()`, `files()`, `info_dir()`.
- `pub fn put(&self, p: &Path, now: SystemTime) -> io::Result<PathBuf>` — reserve `info/NAME.trashinfo` with `create_new` (name made unique: `a.txt`, `a.2.txt`, …), write `[Trash Info]\nPath=<percent-encoded absolute>\nDeletionDate=YYYY-MM-DDThh:mm:ss`, then `move_to` into `files/NAME`; info removed if the move fails.
- `pub struct Trashed { pub path: PathBuf /* in files/ */, pub name: String /* original */, pub from: PathBuf, pub when: SystemTime }`
- `pub fn list(&self) -> Vec<Trashed>` (newest first; files without readable info shown under their own name, `from` empty), `pub fn trashed(&self, p: &Path) -> Option<Trashed>`, `pub fn forget(&self, p: &Path)` (remove the info of a `files/` entry), `pub fn purge(&self, now) -> usize` (removes items whose DeletionDate is > 30 days old; items without info are left alone).

- [ ] **Step 1: tests:** `put_writes_info_and_moves`, `two_same_names_both_kept`, `percent_encoding_round_trips` (space, `%`, `#`, non-UTF-8 byte), `list_shows_original_names_newest_first`, `purge_only_older_than_30_days`, `failed_put_leaves_no_info`.
- [ ] **Step 2–4.** **Step 5:** gate, commit `feat: a freedesktop Trash`.

### Task 3: Jobs and the worker

**Files:** extend `src/model/ops.rs`; create `src/worker.rs`.

**Interfaces:**
- `pub enum Mode { Move, Copy, Trash }`, `pub enum Clash { Replace, KeepBoth, Skip }`
- `pub struct Item { pub src: PathBuf, pub dir: PathBuf, pub name: OsString, pub clash: Option<Clash> }`
- `pub struct Job { pub mode: Mode, pub items: Vec<Item>, pub make_dir: Option<PathBuf>, pub trash: Trash, pub force_copy: bool }`
- `pub fn plan_clashes(mode: Mode, items: &[Item]) -> Vec<usize>` — target exists (and isn't the source itself when moving), or repeats an earlier item's target.
- `pub fn check(job: &Job) -> Result<(), String>` — refuse a folder into itself/child.
- `pub struct Outcome { pub done: Vec<(PathBuf, PathBuf)>, pub skipped: Vec<PathBuf>, pub left: Vec<PathBuf>, pub error: Option<String> }`
- `pub fn run(job: &Job, progress: &mut dyn FnMut(f32)) -> Outcome` — make `make_dir` (fails if it exists), then each item: same place → skipped; clash → its answer (none → stop: "X appeared meanwhile"); Replace: refuse if the target holds the source, else trash the target; Keep both: `free_name`; then move/copy/trash. Moving an item out of the Trash's `files/` forgets its info. Stop at the first error.
- `worker.rs`: `pub enum Report { Progress(f32), Done(Outcome) }`, `Worker::start(wake: impl Fn() + Send + 'static) -> Worker`, `fn send(&self, job: Job)`, `fn try_recv(&self) -> Option<Report>`, `fn purge(&self, trash: Trash)`.

- [ ] **Step 1: tests:** `same_place_move_is_noop`, `same_place_copy_is_a_clash_and_keep_both_copies`, `into_itself_or_child_refused`, `clash_skip_replace_keep_both` (Replace puts the old one in the Trash), `duplicates_in_selection_clash`, `unanswered_clash_stops`, `error_stops_and_leaves_the_rest` (read-only middle target), `replace_holding_source_refused`, `as_one_drop_makes_folder`, `trash_mode_trashes`, `moving_out_of_trash_forgets_info`, `worker_runs_job_off_thread`.
- [ ] **Step 2–4.** **Step 5:** gate, commit `feat: placing jobs with clash answers, run off the UI thread`.

### Task 4: State: select, carry, place, rename, trash

**Files:** modify `src/state.rs`, `src/model/place.rs` (`Place::Trash`).

**Interfaces (state):**
- `pub struct Picked { pub path: PathBuf, pub name: String, pub folder: bool, pub app: bool }`; `pub selection: Vec<Picked>`; `Shown` gains `fixed: bool` (special drops can't be picked) and `trashed: bool`.
- Home gains a **Trash** drop (after Applications); `Place::Trash` lists `trash.list()` (folders as drops with "from Home › X" peek, files as beads).
- New `Action`s: `Pick(Target)` where `Pick::{Folder(i), File(i)}` toggles; `Unpick(i)` (cluster bead); `LetGo`; `EmptySpot(x, y)` (opens the bubble), `Bubble(Choice)` with `Choice::{OneByOne, AsOneDrop, CopyHere, NewDrop}`; `PutIn(i)`; `Answer(Clash)`, `ForAll`; `Rename`, `TrashIt`, `PutBack`, `CopyPath`; `Type(String)`, `Erase`, `Confirm`, `Cancel`.
- `Effect::Run(Job)` and `Effect::Copy(String)` (wl-copy). `fn on_report(&mut self, r: Report, now)`: progress kept for the cluster; on Done: done items unpicked and marked seen at their new place (ends glow), `left` items stay picked, error → message; refresh.
- `pub ask: Option<Asking>` (clash question: item name, remaining count, for_all), `pub bubble: Option<Bubble>` (`x, y, choices`), `pub typing: Option<Typing>` (`what: Rename(path) | NewDrop(dir) | AsOneDrop(dir)`, `text`), `pub message: Option<String>`, `pub busy: Option<f32>`.
- Placement target: Home/Folder → that folder; Trash → trash mode; Recent → "Recent isn't a real folder"; Applications → "Only apps live in Applications"; a folder under the Trash → "Things in the Trash can't be changed".

- [ ] **Step 1: tests:** `pick_toggles_and_survives_travel`, `special_drops_cant_be_picked`, `let_go_and_esc_clear`, `place_one_by_one_runs_a_move_job`, `copy_here_runs_copy`, `as_one_drop_asks_name_then_runs`, `put_in_moves_inside_drop`, `recent_and_applications_refuse`, `apps_stay_in_applications`, `clash_asks_then_runs_with_answers` (+ for all), `esc_on_clash_cancels_all`, `one_job_at_a_time`, `report_done_unpicks_and_keeps_left`, `rename_in_place` (F2 / Rename; taken name keeps typing; '/' refused), `rename_needs_one_here`, `new_drop`, `trash_and_put_back`, `put_back_onto_existing_asks`, `copy_path_joins_lines`, `double_click_keeps_selection` (pick, pick, open).
- [ ] **Step 2–4.** **Step 5:** gate, commit `feat: select, carry and place; rename, trash, new drop, copy path`.

### Task 5: Scene

**Files:** modify `src/scene.rs`.

- `Item::Drop`/`Item::Bead` `selected` → dark ring; new `Item::Pill { x, y, w, h, alpha }` (white rounded backing for bubble, clash question, field, cluster), `Item::Spot { x, y, r }` (the put-in spot).
- `Target` gains `Name(i)`, `PutIn(i)`, `Carried(i)`, `Menu(MenuAction)`, `Choice(Choice)`, `Answer(Clash)`, `ForAll`, `Dismiss`.
- Cluster: pill at the bottom of the frame oval: up to 5 small beads + count (+ "Moving… 40%" while busy); a row under it: Rename (one picked here) · Put back (Trash) · Trash · Copy path · Let go.
- While carrying, each real folder drop (not Recent/Applications, not picked) shows a put-in spot on its lower rim.
- Bubble at the click point, clamped inside the oval. Clash question in the middle: `"notes.txt" is already here`, Replace · Keep both · Skip, "for all (N)" toggle. Typing field: rename over the item's name; new drop / as one drop in the bubble's place. Message pill above the cluster. Any modal (bubble/clash/typing) puts a `Dismiss` target under its own and hides other targets.

- [ ] **Step 1: tests:** `name_click_targets_pick`, `picked_items_drawn_selected`, `cluster_shows_count_and_unpicks`, `put_in_spots_only_while_carrying`, `bubble_inside_oval_even_at_the_edge`, `clash_question_has_choices`, `modal_hides_other_targets`, `everything_inside_frame_while_carrying` (small and large windows).
- [ ] **Step 2–4.** **Step 5:** gate, commit `feat: draw the selection, cluster, bubble and questions`.

### Task 6: Renderer, input and worker wiring

**Files:** modify `src/render/{mod.rs,shaders/shape.frag}`, `src/app.rs`, `src/lib.rs`.

- Shader: kind 5 pill (white, soft shadow, hairline grey edge), kind 6 put-in spot (hollow circle with a plus), `selected` uniform: 1.6 px dark ring just outside drops/beads.
- App: `EventLoop::<Wake>::with_user_event()`; worker wakes it; reports go to `on_report`; purge at start; keys: typing goes to `Type`/`Erase`/`Confirm`/`Cancel` while a field is open (text from `event.text`), F2 → Rename, Esc → Cancel/LetGo/Up as per constraints; click → hit → actions; double-click keeps selection; `Effect::Copy` → `wl-copy -- text`.
- [ ] **Step 1:** release build; offscreen shots with a temporary debug hook (removed before commit): selection + cluster + put-in spots, bubble, clash question, Trash drop at Home. Look; fix.
- [ ] **Step 2:** gate, commit `feat: draw and drive moving things`.

### Task 7: Review

- [ ] Fresh-eyes review of the whole F2 diff (logic, data loss, edge cases listed in Review Focus); fix what is real with failing tests first; Progress notes + ledger.

---

## Progress notes

(filled in as tasks complete)
