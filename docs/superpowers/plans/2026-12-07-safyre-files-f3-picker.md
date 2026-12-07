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
- [ ] tests: `glob_matches_star_question_class`, `globs2_case_insensitive_unless_cs`, `mime_wildcard_alias_subclass`, `filter_any_rule_matches`, `unknown_type_only_matches_octet_stream`. Implement; gate; commit `feat: file type filters (globs and mime types)`.

### Task 2: The request and the answer
- [ ] tests: `pick_round_trips_through_lines` (non-UTF-8 paths, newlines in titles), `answer_round_trips`, `garbage_answer_is_an_error`, `file_uri_percent_encodes`, `save_suggestion_installers_to_applications`, `save_suggestion_current_file_wins`, `save_files_never_name_an_existing_file`, `choices_answered_with_defaults`. Commit `feat: picker requests, answers and file URIs`.

### Task 3: Portal options
- [ ] tests: `open_options_parsed`, `folder_and_multiple`, `current_filter_alone_applies`, `current_filter_matched_into_list`, `byte_paths_strip_nul`, `wrong_types_ignored`, `results_have_uris_filter_choices`. Commit `feat: read portal options, build portal results`.

### Task 4: The D-Bus service
- [ ] tests (tests/portal.rs, private bus): `open_file_answers_uris`, `save_file_passes_name_and_suggestion`, `save_files_answers_one_uri_per_file`, `cancel_is_response_1`, `close_ends_with_2_and_kills_the_picker`, `two_requests_at_once`, `request_object_gone_after_answer`, `process_picker_speaks_the_line_protocol`, `broken_picker_is_response_2`. `main.rs --portal`. Commit `feat: the file chooser portal service`.

### Task 5: Picker state
- [ ] tests: `open_starts_on_recent`, `save_starts_on_suggestion_with_name`, `single_pick_replaces`, `multiple_picks`, `folder_mode_hides_files_and_picks_drops`, `choose_folder_with_nothing_picked_is_here`, `accept_needs_a_pick`, `save_asks_before_existing`, `save_refuses_folder_name`, `save_in_recent_refused`, `filter_hides_files_and_cycles`, `cancel_and_escape`, `nothing_moves_in_the_picker`, `double_click_chooses`. Commit `feat: picker mode`.

### Task 6: Picker scene, window and keys
- [ ] tests: `picker_pill_inside_oval_with_controls`, `overwrite_question_is_modal`, `no_put_in_or_cluster_in_picker`. app.rs `run_picker`, `--pick`. Offscreen shots (Open on Recent, folder, Save with name, overwrite question). Commit `feat: the picker window`.

### Task 7: Packaging
- [ ] safyre-files: `data/*.service`, `data/safyre.portal`; safyre-os: spec %install/%files (pin untouched), `config/portals/meniscus-portals.conf` in safyre-session + bats test. Commits in both repos.

### Task 8: Review
- [ ] Fresh-eyes review (portal conformance, Request lifetime, concurrency, closed window, sandboxed apps); fixes red-first; progress notes + ledger.

---

## Progress notes
