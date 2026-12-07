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

Tasks 1–7 done 2026-12-07 (owner asked for no questions and no testing by them; coordinator reviews and pushes). Committed locally on main, not pushed.

What the owner should try on the Mac (F2 check): click a file bead and a folder's name to pick them up (dark rings; the cluster at the bottom counts them); go into another folder through a drop and back out by a ring — the cluster comes along; click an empty spot → One by one / As one drop… / Copy here; with things carried, click the small ⊕ on a drop's lower rim to put them inside; place a file where one with the same name exists → Replace / Keep both / Skip (+ "The same for all"); F2 on one picked thing here → type → Enter; Trash from the cluster, then Home › Trash → pick → Put back; empty spot with nothing carried → New drop…; Copy path then paste somewhere; Esc lets go of everything.

Ledger (rulings, review, deferred minors):

```
# SDD ledger — plan: /home/safyre/safyre-files/docs/superpowers/plans/2026-12-07-safyre-files-f2-move.md
Pre-flight: spec §5, §9 (rename, Trash, new drop, copy path), §11 F2 read; F1 code read (state/scene/app/render). /tmp is tmpfs and /home btrfs, so cross-device moves can be tested for real.
Ruling: work on main in ~/safyre-files, small commits, no push — coordinator's instruction.
Task 1: complete (commit 0bd8da4, red: 10 ops tests failed on unimplemented stubs; green: cargo test → 100 passed, 2 ignored). real_cross_device_move ran for real (tmpfs → btrfs).
Task 1: Ruling (Claude's call): RENAME_NOREPLACE via rustix renameat_with; check-then-rename only where the filesystem says EINVAL/ENOSYS — plain rename(2) silently replaces files and empty folders.
Task 1: Ruling (Claude's call): cross-device copies go to a hidden ".NAME.safyre-partialN" next to the target, renamed into place without replacing, syncfs on the target before the original is removed.
Task 2: complete (commit 100c7c5, red: did not compile (format_date/parse_date missing); green: 108 passed). One test fixed (stray item's mtime sorts before 2023 fixtures — test expectation wrong, not code).
Task 2: Ruling (Claude's call): DeletionDate written in UTC (spec says local time; no tz database without a new dependency) — at most hours off on a 30-day clock; other file managers show the time shifted.
Task 2: Ruling (Claude's call): things on another filesystem are copied into the home Trash (spec allows it) — no $topdir/.Trash-$uid.
Task 3: complete (commit 495697b, red: 13 job/worker tests failed; green: 121 passed). One clippy fix (from_ref) before the gate passed.
Task 3: Ruling (Claude's call): Replace sends the old item to the Trash, never deletes for good (anti-goal: no deleting without a 30-day Trash).
Task 3: Ruling (Claude's call): clash questions are answered before the job starts (pre-flight on the UI thread); a clash that appears afterwards stops the job with "X appeared there meanwhile".
Task 3: Ruling (Claude's call): replacing a folder that holds the thing being placed is refused (it would throw away the source).
Task 4: complete (commit e468d07, green: 147 passed). TDD deviation: state tests were written after the state code (the code was needed to shape the tests' API); they were run and one test bug fixed (looked up "Recent" while inside Applications).
Task 4: Ruling (Claude's call): app beads can be picked, but placing/trashing/renaming them says "Apps stay in Applications"; in a mixed selection the files go and the apps stay carried.
Task 4: Ruling (Claude's call): Home's special drops (Recent, Downloads, Applications, Trash) can't be picked ("X stays where it is"); Downloads and Trash take things put in.
Task 4: Ruling (Claude's call): placing into the Trash (place or put-in) = throwing away; inside a trashed folder nothing can be placed or renamed; moving something out of the Trash by normal placing is allowed (its info is dropped).
Task 4: Ruling (Claude's call): placing ends the carry (Copy here too); what couldn't be moved stays carried; carried things inside a carried folder travel with it.
Task 4: Ruling (Claude's call): rename keeps the item carried under its new name; clicking outside a field cancels it (never commits by accident).
Task 4: Ruling (Claude's call): Esc order — close field/bubble → cancel the clash question (nothing moved) → let go of everything → up.
Task 4: Ruling (Claude's call): clicking an empty spot with nothing carried offers "New drop…" (spec gives new drop no place).
Task 5: complete (commit 472bbef, red: 32 compile errors on missing targets/items; green: 156 passed). Test adjusted: at 420×380 the folder scrolls and contents are clipped by the shader (as the F1 test already allows) — overlays are still checked.
Task 5: Ruling (Claude's call): the cluster is a white pill at the bottom of the oval over the contents (no reflow when the first thing is picked); menu row Rename (one picked, here) · Put back (in Trash) · Trash · Copy path · Let go.
Task 6: complete (commit 71f53c7, gate 157 passed). Offscreen shots in meniscus (temporary env debug hook, removed before commit; temp HOME, nothing real touched): carrying (rings, put-in spots only on accepting drops, cluster + menu), bubble near the edge, clash question with "The same for all 2", rename field over the bead, message + "Moving 42%", inside Trash with Put back, new-drop field with hint.
Task 6: fixed from the shots — Choose accepted a choice the bubble didn't offer; field had no hint — choose_only_what_the_bubble_offers, modal_hides_other_targets RED→GREEN.
Final review (self, fresh read of the whole diff): 1 critical, 3 important, minors below.
Final: fixed CRITICAL put-in on Home's Trash drop built a Move job with an empty folder → would move into the process's working directory — put_in_on_trash_drop_throws_away RED→GREEN; defence in depth: relative targets refused in ops::check (relative_target_refused RED→GREEN). Commit fac736b.
Final: fixed purge would remove files/.. (the whole Trash) for an info file named "...trashinfo" — purge_ignores_dot_names RED→GREEN.
Final: fixed Rename offered in the menu inside a trashed folder (refused on click) — menu now asks renamable().
Final: fixed things inside a carried folder dropped from the carry when that folder couldn't move — things_inside_a_left_folder_stay_carried RED→GREEN. Commit e57e57c.
Final: Ruling: removed my Delete-key shortcut to Trash — not in the spec, and it would throw away carried things that are off screen.
Final: suite 162 passed, 2 ignored; gate clean.
Final: minor (deferred): the cluster's beads have no names — what is carried shows only as dark rings where you can see them
Final: minor (deferred): app killed mid-copy leaves a hidden .NAME.safyre-partialN in the target (original intact)
Final: minor (deferred): a worker panic would leave "Moving…" up and every later placement refused (no panic path known)
Final: minor (deferred): placing into the folder things are already in says nothing; they are just let go
Final: minor (deferred): Replace that trashes a folder holding another carried item makes that item fail "not found" — it is in the Trash, recoverable
Final: minor (deferred): Copy path is lossy for non-UTF-8 paths; messages stay until the next click
Final: minor (deferred): Trash purge runs first on the worker at start; a huge purge delays the first job; no "Empty Trash now"
Final: untested — real clicks/keys/typing (offscreen can't click), wl-copy, the worker waking the real event loop (tested with a callback), progress on a real big cross-device copy in the UI, the check-then-rename fallback (needs a filesystem without RENAME_NOREPLACE).
Independent review (coordinator, 22f1423..fd9c365): 3 important, 15 minor — all fixed red-first (new tempdir tests failed or failed to compile before each fix), gate clean each commit.
Review: fixed IMPORTANT stale click index (a refresh or finished job between drawing and the click re-listed) — clicks now read the contents the frame was drawn from — clicks_mean_what_was_drawn. Commit 809eef4.
Review: fixed IMPORTANT cross-device move deleted with remove_dir_all — now removes only entries it copied, files only if unchanged (ino, size, mtime), folders only when empty (remove_dir); another drive mounted inside is refused — cross_device_move_keeps_what_arrived_while_copying, ..._keeps_a_file_that_changed_while_copying. Mount-point refusal untested (needs a mount). Commit b131f97.
Review: fixed IMPORTANT Replace among same-named carried things could trash the user's just-placed file — plan_clashes marks `among`; the question offers only Keep both / Skip; a job never replaces what it placed; "Replace for all" keeps both for those — duplicates_in_selection_are_marked_and_never_replaced, same_names_among_carried_offer_no_replace, same_names_among_carried_show_no_replace. Commit d27eeee.
Review: fixed hard link at the target was a silent no-op — now a clash (hard_link_at_target_is_a_clash_not_a_no_op); Replace refuses anything holding or inside the Trash (replace_never_touches_the_trash); error after a Replace says the old one is in the Trash (failed_replace_says_the_old_one_is_in_the_trash); no-replace fallback claims the target with link() / an empty folder (checked_rename_never_replaces); into-itself also by (dev, ino) up the target's folders (no test: needs a bind mount). Commit d27eeee.
Review: fixed long names — partial copies are ".safyre-partial-N"; Trash names shortened on a char boundary so NAME.trashinfo fits — long_names_copy_and_move, long_names_trashed_twice. Commit b131f97.
Review: fixed Trash copy left unlabelled when the original couldn't all be removed — info kept (copied_but_original_kept_stays_labelled); Home's Trash drop reads only 4 info files (peek_reads_only_a_few). Commit 72df7b1.
Review: fixed worker panic / dead worker left "Moving" forever — catch_unwind → error outcome; a refused send reports "Couldn't start" (a_panic_is_reported_not_lost, a_finished_worker_refuses_jobs). Commit 2cacbb0.
Review: Ruling (Claude's call): closing mid-job — the window close sets a Stop flag; the copy stops at its next 1 MiB chunk, removes its partial, the original stays whole; the app waits for the worker before exiting (finishing_stops_a_copy_and_leaves_no_partial). No sweep of old partials on start (a kill -9 can still leave one; hidden, original intact).
Review: fixed leaving the Trash kept its internal name (a.2.txt) — uses the .trashinfo name (leaving_the_trash_takes_the_original_name); names keep their spaces, all-space names refused (rename_keeps_spaces_but_not_only_spaces); no rename / new drop in what the running job moves (no_rename_or_new_drop_in_what_is_being_moved); the Trash reached through a link is still the Trash (the_trash_reached_through_a_link_is_still_the_trash). Commit 45b4e78.
Review: fixed corner clicks opened the bubble — Target::Outside (corner_clicks_are_outside); fit() returns None when nothing fits — the cluster and notes are left out of a too-small window (Esc still lets go), questions/fields/bubbles fall back to the middle so they stay answerable; cluster beads limited to what fits on the pill (tiny_windows_keep_overlays_inside). Commit 013d956.
Review: suite 186 passed, 2 ignored; release build + offscreen Home shot fine.
```
