# Safyre Files F5 (Extras) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** the three extras of spec §9 / §11: **Open with…** (choose the app for a file, optionally make it the default in `mimeapps.list`), **Peek** (a quick look at a picture, PDF or text file without opening an app) and **type-anywhere search** (typing lights matching drops through all rings; Enter flies to the chosen one).

**Architecture:**
- `model/apps.rs` — `App.mime` (`MimeType=`); `exec_with(exec, file)`: an `Exec=` line with `%f/%F/%u/%U` filled in by the file (an argument of its own, never a shell).
- `model/openwith.rs` — which apps take a file (by its type from shared-mime-info, names only), the current default (the `mimeapps.list` chain), and writing a new default into the user's `mimeapps.list` (every other line kept, written atomically).
- `model/search.rs` — an index of names under Home (and under the folder you're in when it is outside Home): no dot folders unless shown, no build/cache trees, links not followed, bounded entries/depth/time; ranking (whole name, start, word start, anywhere; folders and nearer first).
- `model/peek.rs` — what a file looks like inside: text (first 64 KiB, first lines, control and bidi characters removed), a picture (PNG, JPEG, SVG decoded in-process with size limits, scaled down), a PDF's first page (`pdftoppm` through the `Runner`, timeout, a private folder, its PNG decoded with the same limits), else "can't peek".
- `worker.rs` — the search index and peeks are made on threads of their own and reported back (`Report::Indexed`, `Report::Peeked`).
- `state.rs` (+ `state/extras.rs`) — `OpenWith`, `Search`, `PeekView`; actions; keys reach them through `app.rs`.
- `scene.rs` / `render` — the Open with list, the search pill and lit/dimmed items, the peek pill with a picture (`Item::Picture`, drawn in its own colours) or left-aligned text lines (`Item::Line`).

**Tech Stack:** as F4, plus `zune-jpeg` (pure Rust JPEG decoder) for JPEG peeks. Runtime: `pdftoppm` (poppler-utils) for PDF peeks.

**Spec:** /home/safyre/safyre-os/docs/superpowers/specs/2026-12-07-safyre-files-design.md (§9 Open with, Peek, type-anywhere search; §11 F5)

## Global Constraints

- Peek never runs anything a file holds. Pictures are decoded in-process by Rust decoders with limits (file size, width × height checked before decoding); PDFs are drawn by `pdftoppm` (a program and argument vector, never a shell, absolute path, a timeout, output into a private folder that is removed). Only regular files are opened (non-blocking, so a FIFO never hangs the window). Text is read up to 64 KiB.
- Tests never open real apps, never touch the real home or the real `mimeapps.list`: every path is injected / a temp dir; `pdftoppm` in tests goes through `FakeRunner` (one real read-only run on a made PDF, skipped when missing).
- Open with launches with an argument vector (`Exec=` parsed, field codes filled with the file as one argument).
- Typing never renames (spec §9); plain typing is search; the Save picker's name field keeps the keyboard.
- Everything drawn stays inside the inscribed oval; the interface is black, white and grey.
- Commit gate: `set -euo pipefail; CARGO_BUILD_JOBS=2 cargo fmt --check && CARGO_BUILD_JOBS=2 cargo clippy --all-targets -- -D warnings && CARGO_BUILD_JOBS=2 cargo test`. Commit messages end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.

---

### Task 1: Open with — model
- [ ] tests: `parses_mime_types`, `exec_with_fills_field_codes`, `exec_with_appends_when_no_code`, `exec_with_keeps_odd_names_whole`, `apps_for_a_type_default_first`, `subclasses_and_unknown_types`, `default_read_from_the_chain`, `set_default_keeps_other_lines`, `set_default_adds_the_section`. Commit `feat: which apps open a file, and making one the default`.

### Task 2: Open with — in the window
- [ ] tests: `open_with_offered_for_one_file`, `open_with_lists_apps_and_opens`, `open_with_can_make_default`, `open_with_all_apps_and_more`, `open_with_terminal_app`, scene `open_with_is_modal_and_inside_oval`. Commit `feat: Open with…`.

### Task 3: Search — model
- [ ] tests: `index_skips_dot_build_and_links`, `index_is_bounded`, `rank_whole_start_word_anywhere`, `rank_prefers_folders_and_near`. Commit `feat: an index of names to search`.

### Task 4: Search — in the window
- [ ] tests: `typing_starts_search_and_asks_for_index`, `matches_light_and_others_dim`, `enter_flies_to_folder`, `enter_flies_to_file_s_folder_and_lights_it`, `arrows_choose`, `erase_and_escape`, `search_never_while_a_field_or_question_is_open`, scene `search_pill_inside_oval`. Commit `feat: type-anywhere search`.

### Task 5: Peek — model
- [ ] tests: `text_peek_is_bounded_and_clean`, `binary_is_not_text`, `png_peek_scaled_down`, `huge_png_refused_before_decoding`, `jpeg_peek`, `svg_peek_no_external_files`, `pdf_peek_through_runner`, `pdf_failure_says_so`, `fifo_never_blocks`, `real_pdftoppm_reads_a_made_pdf` (skipped when missing). Commit `feat: what Peek shows`.

### Task 6: Peek — in the window
- [ ] tests: `space_peeks_bead_under_pointer` (state: `Peek(Some(i))`), `peek_from_the_menu`, `peek_report_only_for_the_open_peek`, `any_click_or_escape_closes_peek`, scene `peek_shows_picture_or_lines_inside_oval`. Worker `peek_runs_off_thread`. Commit `feat: Peek`.

### Task 7: Look and review
- [ ] Offscreen shots (temporary HOME); fresh-eyes review (untrusted names/content, the real home/mimeapps.list never touched); progress notes + ledger.

---

## Progress notes

Ledger:

```
# ledger — plan: /home/safyre/safyre-files/docs/superpowers/plans/2026-12-07-safyre-files-f5-extras.md
Pre-flight: spec §9, §11 read; F4 plan/ledger read; code read (state, scene, app, worker, render, apps, mime). Base 63363cd, 309 unit + 15 integration, 2 ignored.
Pre-flight (system): pdftoppm 26.08 (poppler-utils) installed; zune-jpeg 0.4.21 in the local cargo registry.
```
