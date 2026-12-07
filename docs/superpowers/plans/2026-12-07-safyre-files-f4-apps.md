# Safyre Files F4 (Apps) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Applications becomes a place you can arrange and that installs and uninstalls: apps grouped into your own drops (kept in Safyre Files' config), an Install action for AppImage / `.flatpakref` / `.rpm`, the installed app glowing in Applications, the leftover installer thrown away (asked once, remembered), Uninstall only for what is safe to remove alone ("Part of the system" otherwise), `~/Applications` installers shown as dim "not installed" beads. Packaging: browsers ask where to save (Firefox, Vivaldi) and the meniscus session runs a polkit agent.

**Architecture:**
- `model/groups.rs` — `Groups`: group name → desktop ids, one TSV file `~/.config/safyre-files/app-groups.tsv`; missing or corrupt lines are ignored, saving is atomic.
- `model/install/` — everything that installs:
  - `run.rs` — `Runner` trait (`Cmd` = program + argument vector + timeout + cwd; never a shell), `SystemRunner` (std::process, stdout/stderr read on threads, killed at its timeout), `FakeRunner` for tests (scripted answers, records calls).
  - `mod.rs` — `Kind` (AppImage / FlatpakRef / Rpm by extension), `Paths` (all folders injected: applications dir, managed AppImage dir, ledger, flatpak user exports), `Record` / `Ledger` (`installed.tsv`: what Safyre installed), `Settings` (`remove-installers`), `removal(app)` (what Uninstall may do), `install()` / `uninstall()` dispatch.
  - `appimage.rs`, `flatpak.rs`, `rpm.rs` — one backend each.
- `worker.rs` — app jobs run on their own thread (an rpm install can take minutes; moves keep working), reporting `AppProgress` / `AppDone` through the same channel.
- `state/apps.rs` — Applications with groups and installers; group moves; Install / Uninstall; the two questions.
- `scene.rs` — Install / Uninstall / "Part of the system" in the menu, dim installer beads, "Installing 40%" on the bead, the questions.

**Tech Stack:** as F3; no new crates.

**Spec:** /home/safyre/safyre-os/docs/superpowers/specs/2026-12-07-safyre-files-design.md (§6 Applications, §12 polkit and browsers)

## Global Constraints

