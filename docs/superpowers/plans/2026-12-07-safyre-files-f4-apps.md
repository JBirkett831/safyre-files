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
- [x] tests: `missing_file_is_no_groups`, `corrupt_lines_are_skipped`, `round_trips_with_empty_groups`, `put_moves_between_groups_and_back_out`, `names_must_be_new_and_plain`, `rename_and_remove_keep_the_apps`. Commit `feat: app groups, kept in Safyre Files' config`.

### Task 2: Installers, records, what may be uninstalled
- [x] tests: `installer_kinds_by_extension`, `ledger_round_trips_odd_paths`, `ledger_ignores_corrupt_lines`, `settings_remember_the_answer`, `only_safe_things_are_removable` (system rpm app, Safyre's own, a system Flatpak → System; user Flatpak, recorded AppImage/RPM → Removable). Commit `feat: what Safyre installed, and what it may uninstall`.

### Task 3: Command runner and AppImages
- [x] tests: `system_runner_passes_arguments_verbatim`, `system_runner_times_out`, `percent_parses_progress`, `squashfs_offset_from_elf_header`, `appimage_install_copies_extracts_and_writes_desktop` (fake), `appimage_names_with_quotes_and_spaces_are_safe`, `symlinks_out_of_the_tree_are_not_followed`, `falls_back_to_appimage_extract_with_timeout`, `appimage_uninstall_removes_only_its_files`, `real_unsquashfs_reads_a_made_appimage` (mksquashfs, skipped when missing). Commit `feat: install and uninstall AppImages`.

### Task 4: Flatpak and RPM
- [x] tests: `flatpakref_parsed_and_checked`, `flatpak_install_user_from_file`, `flatpak_uninstall_user`, `rpm_install_via_pkexec_dnf`, `rpm_already_installed_is_not_recorded`, `rpm_uninstall_refused_when_needed`, `rpm_uninstall_refused_when_dnf_takes_more`, `rpm_uninstall_runs_when_alone`, `pkexec_cancel_and_no_agent_explained`, `rpm_qp_on_a_non_package_fails_cleanly` (real, read-only). Commit `feat: install and uninstall Flatpaks and RPMs`.

### Task 5: App jobs off the UI thread
- [x] tests: `app_job_runs_off_thread_with_progress`, `app_job_panic_is_reported`. Commit `feat: installs run off the window's thread`.

### Task 6: Applications with groups and installers
- [x] tests: `applications_show_groups_then_apps`, `installers_in_applications_are_dim`, `installed_installers_are_not_shown`, `group_apps_as_one_drop`, `put_apps_in_a_group_and_back_out`, `new_empty_group`, `rename_and_remove_a_group`, `uninstalled_app_leaves_its_group_quietly`, `apps_still_stay_in_applications`, `installers_placed_in_applications_go_to_the_folder`, `real_applications_folder_not_doubled_at_home`. Commit `feat: group apps into your own drops`.

### Task 7: Install and Uninstall in the app
- [x] tests: `install_offered_for_one_installer`, `install_runs_off_thread_and_marks_busy`, `installed_app_glows_and_installer_question_asked_once`, `remembered_answer_throws_installer_away`, `uninstall_asks_first`, `system_app_says_part_of_the_system`, `failed_install_says_why`, `double_click_dim_installer_installs`. Commit `feat: Install and Uninstall`.

### Task 8: Scene and window
- [x] tests: `menu_offers_install_uninstall_or_system`, `dim_installer_beads`, `progress_on_the_bead`, `install_questions_are_modal_and_inside_oval`. app.rs: real `Paths`, app reload source, `Effect::App`. Offscreen shots. Commit `feat: Applications in the window`.

### Task 9: Packaging
- [x] safyre-files: `data/browsers/firefox-policies.json` (`browser.download.useDownloadDir` default false, portal file picker default on), `data/browsers/vivaldi-policies.json` (`PromptForDownloadLocation`). safyre-os: safyre-files spec installs them (`/etc/firefox/policies/policies.json`, `/etc/vivaldi/policies/managed/safyre-files.json`), Requires squashfs-tools; safyre-session Requires polkit-kde, niri starts the agent; meniscus `--session` starts it. Lockstep -5. bats.

### Task 10: Review
- [x] Fresh-eyes review (system packages, untrusted installers, grouping persistence); fixes red-first; progress notes + ledger.

---

## Progress notes

Tasks 1–10 done 2026-12-07 (owner: proceed without their testing, ask nothing). Committed locally on main in safyre-files, safyre-os and meniscus; nothing pushed. The safyre-files and meniscus pins in safyre-os are unchanged: the browser policies (`data/browsers/`) and the meniscus polkit helper arrive with the next pin bumps.

What the owner should try on the Mac (F4 check), after installing the packages and logging into the meniscus session: download an AppImage (Firefox now asks where to save; Save suggests Applications) → it shows faint in Applications → double-click it (or carry it, Install) → its bead says "Installing…", then the app glows in Applications and in the half-ring; answer "Throw installers away once installed?" once. Carry the app, Uninstall → "Uninstall “X”?" → gone. Carry Firefox → "Part of the system". Install an `.rpm` → the KDE password window appears (polkit agent). Carry two apps, click an empty spot in Applications, "As one drop…", name it "Games"; rename it (F2), Remove drop (apps stay).

Ledger:

```
# SDD ledger — plan: /home/safyre/safyre-files/docs/superpowers/plans/2026-12-07-safyre-files-f4-apps.md
Pre-flight: spec §6, §12 read; F1–F3 plans/ledgers and code read (state, scene, app, worker, apps, picker). Base 3b31e60 (F3), 242 unit + 15 integration.
Pre-flight (system): meniscus --session starts no polkit agent (helpers: xwayland-satellite, mako, swayidle, systemd-inhibit); niri config none either. polkit-kde 6.8.4 installed (/usr/libexec/kf6/polkit-kde-authentication-agent-1; its autostart is OnlyShowIn=KDE); lxpolkit, mate-polkit, hyprpolkitagent, polkit-gnome not installed. squashfs-tools 4.7.4 (unsquashfs -o offset, -f, -n, exit 2 = non-fatal), dnf5 5.4.9 (/usr/bin/dnf → dnf5), flatpak 1.18.6 (--user, --from, --noninteractive).
Pre-flight (read-only checks): `rpm -e --test <pkg>` works unprivileged (rc 1 + "Failed dependencies" when needed; rc 0 for a leaf). `dnf5 remove --assumeno --no-autoremove tree` works unprivileged: "Transaction Summary:\n Removing: 1 package … Operation aborted by the user." Nothing was installed or removed.
Pre-flight (browsers): Firefox 161 (Fedora aarch64) reads SysConfD/policies/policies.json first (EnterprisePoliciesParent: MOZ_SYSTEM_POLICIES on Linux), SysConfD = /etc/firefox (firefox owns /etc/firefox/pref), else /usr/lib64/firefox/distribution (Fedora ships only distribution.ini there). PromptForDownloadLocation locks browser.download.useDownloadDir; the Preferences policy allows "browser." and "widget." with Status "default". Vivaldi 8.3: the binary names /etc/vivaldi/policies (Chromium layout: managed/, recommended/).
Ruling: work on main in ~/safyre-files, ~/safyre-os and ~/meniscus, small commits, no push; safyre-files/meniscus pins left alone — coordinator's instruction.
Ruling (Claude's call): groups are one level deep (drops in Applications hold apps, not drops); kept in ~/.config/safyre-files/app-groups.tsv (group<TAB>desktop id; an empty-id line keeps empty groups). Uninstalled apps keep their line (they return to their drop if reinstalled) but aren't shown. Remove drop: the drop goes, its apps return to Applications; Trash never removes a drop.
Ruling (Claude's call): the real ~/Applications folder is not shown as a second "Applications" at Home; its installers appear in the Applications drop as faint beads (other files there aren't shown). Installers placed into Applications (one by one) move into ~/Applications; files that aren't installers are refused ("Only apps live in Applications").
Ruling (Claude's call): Install = the carried menu's Install for one installer anywhere (not in the Trash), or double-click a faint installer in Applications. Double-clicking an installer elsewhere still opens it with xdg-open (no hidden installs).
Ruling (Claude's call): AppImages: copied (never moved) to ~/.local/share/safyre-files/appimages/<slug>.AppImage, slug = [a-z0-9-] from the file name, so Exec="…" needs no escaping (a home path with " ` $ \ % or control characters refuses). The .desktop is read with unsquashfs at the ELF-computed offset (never runs the AppImage); only if that fails, the copy's own --appimage-extract runs (60 s, own process group killed at timeout, cwd a fresh folder). Only top-level *.desktop, .DirIcon and <Icon>.png/svg; links followed only inside the tree (canonicalised result must stay under it); icons ≤ 2 MiB with PNG/SVG magic. Safyre's entry keeps Name/Comment/Categories (cleaned) + its own Exec/TryExec/Icon + X-Safyre-Installed.
Ruling (Claude's call): RPMs: name from `rpm -qp`; if the package was already installed (an upgrade), it is installed but NOT recorded, so it stays "Part of the system". Uninstall: recorded + `rpm -e --test` passes + unprivileged dnf dry run removes exactly that one package → `pkexec /usr/bin/dnf remove -y --no-autoremove <name>`. Names beginning "safyre"/"meniscus" never. pkexec 126 → "cancelled", 127 + "authentication agent" → "no polkit agent is running".
Ruling (Claude's call): Flatpaks: `flatpak install --user --noninteractive -y --from <ref>`; every --user Flatpak export is removable (`flatpak uninstall --user --noninteractive -y <id>`, id from X-Flatpak or the file name, checked); system Flatpaks never.
Ruling (Claude's call): "Leftover installer removed" = moved to the Trash (30 days), after the first install's question "Installed. Throw installers away once installed? Yes, always / No, keep them" (~/.config/safyre-files/settings). Escape closes it without remembering (asked again next time).
Ruling (Claude's call): Uninstall asks once ("Uninstall “X”? Uninstall / Keep it"); "Part of the system" sits in the menu where Uninstall would be and, clicked, says so.
Ruling (Claude's call): installs run on their own thread (moves go on meanwhile), one install at a time; progress = the last "NN%" the installer prints (dnf/flatpak) or the copy (AppImage), shown on the bead and in the cluster.
Ruling (Claude's call): browsers — Firefox: Preferences policy, browser.download.useDownloadDir=false and widget.use-xdg-desktop-portal.file-picker=1, both Status "default" (the owner can change them in Settings; PromptForDownloadLocation would lock it). Vivaldi: managed PromptForDownloadLocation=true (Chromium offers no default-only form for it, as far as known). Installed by the safyre-files package (/etc/firefox/policies/policies.json, /etc/vivaldi/policies/managed/safyre-files.json, %config(noreplace)).
Ruling (Claude's call): polkit agent = polkit-kde (installed, Qt/Wayland). meniscus --session starts it as a helper when the binary exists (meniscus 03ab534); niri's config spawns it; safyre-session Requires polkit-kde. Lockstep packages to 0.1.0-5.
Task 1: complete (commit 67f7cc5; plan committed with it). TDD deviation: tests written with the code (7 passed first run).
Tasks 2–4: complete as one commit (aa29e3f; mod.rs links the three backends). TDD deviation: written with the code; 1 real failure (last_words took stdout before stderr) fixed. Mutation checks: dropping `rpm -e --test` fails rpm_uninstall_refused_when_needed; removes_only → true fails rpm_uninstall_refused_when_dnf_takes_more; dropping the canonical-path check fails symlinks_out_of_the_tree_are_not_followed. Real (read-only, tempdir) checks: mksquashfs-made AppImage (/usr/bin/true + squashfs) installed through real unsquashfs; `rpm -qp` on a non-package; printf/pwd/sh for argument passing and the process-group timeout.
Task 5: complete (b440722; first commit c3a5737 went in with a clippy failure — my command chain didn't stop — amended to b440722 with the fix: Report::AppDone boxed).
Task 6: complete (8fa4107, 11 tests; red: 1 test bug (pick order), then 2 old tests showed Applications/the Applications drop accepting anything → accepts/empty_spot only for apps/installers).
Task 7: complete (55548d6, 8 tests, passed first run — written after the code; mutation: dropping the question guard fails 3, System→Remove fails system_app_says_part_of_the_system).
Task 8: complete (5cd2715, 3 scene tests). Offscreen shots with a temporary HOME and a temporary env hook (not committed): Applications with "Make"/"Games" drops and two faint installers, "Installing 42%" on the bead, the throw-away question, "Part of the system" menu, inside "Make", Home with one Applications drop.
Task 9: complete (safyre-files d1aabcb; meniscus 03ab534 — gate clean, 129 lib tests; safyre-os 4c961f7 — make lint clean, niri validate OK, bats tests/scripts 46/46 incl. lockstep). Package tests (podman) not run.
Review (self, fresh eyes): 3 fixed red-first, notes below.
Review: fixed IMPORTANT an Icon= value like "-ls" in an AppImage's .desktop became an unsquashfs argument after the filesystem (could be read as an option) — names_inside_never_become_options RED → GREEN; patterns starting with "-" are dropped. Commit 9ebeb91 (first commit a364d24 again went in with a clippy failure, amended).
Review: fixed IMPORTANT two windows: each saved its own stale ledger/groups, so one window's install record (and with it Uninstall) could vanish — another_windows_changes_are_kept RED → GREEN; both are read again right before each change. Commit 8f7dbcb.
Review: fixed minor closing the window mid-install: the install thread died with the process (dnf itself carries on) and nothing was recorded → the app said "Part of the system". The window now waits for the running install after closing and records it (follow-up question/trash skipped). No dedicated test (event loop); Worker::recv_timeout tested. Commit 8f7dbcb.
Review: system packages — Uninstall is reachable only through removal(): a ledger record whose desktop id matches AND whose shown .desktop is where that kind installs it (AppImage: Safyre's own entry; Flatpak: user exports; RPM: /usr/share/applications), or a user Flatpak export. RPMs that were already there are never recorded. The rpm path needs rpm -e --test + a one-package dry run + polkit password. A hand-edited ledger could name a system package; the dependency checks and the password still stand (accepted: the ledger is the user's own file).
Review: untrusted input — every command is Command::args (no shell); file paths are canonical absolute paths (never start with "-"); flatpak ids/rpm names/slugs/desktop ids are checked against strict character sets before use or when read back; Exec contains only Safyre's own path; .desktop values are stripped of control characters and backslashes.
Minor (deferred): a hostile AppImage's squashfs could hold a huge top-level .desktop/icon; unsquashfs writes it (≤ 60 s) into Safyre's folder before the size check; the extract folder is removed right after.
Minor (deferred): the --appimage-extract fallback runs the AppImage's own runtime (sandbox-less) when unsquashfs can't read it (e.g. dwarfs AppImages); spec allows it, with timeout and process-group kill.
Minor (deferred): an RPM installed elsewhere, or an AppImage installed from Downloads then its installer moved into ~/Applications, still shows a faint "not installed" bead (matching is by the installer's path).
Minor (deferred): unsigned local RPMs install (dnf's local-file default); the polkit password is the consent.
Minor (deferred): dim installers in Applications can't be renamed there (Rename needs a real folder you're in).
Untested: anything that really installs/uninstalls (by rule: tests use FakeRunner), the polkit-kde agent under meniscus/niri, pkexec's dialog, Firefox/Vivaldi reading the policies, Vivaldi using the portal picker, real clicks (offscreen can't click; state + scene tests cover them), package builds (pins not bumped).
Final: suite 302 unit + 15 integration passed, 2 ignored; gate clean.
Independent review (coordinator): 1 critical, 3 important, 5 minor — all fixed; red first where noted. The gate script now stops on any failure (set -euo pipefail, commit only after GATE_OK).
Review: fixed CRITICAL (safyre-os) the browser policies' %dir/%config lines had landed in %install (`%dir: command not found`) → moved to %files; safyre-files Release 0.4 with a changelog entry. Built for real: see the package build line below.
Review: fixed IMPORTANT an .rpm that Obsoletes/replaces/removes/downgrades system packages would have gone in with dnf install -y → unprivileged `dnf install --assumeno` first; only Installing (+ new dependencies) and upgrading/reinstalling the package itself pass; anything else or unexpected words refuse before pkexec — rpm_install_refused_when_it_would_take_anything_away RED (didn't compile) → GREEN. Format checked against dnf5's real dry run of a local rpm on this Mac (sl; and "Nothing to do." for one already installed).
Review: fixed IMPORTANT uninstall's dry run could go stale while the password window was open, and dnf remove -y takes dependents → the root step is `pkexec /usr/bin/rpm -e <name>` (refuses if anything needs it), after the same checks — rpm_uninstall_runs_rpm_e_as_root RED → GREEN.
Review: fixed IMPORTANT the --appimage-extract fallback ran the AppImage's own code → removed; AppImage magic (AI\x02 at byte 8) and "hsqs" at the offset required ("Not an AppImage"); unreadable squashfs → installed with its file name and Icon=application-x-executable — unreadable_squashfs_installs_without_metadata, not_an_appimage_is_refused_and_leaves_nothing, squashfs_offset_from_elf_header RED → GREEN. Supersedes the F4 ruling on the fallback.
Review: fixed minor Vivaldi policy → /etc/vivaldi/policies/recommended (user can change it). Supersedes the "managed" ruling. Untested whether Vivaldi honours PromptForDownloadLocation as recommended.
Review: fixed minor .flatpakref Name= given twice: the last counts (GKeyFile/flatpak semantics), so what is recorded is what flatpak installs — flatpakref_parsed_and_checked RED → GREEN.
Review: fixed minor temporary files: installed.tsv, app-groups.tsv, settings and known-apps.tsv are written through write_atomic (.<name>.<pid>-<n>.tmp); the AppImage copy is .<slug>.<pid>-<n>.partial and is renamed with rename_noreplace (never over another window's copy); the extract folder is per process — saving_uses_a_temporary_file_of_its_own (mutation-checked: written before its test).
Review: fixed minor extraction took whole subtrees when a *.desktop/.DirIcon match was a folder → `unsquashfs -lln` lists first; only single regular files of listed size (≤ 64 KiB entry, ≤ 2 MiB icon, ≤ 4 MiB in all) are taken out, by exact plain path (no -, *, ?, [, ], \); links resolved within the listing; a listing naming a path twice (a forged line) is not trusted — directories_and_big_files_are_not_extracted, a_listing_naming_a_path_twice_is_not_trusted RED → GREEN; real unsquashfs test now has an a.desktop folder with 1 MiB inside, not taken out.
Review: fixed minor RPM records carry the package's INSTALLTID; Uninstall is offered only for records that have one, and the worker refuses if `rpm -q --qf %{INSTALLTID}` no longer matches (reinstalled/upgraded elsewhere, or two versions) — rpm_without_its_install_transaction_is_not_removable (mutation-checked), rpm_uninstall_refused_when_reinstalled_elsewhere RED → GREEN. installed.tsv gains a field (kind, key, desktops, tid, from); F4 never shipped, so no old lines to read.
Note for the owner: because /etc/firefox/policies/policies.json exists, Firefox shows "Your browser is being managed by your organization" (in the menu and in Settings). Nothing is locked: both preferences are defaults you can change in Settings → General → Downloads ("Always ask you where to save files").
Review: suite 309 unit + 15 integration passed, 2 ignored; gate clean.
```
