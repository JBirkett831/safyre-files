# Safyre Files F3 (Picker) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Safyre Files is the system Open / Save / Choose-folder picker in the meniscus session: `safyre-files --portal` implements `org.freedesktop.impl.portal.FileChooser` (OpenFile, SaveFile, SaveFiles) on the session bus, and every request opens a picker drop with the same rings, glow and look. Packaging ships the D-Bus activation file, `safyre.portal`, and a `meniscus-portals.conf` routing FileChooser to it.

**Architecture:** Two processes of the same binary.
- `safyre-files --portal` is a D-Bus service with no window (zbus, its own async-io executor). For each request it exports an `org.freedesktop.impl.portal.Request` object at the request's handle, starts `safyre-files --pick` as a child, writes the request to the child's stdin (a small line format), and reads the answer from its stdout. `Request.Close` (or the frontend going away) drops the child future, which kills the child (`kill_on_drop`). Each request has its own child, so two requests are two windows and never wait on each other.
- `safyre-files --pick` is the normal app in picker mode (`State::picker`): it opens on Recent (Open / folder) or on the suggested drop (Save), shows a bottom pill with the name field or what is chosen, a filter control, Cancel and Choose/Save, and prints the answer when it ends. Closing the window = cancelled.
- The service talks to pickers through a `Picker` trait. Production builds use only `ProcessPicker` on its own executable; tests pass their own `Picker` (answers at once, no window) through the library API. Nothing in the binary, environment or bus can switch to the test picker.