- **Tests never install or uninstall anything.** Every command goes through a `Runner`; tests use `FakeRunner`. The only real commands in tests are read-only: `unsquashfs`/`mksquashfs` on files in a tempdir (skipped when missing), `rpm -qp` on a non-package.
- Tests never touch the real `~/Applications`, `~/.local/share/applications`, `~/.config`, or browser profiles: every path comes from `Paths` / a temp `HOME`.
- Arguments are always a vector (`Command::args`), never a shell string. Every path passed is absolute (never starts with `-`); flatpak ids and rpm names are checked against a strict character set first.
- AppImages are untrusted: copied into the managed folder under a Safyre-made name (`[a-z0-9-]`), made executable, then only the copy is opened. Icon and `.desktop` come from `unsquashfs -o <offset>` (reads, never runs it); only if that fails, `<copy> --appimage-extract <pattern>` in a fresh folder with a 60 s timeout. Only top-level `*.desktop`, `.DirIcon` and icon files are taken out, symlinks followed only inside the extracted tree. The `.desktop` Safyre writes holds only Name/Comment/Categories (cleaned) and its own Exec/TryExec/Icon.
- Uninstall only for: AppImages Safyre installed, `--user` Flatpaks, RPMs/Flatpaks recorded as installed by Safyre. An RPM is removed only if `rpm -e --test` passes (nothing needs it) and the unprivileged `dnf remove --assumeno --no-autoremove` would remove exactly that one package; then `pkexec dnf remove -y --no-autoremove <name>`. An RPM that was already installed before Safyre installed the file is not recorded (an upgrade isn't ours to remove).
- Everything drawn stays inside the inscribed oval; black, white and grey only.
- Commit gate: `set -o pipefail; cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test`, `CARGO_BUILD_JOBS=2`. Commit messages end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.

## Review Focus

- Never uninstalling system packages (Task 2 `removal`, Task 4 rpm checks).
- Untrusted AppImage / flatpakref / rpm: names with spaces, quotes, `$`, newlines, leading `-`; symlinks out of the extracted tree; huge files (Tasks 3–4).
- Grouping persistence: missing / corrupt config, an app uninstalled while grouped (Task 1, Task 6).

---

## File Structure

```
src/model/groups.rs          # Groups: load/save/add/rename/remove/put
src/model/install/mod.rs     # Kind, Paths, Record, Ledger, Settings, removal(), install(), uninstall()
src/model/install/run.rs     # Cmd, Finished, Runner, SystemRunner, FakeRunner, percent()
src/model/install/appimage.rs
src/model/install/flatpak.rs
src/model/install/rpm.rs
src/model/apps.rs            # App.flatpak (X-Flatpak)
src/worker.rs                # app jobs on their own thread
src/state/apps.rs            # Applications: groups, installers, Install/Uninstall, questions
src/scene.rs                 # menu, dim beads, progress on the bead, questions
src/app.rs                   # wiring: real paths, reload apps, Effect::App
data/browsers/*.json         # Firefox and Vivaldi policies (packaged by safyre-os)
```

### Task 1: App groups
- [ ] tests: `missing_file_is_no_groups`, `corrupt_lines_are_skipped`, `round_trips_with_empty_groups`, `put_moves_between_groups_and_back_out`, `names_must_be_new_and_plain`, `rename_and_remove_keep_the_apps`. Commit `feat: app groups, kept in Safyre Files' config`.

### Task 2: Installers, records, what may be uninstalled
- [ ] tests: `installer_kinds_by_extension`, `ledger_round_trips_odd_paths`, `ledger_ignores_corrupt_lines`, `settings_remember_the_answer`, `only_safe_things_are_removable` (system rpm app, Safyre's own, a system Flatpak → System; user Flatpak, recorded AppImage/RPM → Removable). Commit `feat: what Safyre installed, and what it may uninstall`.

### Task 3: Command runner and AppImages
- [ ] tests: `system_runner_passes_arguments_verbatim`, `system_runner_times_out`, `percent_parses_progress`, `squashfs_offset_from_elf_header`, `appimage_install_copies_extracts_and_writes_desktop` (fake), `appimage_names_with_quotes_and_spaces_are_safe`, `symlinks_out_of_the_tree_are_not_followed`, `falls_back_to_appimage_extract_with_timeout`, `appimage_uninstall_removes_only_its_files`, `real_unsquashfs_reads_a_made_appimage` (mksquashfs, skipped when missing). Commit `feat: install and uninstall AppImages`.

### Task 4: Flatpak and RPM
- [ ] tests: `flatpakref_parsed_and_checked`, `flatpak_install_user_from_file`, `flatpak_uninstall_user`, `rpm_install_via_pkexec_dnf`, `rpm_already_installed_is_not_recorded`, `rpm_uninstall_refused_when_needed`, `rpm_uninstall_refused_when_dnf_takes_more`, `rpm_uninstall_runs_when_alone`, `pkexec_cancel_and_no_agent_explained`, `rpm_qp_on_a_non_package_fails_cleanly` (real, read-only). Commit `feat: install and uninstall Flatpaks and RPMs`.

### Task 5: App jobs off the UI thread
- [ ] tests: `app_job_runs_off_thread_with_progress`, `app_job_panic_is_reported`. Commit `feat: installs run off the window's thread`.

### Task 6: Applications with groups and installers
- [ ] tests: `applications_show_groups_then_apps`, `installers_in_applications_are_dim`, `installed_installers_are_not_shown`, `group_apps_as_one_drop`, `put_apps_in_a_group_and_back_out`, `new_empty_group`, `rename_and_remove_a_group`, `uninstalled_app_leaves_its_group_quietly`, `apps_still_stay_in_applications`, `installers_placed_in_applications_go_to_the_folder`, `real_applications_folder_not_doubled_at_home`. Commit `feat: group apps into your own drops`.

### Task 7: Install and Uninstall in the app
- [ ] tests: `install_offered_for_one_installer`, `install_runs_off_thread_and_marks_busy`, `installed_app_glows_and_installer_question_asked_once`, `remembered_answer_throws_installer_away`, `uninstall_asks_first`, `system_app_says_part_of_the_system`, `failed_install_says_why`, `double_click_dim_installer_installs`. Commit `feat: Install and Uninstall`.

### Task 8: Scene and window
- [ ] tests: `menu_offers_install_uninstall_or_system`, `dim_installer_beads`, `progress_on_the_bead`, `install_questions_are_modal_and_inside_oval`. app.rs: real `Paths`, app reload source, `Effect::App`. Offscreen shots. Commit `feat: Applications in the window`.

### Task 9: Packaging
- [ ] safyre-files: `data/browsers/firefox-policies.json` (`browser.download.useDownloadDir` default false, portal file picker default on), `data/browsers/vivaldi-policies.json` (`PromptForDownloadLocation`). safyre-os: safyre-files spec installs them (`/etc/firefox/policies/policies.json`, `/etc/vivaldi/policies/managed/safyre-files.json`), Requires squashfs-tools; safyre-session Requires polkit-kde, niri starts the agent; meniscus `--session` starts it. Lockstep -5. bats.

### Task 10: Review
- [ ] Fresh-eyes review (system packages, untrusted installers, grouping persistence); fixes red-first; progress notes + ledger.

---
