# Safyre Files

The file manager of [Safyre OS](https://github.com/JBirkett831/safyre-os):
folders are water drops holding drops, files are beads. You zoom into a
folder by clicking it, and every folder you came through stays as a ring
around you, so you always know where you are. New things glow for three
days. Recent shows what was made or changed lately anywhere in your home
folder, and Applications holds every app on the computer.

Design: `docs/` in safyre-os, `specs/2026-12-07-safyre-files-design.md`.

## Use

    safyre-files [FOLDER]

- click a drop: go into that folder; click a ring: go back out to it
- double-click a bead (or Enter on it): open it
- Backspace / Esc: one folder out; Ctrl+H: show hidden files
- scroll: more of a big folder
- type anywhere: search. Drops whose names match light up (and, softer,
  drops holding a match somewhere inside); a list shows where they are.
  Enter (or a click on one) flies there; arrows choose; Esc ends it
- Space on a bead: Peek, a quick look at a picture (PNG, JPEG, SVG), a
  PDF's first page (drawn by `pdftoppm`) or the start of a text file,
  without opening an app; Space, Esc or a click closes it
- carry one file: Peek, or Open with… (the apps for its type; "Always use
  it" makes the choice the default in `~/.config/mimeapps.list`)

## The picker

Safyre Files is also the system Open / Save / Choose-folder picker in the
meniscus session: `safyre-files --portal` is an
`org.freedesktop.impl.portal.FileChooser` backend on the session bus (started
by D-Bus from `data/org.freedesktop.impl.portal.desktop.safyre.service`;
`data/safyre.portal` tells xdg-desktop-portal about it). Each request opens a
picker drop (`safyre-files --pick`, request on stdin, answer on stdout).
Open and Choose folder start on Recent; Save starts in Downloads, or in
`~/Applications` for installers, with the name ready to type. In Open and
Choose folder, typing searches and Space peeks, as in the window.

## Applications

Applications shows every app; you can group apps into your own drops
(kept in `~/.config/safyre-files/app-groups.tsv`). Carry one installer
(AppImage, `.flatpakref`, `.rpm`) and choose Install: AppImages are copied
to `~/.local/share/safyre-files/appimages` with a `.desktop` entry (read
out with `unsquashfs`, never run); Flatpaks go in with `flatpak install
--user`; RPMs with `pkexec dnf install` (needs a polkit agent), only
when dnf's dry run shows nothing else removed or replaced. What
Safyre installed is written down in `~/.config/safyre-files/installed.tsv`;
Uninstall is offered only for those (an RPM: still from the same install,
nothing needing it, removed with `rpm -e`), and for your own Flatpaks. Installers
saved into `~/Applications` show as faint beads.

`data/browsers/` holds browser policies (Firefox, Vivaldi) that make them
ask where to save each download, so the picker comes up; safyre-os
installs them.

## Build

    cargo build --release

Needs a Wayland session with OpenGL ES 3, and the Inter font
(`rsms-inter-fonts`) for its names, and `pdftoppm` (poppler-utils) to
peek at PDFs. MIT licensed.