**Tech Stack:** as F2, plus `zbus` 5 (default async-io), `async-process`, `async-channel`, `futures-lite` (all already zbus's own dependencies).

**Spec:** /home/safyre/safyre-os/docs/superpowers/specs/2026-12-07-safyre-files-design.md (§6 save suggestions, §7 Recent, §8 picker, §10 same binary, §11 F3, §12 oval)

## Global Constraints

- Portal spec conformance: response 0 = chosen, 1 = cancelled by the user (Cancel, Esc, window closed), 2 = anything else (Close called, picker crashed or printed nonsense, handle already exported). Results: `uris` (as, `file://` + percent-encoded path), `current_filter` ((sa(us)), when filters were offered), `choices` (a(ss), each choice answered with its default — choices are not shown).
- Options read: `accept_label`, `multiple`, `directory`, `filters`, `current_filter`, `choices`, `current_name`, `current_folder`/`current_file`/`files` (NUL-terminated byte strings), `modal` ignored, unknown keys ignored, wrong types ignored (never an error).
- Save never writes the file (the app does); it only asks before naming an existing file ("“x” is already there" → Replace / Don't). Naming a folder is refused. SaveFiles never names an existing file: clashing names get " (2)" like Keep both.
- Save suggestion (§6): `current_file` given → its folder and name; else installer types (`.AppImage`, `.flatpakref`, `.rpm`, any case) → `~/Applications` (made if missing), everything else → `~/Downloads` (Home if there is none). `current_folder` is not used (Claude's call: the owner wants downloads in Downloads/Applications; any drop is one click away).
- In the picker nothing moves: no bubble, no put-in spots, no rename/trash/new drop; the selection is what will be chosen. Trash is not offered at Home; Applications at Home is the real `~/Applications` folder (installers), shown only when it exists.
- The test picker can't be reached from the binary: it is a type in the test crate passed to `portal::serve_on(conn, picker)`.
- Never touch the user's running portal, real session bus, or `~/.config/xdg-desktop-portal`. Integration tests start their own `dbus-daemon` and skip if there is none.
- Everything drawn stays inside the inscribed oval; black, white and grey only.
- Commit gate: `set -o pipefail; cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test`, `CARGO_BUILD_JOBS=2`. Commit messages end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.

## Review Focus

- Request lifetime: the Request object exists while the picker is up and is removed after every ending (answer, cancel, Close, error). Close on an unknown/finished handle is harmless. Task 4.
- Two requests at once both get answered (no serialisation inside the service). Task 4.
- Close kills the picker window's process. Task 4.
- URI encoding: spaces, `%`, `#`, `?`, non-UTF-8 bytes. Task 2.
- Overwrite: existing file asks, existing folder refused, a link to a file asks. Task 5.
- Filters: globs case-insensitive, mime with `image/*`, aliases and subclasses (`text/x-rust` is `text/plain`); folders always shown; `current_filter` without `filters` applies alone. Tasks 1, 3, 5.

---

## File Structure

```
src/model/mime.rs      # MimeDb (globs2, aliases, subclasses), glob(), Filter, Rule, matching
src/portal/mod.rs      # pub mod pick, options, service
src/portal/pick.rs     # Pick, Kind, Answer; line protocol; file_uri; suggest_save; save_files_targets
src/portal/options.rs  # a{sv} → Pick; results a{sv}
src/portal/service.rs  # FileChooser + Request interfaces, Picker trait, ProcessPicker, serve()
src/state.rs           # picker mode: Picking, Control, Effect::Finish
src/scene.rs           # picker pill, overwrite question, title
src/app.rs             # run_picker: --pick; keys go to the name field in Save
src/main.rs            # --portal, --pick
tests/portal.rs        # private bus: OpenFile/SaveFile/SaveFiles, cancel, Close, two at once
data/org.freedesktop.impl.portal.desktop.safyre.service, data/safyre.portal
```

### Task 1: Mime types and filters
- [x] tests: `glob_matches_star_question_class`, `globs2_case_insensitive_unless_cs`, `mime_wildcard_alias_subclass`, `filter_any_rule_matches`, `unknown_type_only_matches_octet_stream`. Implement; gate; commit `feat: file type filters (globs and mime types)`.

### Task 2: The request and the answer
- [x] tests: `pick_round_trips_through_lines` (non-UTF-8 paths, newlines in titles), `answer_round_trips`, `garbage_answer_is_an_error`, `file_uri_percent_encodes`, `save_suggestion_installers_to_applications`, `save_suggestion_current_file_wins`, `save_files_never_name_an_existing_file`, `choices_answered_with_defaults`. Commit `feat: picker requests, answers and file URIs`.

### Task 3: Portal options
- [x] tests: `open_options_parsed`, `folder_and_multiple`, `current_filter_alone_applies`, `current_filter_matched_into_list`, `byte_paths_strip_nul`, `wrong_types_ignored`, `results_have_uris_filter_choices`. Commit `feat: read portal options, build portal results`.

### Task 4: The D-Bus service
- [x] tests (tests/portal.rs, private bus): `open_file_answers_uris`, `save_file_passes_name_and_suggestion`, `save_files_answers_one_uri_per_file`, `cancel_is_response_1`, `close_ends_with_2_and_kills_the_picker`, `two_requests_at_once`, `request_object_gone_after_answer`, `process_picker_speaks_the_line_protocol`, `broken_picker_is_response_2`. `main.rs --portal`. Commit `feat: the file chooser portal service`.

### Task 5: Picker state
- [x] tests: `open_starts_on_recent`, `save_starts_on_suggestion_with_name`, `single_pick_replaces`, `multiple_picks`, `folder_mode_hides_files_and_picks_drops`, `choose_folder_with_nothing_picked_is_here`, `accept_needs_a_pick`, `save_asks_before_existing`, `save_refuses_folder_name`, `save_in_recent_refused`, `filter_hides_files_and_cycles`, `cancel_and_escape`, `nothing_moves_in_the_picker`, `double_click_chooses`. Commit `feat: picker mode`.

### Task 6: Picker scene, window and keys
- [x] tests: `picker_pill_inside_oval_with_controls`, `overwrite_question_is_modal`, `no_put_in_or_cluster_in_picker`. app.rs `run_picker`, `--pick`. Offscreen shots (Open on Recent, folder, Save with name, overwrite question). Commit `feat: the picker window`.

### Task 7: Packaging
- [x] safyre-files: `data/*.service`, `data/safyre.portal`; safyre-os: spec %install/%files (pin untouched), `config/portals/meniscus-portals.conf` in safyre-session + bats test. Commits in both repos.

### Task 8: Review
- [x] Fresh-eyes review (portal conformance, Request lifetime, concurrency, closed window, sandboxed apps); fixes red-first; progress notes + ledger.

---

## Progress notes

Tasks 1–8 done 2026-12-07 (owner asked for no questions and no testing by them). Committed locally on main in both repos, not pushed. The safyre-os package pin is unchanged: it needs bumping to a safyre-files commit with `data/` before the package builds.

What the owner should try on the Mac (F3 check), in the meniscus session after installing both packages: in Firefox (or any portal-aware app; Firefox needs `widget.use-xdg-desktop-portal.file-picker = 1`), File › Open → the picker drop opens on Recent; click a bead, Choose. Save a page → opens in Downloads with the name ready, type, Enter; save an `.AppImage`/`.rpm` → opens in Applications; save over an existing file → "already there" Replace it / Don't. Claude's app "choose a folder" → Recent, click a drop's name, Choose (or Choose with nothing picked = the drop you're in). Close the picker window → the app sees "cancelled".

Ledger:

```
# SDD ledger — plan: /home/safyre/safyre-files/docs/superpowers/plans/2026-12-07-safyre-files-f3-picker.md
Pre-flight: spec §6, §7, §8, §10, §11, §12 read; F1/F2 code read (state, scene, app). xdg-desktop-portal 1.22 on this Mac; its impl FileChooser XML read (no properties, three methods). safyre-session ships no portals conf today: xdg-desktop-portal falls back to gtk ("last-resort fallback") for meniscus.
Ruling: work on main in ~/safyre-files and ~/safyre-os, small commits, no push — coordinator's instruction.
Ruling (Claude's call): two processes of one binary — `--portal` (D-Bus, no window) starts one `--pick` child per request (request on stdin, answer on stdout). Two requests never wait on each other, Close = kill the child, a crashed picker is response 2, and the service never links the GUI event loop.
Ruling (Claude's call): the test picker is a `Picker` passed through the library (`serve_on`), so no flag, env var or bus call can switch production to it. Integration tests run their own dbus-daemon with a config without service dirs (nothing activated) and skip if there is none.
Task 1: complete (commit 5569adc). TDD deviation: tests written with the code, run once: 1 real failure (".C" case-sensitive glob must win over "*.c") fixed. Mime from shared-mime-info globs2/aliases/subclasses, names only, no content sniffing.
Task 2: complete (commit adc05a9, 8 tests passed on first run — written alongside the code).
Task 3: complete (commit f1ac1bf, 7 tests). Ruling (Claude's call): `choices` are answered with their defaults (never shown); `modal` and `parent_window` ignored; `current_filter` alone applies unconditionally, an unlisted one is added to the list.
Task 4: complete (commit b098697, 10 integration tests). TDD deviation: service written before its tests; mutation check instead — kill_on_drop(false) fails close_ends_with_2_and_kills_the_picker, not removing the Request object fails request_object_gone_after_answer.
Task 4: Ruling (Claude's call): Request.Close → response 2 (the interaction ended another way), the picker process is killed.
Task 5: complete (commit dcd054f, 20 state tests; red: 10 failed on test bugs — zoom timing, Recent rolls files up to their top folder).
Task 5: Ruling (Claude's call): Save opens where current_file is, else ~/Applications for .AppImage/.flatpakref/.rpm (made if missing — the spec's real folder), else ~/Downloads (Home if none); current_folder ignored. SaveFiles opens the same way by its first file's name.
Task 5: Ruling (Claude's call): in the picker Home shows Recent, Downloads, Applications (= the real ~/Applications, only if it exists) and the folders; no Trash. Folder pickers show only drops. Nothing moves (no bubble, put-in, rename, Trash).
Task 5: Ruling (Claude's call): Open — click bead = pick (only one unless multiple), double-click = choose it; a drop's name zooms in. Folder — a drop's name picks it; Choose with nothing picked = the drop you're in (not Recent). Save — click a bead = take its name; double-click = save over it (asks). Esc lets go of what is picked, then cancels.
Task 5: Ruling (Claude's call): Save never writes; an existing name asks "“x” is already there — Replace it / Don't" (a dangling link too); a folder's name is refused; Recent/Trash refuse; unwritable folder refused. SaveFiles never names an existing file (" (2)" like Keep both).
Task 6: complete (commit 230e0f7, 4 scene tests). Pill at the bottom of the oval: name field or what is chosen; "Show: <filter>" (only with 2+ filters) · Cancel · Choose/Save (accept_label without GTK's "_"); the app's title above it. Closing the window = Cancelled.
Task 6: offscreen shots (temporary env hook in run_picker, removed before commit; temp HOME): Open on Recent, Save in Downloads with "kitten photo.png|", Save of an AppImage in Applications, overwrite question, folder picker with "projects" picked, Open Images filter with 2 chosen (real shared-mime-info: image/* matched .png and .jpg).
Task 6: end to end on a private bus: real `safyre-files --portal` inside meniscus offscreen; gdbus SaveFile → picker window with the title; with the hook auto-confirming → (0, uris, choices). Then the real /usr/libexec/xdg-desktop-portal on the private bus with XDG_CURRENT_DESKTOP=meniscus and our .portal + meniscus-portals.conf: "Using safyre.portal for org.freedesktop.impl.portal.FileChooser (interface specific config)"; a host app's OpenFile(directory) opened the folder picker; SaveFile through the frontend answered Response (0, uris, choices).
Task 6: found while testing: gdbus mangles a bytestring array argument ([b'cat.png', b'new.txt'] arrives as garbage, seen in dbus-monitor) — gdbus's bug, not ours; zbus tests cover real aay.
Task 7: complete (safyre-files 325c633; safyre-os 408350b). safyre-files spec: Requires xdg-desktop-portal, installs safyre.portal + D-Bus service file; Release/changelog left for the pin bump. safyre-session 0.1.0-4: meniscus-portals.conf — FileChooser=safyre;gtk; ScreenCast/Screenshot=wlr; default=gtk. bats: tests/package/files.bats (new), session.bats (+1). make lint clean. Package tests not run (podman build needs the pin bump).
Task 7: Ruling (Claude's call): ScreenCast/Screenshot routed to wlr explicitly — the session Requires xdg-desktop-portal-wlr for screen sharing, but without a conf wlr's UseIn never matched meniscus; everything else stays gtk as today.
Review (self, fresh eyes): 1 important fixed red-first, notes below.
Review: fixed IMPORTANT a D-Bus-activated --portal lived for the whole user session with the environment it started with (stale WAYLAND_DISPLAY after switching meniscus ↔ Plasma) and the old binary after an update — now leaves after 2 min idle, never with a request open; object exported before the name is taken — leaves_when_idle_but_never_mid_request RED (didn't compile) → GREEN. Commit c5c6eef.
Review: conformance — handle exported as org.freedesktop.impl.portal.Request for the picker's lifetime and removed on every ending; Close / unknown handle harmless; responses 0/1/2; results uris (as, file:// percent-encoded), choices (a(ss)), current_filter ((sa(us))) only when filters were offered. Verified by tests and through the real frontend.
Review: sandboxed apps — nothing needed in the backend: xdg-desktop-portal registers the returned host paths with the document portal for Flatpak/Snap callers (needs xdg-document-portal, which comes with xdg-desktop-portal). Untested here (no Flatpak test app). current_file from a sandbox may be a /run/user/…/doc path; Save then opens in that folder.
Minor (deferred): no wire to the app's window (xdg-foreign, spec §8: later meniscus change); the picker is a separate drop.
Minor (deferred): "Show: filter" cycles; there is no "All files" unless the app offers one.
Minor (deferred): accept_label drops every "_" (GTK mnemonics), also a literal one.
Minor (deferred): Recent in Save mode can't be saved into; double-click on a Recent bead in Save asks for a drop instead of saving next to it.
Minor (deferred): a Request object whose D-Bus call was dropped mid-way (connection lost) stays exported until the service leaves.
Untested: real clicks/keys in the picker (offscreen can't click; state + scene tests cover them), a Flatpak caller (document portal), Firefox/Electron/Claude's app on the Mac, the RPM build (pin not bumped), D-Bus activation from the .service file (the tests start the service themselves).
Final: suite 231 + 12 integration passed, 2 ignored; gate clean.
Independent review (coordinator): 4 important, 7 minor — all fixed red-first unless noted; gate clean each commit.
Review: fixed IMPORTANT stray stdout in --pick (driver chatter) spoiled the answer → --pick keeps a private CLOEXEC dup of stdout for the answer and points fd 1 at stderr (rustix, no unsafe); answers end with "end" and decode takes the last complete block, ignoring other lines — stray_lines_around_the_answer_are_ignored, complete_says_when_an_answer_is_in RED (didn't compile) → GREEN. Commit 5a6e061.
Review: fixed IMPORTANT the answer waited for window/GPU teardown → written and closed as soon as there is one (after save_seen); the service stops at a complete answer and ends a picker still there 3 s later — answered_at_once_even_if_the_picker_hangs_after RED (30 s) → GREEN; the_answer_is_sent_once_and_closed. Commit 5a6e061.
Review: fixed IMPORTANT the picker couldn't leave Home → Computer drop (/) and drives (/run/media/$USER/*) at Home in app and picker (no glow; put-in only where writable); Ctrl+L path field (~, relative from here; Open chooses a typed file, Save saves at a typed full path, asking if it exists); places outside Home ring through Computer — drives_and_the_computer_can_be_chosen, typed_paths_go_there, typed_paths_in_open_and_save, going_to_a_path_builds_the_rings, the_path_field_has_a_hint. Commit 9489a93 (Location::to in 4310502).
Review: fixed IMPORTANT current_folder ignored → Save: current_file › current_folder (a folder) › suggestion; Open/Folder start in current_folder when given, else Recent — save_suggestion_takes_the_apps_folder, the_apps_folder_is_where_it_starts. Commit 4310502. (Supersedes the F3 ruling "current_folder not used".)
Review: fixed minor early Close (zbus dispatches concurrently) — a bus watcher (MessageIterator) remembers Closes for unopened handles 2 s (not for handles that just ended); the request ends without a window — a_close_that_comes_before_the_request_is_honoured RED (hung) → GREEN. Close on a live request is left to its Request object (no double handling, Close always gets a reply). Commit 3242281.
Review: fixed minor frontend vanishing — the watcher matches NameOwnerChanged and ends that sender's requests (kills the picker) — the_picker_ends_when_the_frontend_goes_away (gdbus as the frontend, killed). Commit 3242281.
Review: fixed minor idle-exit race — after releasing the name it serves until nothing is open and no FileChooser call has come in for 1 s (calls seen by the watcher). No dedicated race test (timing); leaves_when_idle_but_never_mid_request still passes. Commit 3242281.
Review: fixed minor Enter while asking = Replace — save_asks_before_existing RED → GREEN. Commit 91b34e5.
Review: fixed minor hidden things only via Ctrl+H → "Show hidden"/"Hide hidden" beside the place's name (or below it), inside the oval — hidden_things_have_a_visible_toggle. Commit 9489a93.
Review: fixed minor (meniscus 37f26f7) --session runs `systemctl --user try-restart xdg-desktop-portal.service xdg-desktop-portal-gtk.service xdg-desktop-portal-wlr.service` after the environment export — portals_from_an_earlier_session_are_restarted_after_the_export (written with the code). meniscus gate clean; tty backend not run.
Review: fixed minor (safyre-os ed8d615) xdpw with no config picks the first chooser found (slurp, wmenu, wofi, rofi, bemenu, mew, fuzzel — fuzzel is installed, so it wouldn't fail) or any output; made explicit: /etc/xdg/xdg-desktop-portal-wlr/meniscus, chooser_type=dmenu, fuzzel with Safyre's config. Same -4 release; bats check added.
Review: verified again through the real xdg-desktop-portal 1.22 on a private bus (temporary hook: a stray stdout line, answer, then 10 s hang): Response (0, uris) arrived promptly. Screenshots: Home with Computer and "Show hidden"; Save starting in current_folder (Documents).
Review: suite 242 unit + 15 integration passed, 2 ignored.
```
