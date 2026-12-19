<p align="center"><img src="docs/logo.png" alt="CakeFS logo" width="160"></p>

# CakeFS

**CakeFS is a fast terminal file manager and disk-usage viewer (Storage) for Arch Linux, written in Rust.**

![License: MIT](https://img.shields.io/badge/license-MIT-pink)
![Platform: Linux](https://img.shields.io/badge/platform-Linux-informational)
![Rust edition 2024](https://img.shields.io/badge/rust-edition%202024-orange)
![Status: beta](https://img.shields.io/badge/status-beta-yellow)

<p align="center">
<img src="docs/files.png" alt="The Files view" width="48%"> <img src="docs/storage.png" alt="The Storage view" width="48%">
</p>

## Why CakeFS

- The Files view lists the folder you are in and never walks its subfolders. It has a sidebar, a preview pane and a terminal here, and `Tab` switches to Storage.
- It scans fast: `cakefs -s FOLDER` totals a tree of 200,000 files in 70 ms, where `du -s` needs 271 ms. The scanner spreads the work over all your cores, and Storage fills in while the scan runs.
- Deleting goes to the trash by default. Every action is written to the log before it happens. `--dry-run` shows what would happen without changing anything, and `u` undoes the last trash, rename or move. Permanent deletion is a separate key that asks twice.
- You can change most keys and every setting. Every letter key can be given another key, and every setting has a row in Settings (`,`) or a line in the config file.

## Quick start

The one-line install works once the repository is public and a release exists. Until then, build from the checkout (see [Install](#install)).

```bash
curl -fsSL https://raw.githubusercontent.com/Justcakenl/CakeFS/main/install.sh | sh
```

- Start `cakefs`, or `CakeFS`, the same program under the name with capitals.
- `Tab` switches between the Files and Storage screens.
- `?` opens help, `,` opens Settings.
- `q` quits; in a folder opened from the disk list it goes back to the disk list.

> **Status: beta.** CakeFS works and comes with an automated test suite (`cargo test`; every destructive test runs in a temporary folder), but it has **not been audited by an outside expert** yet. Deleting asks first and goes to the trash; permanent deletion is a separate key that asks twice. Read [Safety](#safety) before you delete or move a lot.

## Contents

1. [Why CakeFS](#why-cakefs)
2. [Quick start](#quick-start)
3. [Keys at a glance](#keys-at-a-glance)
4. [Features](#features)
5. [The Storage view](#the-storage-view)
6. [Install](#install)
7. [Using the screens](#using-the-screens)
8. [JSON report](#json-report)
9. [Keys](#keys)
10. [Settings](#settings)
11. [Themes and icons](#themes-and-icons)
12. [Safety](#safety)
13. [Speed](#speed)
14. [Troubleshooting](#troubleshooting)
15. [Known limitations](#known-limitations)
16. [For developers](#for-developers)
17. [License](#license)

## Keys at a glance

These are the keys you use most. Every screen has its own table in [Keys](#keys), and most keys can be given another key (see [Change the keys](#change-the-keys)).

| Key | What it does |
|-----|--------------|
| `j` / `k` (or `↓` / `↑`) | move down / up |
| `Enter` | open the selected row: enter a folder, scan a disk, open a file |
| `←` / `h` / Backspace | back: up one folder (in Files it also closes an open folder) |
| `Tab` | switch between the Files and Storage screens |
| `Space` | mark a row on or off (`a` marks all shown, `i` inverts) |
| `c` / `m` / `v` | copy / move to another folder or disk (`c` / `m`, both screens); paste into the folder shown (`v`, Files); `C` / `M` put items on the clipboard to copy / cut (Files) |
| `d` | move to the trash (asks first) |
| `u` | undo the last trash, rename or move (Files) |
| `f` | find names below this folder as you type (in Storage: show this folder in Files) |
| `/` | filter or search in this folder |
| `s` | sort (Files: name, size, date; Storage: size, name, date, items) |
| `r` (or `F5`) | scan this folder again (Storage) |
| `L` / `n` | the 100 largest files / what grew since an earlier scan (Storage) |
| `?` / `,` | help / settings |
| `q` | quit (in a folder opened from the disk list: back to the disk list) |

## Features

- Files view: a folder of 100,000 entries opens at once, and the sidebar holds home folders, pinned folders, disks, trash, recent files and Settings. Folders open inline, `p` turns on the preview pane and `t` opens a terminal in the current folder.
- JSON report: `cakefs -s --json FOLDER` prints the same scan as JSON on stdout, for scripts, with the statistics line on stderr so `| jq` works (see [JSON report](#json-report)).
- Safe delete and undo: `d` moves the marked items, or the selected row, to the trash after one question; `D` deletes permanently only after `y` and typing `delete`. The Trash view (`T`) restores items, and `u` undoes the last trash, rename or move.
- Find and duplicates: `f` finds names below the folder you are in as you type, from a name index built once in the background and kept in memory. In Storage, `F` finds files with exactly the same content by hashing them, read-only.
- Clipboard and moves: `C` and `M` put items on an in-memory clipboard to copy or move, and `v` pastes into the folder shown (Files only). `c` and `m` copy or move to another folder or disk; on another disk a move copies, compares every byte and only then removes the original.
- Rename many: `r` on one row renames it in place; with two or more marks it renames them all with find-and-replace, after a preview of every old → new name. The batch is all or nothing, and `u` undoes it.
- Mouse and right-click menu: in both screens a click selects a row and a second click opens it; the wheel scrolls, and a click on a bottom-bar hint does what its key does. In Files a right click opens a menu with the same actions and questions as the keys, and `mouse = off` turns the mouse off everywhere.
- Themes and icons: it ships `default`, `light`, `mono`, `orange`, `nord`, `gruvbox`, `catppuccin-mocha` and `tokyo-night`, plus `theme = system` that follows your desktop's Omarchy palette live. There are three icon sets (`nerd` by default, `unicode`, `ascii`), and the Settings screen (`,`) switches them without a restart.
- Speed: a folder of 100,000 entries opens in 27 ms and `j`/`k` answer in about 1 ms. The measurements and their conditions are in [Speed](#speed).

## The Storage view

The Storage view shows what fills your disks. `Tab` switches to it, and `cakefs FOLDER` starts there right away and scans that folder.

![The disk list](docs/storage-disks.png)

The disk list: one card per disk with its name, mount point, file system, a usage bar and the numbers. The top right says how many disks there are and how much of them is used.

- `↑` / `↓` selects a disk, `Enter` scans it and opens its folder list.
- `x` lists clean-up suggestions.
- `Tab` goes back to Files. The bottom bar shows it as `Tab files`.

![A scanned folder](docs/storage-folder.png)

The folder list after a scan. Each row shows the size, its share of the folder as a bar and a percentage, the number of items and the name. The top right shows the total of the folder, for example `5.8 GiB · 914 items`, and the sort order with your position, for example `sort: size ↓ · 2/10`.

- `Enter` opens a folder, `←` goes back up.
- `s` changes the sort (size, name, date, items) and `S` reverses it.
- `L` lists the 100 largest files below the scanned folder.
- `x` lists clean-up suggestions. `y` copies the path of a row, or the command on a row that has one; CakeFS never runs a command.
- `n` shows what grew since an earlier scan of the same folder.
- `r` (or `F5`) scans the folder you are in again.
- `F` finds files with the same content (duplicates). It only reads.
- `/` searches in this folder.
- The mouse works here too: a click selects a row, a double click opens a folder or scans a disk.

![The largest files](docs/storage-largest.png)

The largest files list (`L`): the space used on disk, the name and the folder the file is in. `Enter` shows the file in its folder, `y` copies the path and `Esc` closes the list.

- `cakefs -s FOLDER` prints the space used in bytes (like `du -sB1`) as `<bytes><TAB><folder>`, with a short statistics line on stderr.
- `cakefs -s --json FOLDER` prints the same scan as a JSON report for scripts (see [JSON report](#json-report)).

## Install

CakeFS runs on Linux. Pick the line that fits you:

| You use… | Go to |
|---|---|
| Arch Linux and derivatives (Manjaro, EndeavourOS, CachyOS) | [**Arch family: one line**](#arch-family-one-line) with `install.sh`, or [build this checkout](#arch-family-from-this-checkout), or the [AUR PKGBUILD](packaging/aur/PKGBUILD) |
| Any other Linux | [**Any other Linux: build from source**](#any-other-linux-build-from-source) with cargo |

> **The repository is private for now and has no release yet.** The one-line install and `--update` only work once the repository is public and a release has been made. Until then, build from the checkout.

### Arch family, one line

Open a terminal and run:

```bash
curl -fsSL https://raw.githubusercontent.com/Justcakenl/CakeFS/main/install.sh | sh
```

The installer is a short POSIX shell script ([`install.sh`](install.sh)). Read it first, as with any script you pipe into a shell. It:

1. Checks that you are not root (it installs for your own user only).
2. Downloads the newest release for x86_64 or aarch64 from GitHub, checks it against the release's `SHA256SUMS`, and asks the new program for `--version`.
3. Installs it as `~/.local/bin/cakefs`, with a link `~/.local/bin/CakeFS` next to it, so the name with capitals starts the same program. An existing file there is only replaced if this script put it there.

It needs `curl`, `sha256sum`, `grep`, `mktemp` and `timeout`. Options: `--version X.Y.Z` for a specific release, `--uninstall`, `--help`. Your config, pins and log are never touched.

<details>
<summary>The repository is private? Use your GitHub login</summary>

A plain `curl` link gives "404 Not Found" for a private repository, because the download has no login. Log in once with the GitHub CLI (`sudo pacman -S github-cli && gh auth login`), then run:

```bash
gh api repos/Justcakenl/CakeFS/contents/install.sh \
  -H "Accept: application/vnd.github.raw" | sh
```

That fetches the script only. The script itself downloads the release from GitHub without a login, so installing still needs the repository to be public and a release to exist.

</details>

### Arch family from this checkout

In this project folder, the `PKGBUILD` in the root builds this checkout, runs the tests and installs the package with pacman (pacman asks for your password):

```bash
makepkg -si
```

You need `base-devel` and `rust` (or `rustup`). Uninstall with `sudo pacman -R cakefs`.

The AUR variant is [`packaging/aur/PKGBUILD`](packaging/aur/PKGBUILD); it builds a published release from its source tarball, and `scripts/release.sh` fills in its version and checksum. It is not on the AUR yet.

### Any other Linux, build from source

CakeFS targets Arch Linux, but it is a plain Rust program: you need Rust (edition 2024 needs 1.85 or newer) and a C compiler for the `mimalloc` allocator.

```bash
cargo build --release --locked
install -Dm755 target/release/cakefs ~/.local/bin/cakefs
```

Make sure `~/.local/bin` is in your `PATH`.

Useful but optional: `wl-clipboard` to copy a path with `y`, and `xdg-utils` to open a folder with `o`. `pacman-contrib` provides `paccache` for the clean-up suggestions (`x`).

### First run

- `cakefs` (or `CakeFS`, the same program under the name with capitals — its `--help`, `--version` and error messages still say `cakefs`) opens the Files view in your home folder.
- `Tab` switches to Storage: pick a disk with ↑/↓ and press Enter.
- `cakefs FOLDER` scans that folder right away and starts in Storage; the screen appears at once and fills in while the scan runs.
- `cakefs -s FOLDER` prints the space used in bytes, without a screen, as `<bytes><TAB><folder>` (like `du -sB1`); a short statistics line goes to stderr. `cakefs -s --json FOLDER` prints that scan as a JSON report instead ([JSON report](#json-report)).
- `-x` skips other disks (folders on the same disk, such as btrfs subvolumes, are counted). `--apparent-size` counts file sizes instead of real disk usage, and `--dry-run` only shows and logs what would happen.
- All options: `cakefs --help`.

### Update

- **One-line install:** `cakefs --update` asks, downloads the newer release, checks its SHA-256 and `--version`, and replaces the program. `cakefs --check-update` only says whether a newer release exists. Both use the network, only when you run them; nothing checks by itself in the background.
- **pacman or AUR:** update with `pacman` or your AUR helper. `--update` refuses a program under `/usr` (that belongs to the package manager).
- **Built from source:** build again and copy the new binary over the old one.

Both the one-line install and `--update` only work once the repository is public and has a release. `--update` never runs as root.

### Uninstall

- **One-line install:** `install.sh --uninstall` removes `~/.local/bin/cakefs` and the `CakeFS` link, but only while the program is still the exact file the installer put there; after an `--update`, remove the file yourself.
- **pacman:** `sudo pacman -R cakefs`.
- **Built from source:** `rm ~/.local/bin/cakefs`.

Your config, pins and log stay.

### Upgrading from Storage Manager

The program used to be called Storage Manager, and the command was `storage-manager`. Nothing on disk is moved by itself:

- As long as `~/.config/cakefs/config` does not exist, CakeFS reads `~/.config/storage-manager/config` in its place, and never changes that old file. The first time the program changes the file (a setting in Settings, `,`, or a new pin, `P`) the new file is written starting from the text of the old one.
- The log, the history and the undo start fresh in the new `cakefs` folders (`~/.local/state/cakefs`, `~/.cache/cakefs`; the undo lives in memory, for one session, as always).
- The old folders (`~/.config/storage-manager`, `~/.local/state/storage-manager`, `~/.cache/storage-manager`) can be removed by hand.

### Desktop entry and icon

`install.sh` installs:

- a menu entry at `~/.local/share/applications/cakefs.desktop` (`Name=CakeFS`, it runs `cakefs` in a terminal);
- an icon at every size from 16 to 512 px at `~/.local/share/icons/hicolor/<n>x<n>/apps/cakefs.png`;
- the link `~/.local/bin/CakeFS` to `cakefs`, but only while nothing else has that name. A file or a link of your own stays as it is, with `Kept <place>: it is not this script's link to cakefs; use cakefs`, and the rest is installed as usual. On a folder that ignores capitals, `CakeFS` and `cakefs` are the same name, so no link is needed.

Every file is checked first, against the release's `SHA256SUMS` and against this script's own record of what it installed. An existing file that this script did not put there is never overwritten:

- the run stops with `<place> exists and was not installed by this script; nothing changed (remove it yourself first)`;
- `install.sh --uninstall` removes only its own files, including the `CakeFS` link, and only when it is that link. A menu entry or icon you edited stays, with `Kept <place>: it was not installed by this script`;
- the icon cache is only updated when one already exists;
- the pacman package installs the same files for the whole system, in `/usr/share/applications` and `/usr/share/icons/hicolor`, plus `/usr/bin/cakefs` with the link `/usr/bin/CakeFS` to it.

---

## Using the screens

CakeFS has two screens, and `Tab` switches between them: **Files** browses, deletes, copies and moves, and **Storage** shows what fills your disks. `?` opens the key help on any screen.

### Files view

The Files screen is a list of the folder you are in. `Tab` switches between Files and Storage. Without a folder argument `cakefs` starts in Files, in your home folder; `cakefs FOLDER` starts in Storage and scans that folder.

Files lists one folder at a time and does not walk its subfolders. It reads and sorts the whole folder but draws only the first screen, so a folder with 100,000 entries opens at once.

On top is the path as a breadcrumb, on the right the sort order and your position in the list.

The sidebar:

- HOME lists the folders in your home folder: `1`-`9` jump to them, `b` shows and hides it for now, and with `sidebar = auto` (the default) it is shown from 80 columns and 16 rows, hidden below that and back when the window grows again (see [The window size](#the-window-size)).
- In the flat look the sidebar takes a sixth of the width, at least 22 and at most 30 columns (30 from 180 columns on); the boxed look keeps 22. `sidebar-width = <cells>` sets a fixed width of 16 to 40 cells instead, never wider than half the window (see [Settings](#settings)).
- PINNED lists your pinned folders and DEVICES lists your disks with a usage bar and the percentage used; both appear when there is room.
- Under HOME, VIEWS lists `H` Recents, the recent files view, `T` Trash, the trash view, `'` Pinned, the pinned folders list, `V` Devices, the disk list, and `,` Settings, the settings screen.

One row per entry: an arrow and an icon for a folder, the name; on the right the size of a file, `N items` or `Empty` for a folder, and the modification date. The selected row is a bar over the full width, with the name in the accent color; the boxed look puts a rounded box around it (see Look).

An empty folder says `This folder is empty`, with `n` new folder and `N` new file under it; a filter without hits says `No matches`, with `Esc` to clear the filter. File sizes take a color by size: dim under 1 MiB, normal from 1 MiB, bold from 100 MiB, yellow from 1 GiB and red from 10 GiB. Times read `just now`, `12 min ago`, `5 h ago` and, on the previous calendar day, `yesterday`; older times show the date (`Dec 10 17:01`, or `Dec 10  2025` from half a year back), and a time in the future stays a date. In a narrow window the date column is left out (the list needs 64 columns for it).

#### Properties

`I` shows the properties of the selected row; when nothing is selected, those of the folder you are in. It only reads: nothing is opened, run or changed.

The name stands on top, then one `label  value` line each:

- `Where` (the folder it is in), `Type` (`Folder`, `File`, `Symbolic link`, `Named pipe (FIFO)`, `Socket`, `Block device` or `Character device`), `Size`, `Rights` like `rwxr-xr-x (755)` (with setuid, setgid or sticky: `rwsr-xr-x (4755)`), `Owner` and `Group`, `Modified`, `Accessed`, `Changed` and `Created` (that last one only when the disk keeps it);
- a symlink also gets `Link to` with where it points and `(not followed)`; its size and rights are those of the link itself, never of where it points;
- an entry that cannot be read shows a `Problem` line instead.

`Owner` and `Group` come from `/etc/passwd` and `/etc/group` and show as `name (1000)`; when the number is not in those files, the number alone stands there (also for a user from a directory service). A file's `Size` also shows the exact number of bytes.

A folder is not measured by itself: `Size` says `not measured: press S`. `S` then measures the folder in the background and the line counts up (`measuring… 12.3 MiB so far in 1,204 items (Esc stops)`); it ends as `129.5 MiB in 12,304 items`, with folders that could not be read counted apart (`(3 could not be read)`). The measurement stays on the folder's own disk (it does not cross into another one) and never follows a symlink. In this dialog `S` measures instead of reversing the sort. `Esc`, `Enter`, `q` or `I` closes the dialog and stops a running measurement.

#### Preview pane

`p` turns the preview pane on and off. It is off at start; `preview = on` in the config file (the `Preview` row in Settings) starts it on. The pane takes the right two fifths of the list and only appears when the window is 100 columns wide or more; in a narrower window it is not drawn.

The pane follows the cursor, so it reads every row you move over, also in a folder like `~/.ssh`: leave it off when someone else can see your screen.

On top stand the facts as label and value lines: `Size` (a file only), `Modified` and `Rights`, with the labels dim and a thin rule under them.

- A regular file shows at most its first 4 KiB as text; control characters and invisible direction and formatting characters become `?` and a tab four spaces, and data that is not text (not UTF-8, or with a NUL byte) gives `Binary file: not shown`.
- A folder shows its first 50 names, with a `/` after a folder, and `… and more` when there are more than 50; only the lines that fit in the pane are drawn.
- A symlink shows `Link to <target> (not followed)`.
- A pipe, device or socket is never opened, and while the pane waits for an answer it shows `…`.

Reading happens on background threads, so a read on a dead disk never holds up the keys.

#### Open a terminal here

`t` opens a terminal in the selected folder; when the selected row is not a folder, in the folder you are in. It asks first and shows the exact program under the folder: `y` starts it, `Esc` cancels.

Which program, in this order:

1. `terminal = <program>` in the config file;
2. `$TERMINAL`;
3. the first of `xdg-terminal-exec`, `alacritty`, `ghostty`, `kitty`, `foot`, `wezterm` and `xterm` in `PATH`.

A value is one program, never a command line: spaces and arguments are refused, and so is a relative path; a bare name is looked up in `PATH` (empty and relative PATH parts are skipped). The program is only started when it is a regular executable file after following symlinks, owned by you or root and not writable by others, in a folder that is also not writable by others; a program in the folder shown, or in the folder that would be opened, is never started, because files from the list are never run.

It starts without arguments, in that folder, in its own session, and keeps running when CakeFS closes. The action goes to the log first (`TERMINAL`): when that line cannot be written, nothing starts, and `--dry-run` only logs. When no program is found, or the one it finds is refused, it says why and starts nothing.

#### Trash view

`T` opens the trash view: one list of everything in your trash folders. It reads the home trash (`$XDG_DATA_HOME/Trash`, normally `~/.local/share/Trash`) and, on every local disk and tmpfs, `.Trash/$uid` and `.Trash-$uid` (`$uid` is your user ID). Only a real folder that belongs to you counts: never a symlink, and a shared `.Trash` must be sticky. Network disks are skipped. Looking only reads; it never creates a trash folder.

One row per item: the name, the folder it came from, the deletion date when known, and its size; a folder shows `folder`, and in a narrow window the columns on the right are left out. The list is sorted by name only. An item whose `.trashinfo` is missing or invalid shows `unknown origin` in place of the folder: it cannot be restored, only deleted for good. The keys are in [Keys → Trash](#trash).

#### Recent files view

`H` opens the recent files view: the files your desktop lists as recently used.

- It only reads: it shows a file, opens it (never runs it) and goes to its folder. `u` is the one exception: it asks to undo the last trash, rename or move, as in the folder.
- The list comes from `$XDG_DATA_HOME/recently-used.xbel` (normally `~/.local/share/recently-used.xbel`), read only when you open the view, on a background thread (`Loading…` until it is there); nothing is written. Without that file the list is empty (`No recent files`).
- The file is untrusted input: it is not read when it is a symlink, not a regular file, owned by another user, or larger than 4 MiB, and a file that declares a DTD or an entity is refused whole; the reason then stands in place of the list.

Only local `file://` addresses of this computer count, decoded strictly; every other address (`http(s)://`, `trash://`, another computer) and a hostile one is left out. At most the 1000 newest entries are shown, newest first; an entry without a valid date comes last and shows `—`. The date is the last use, the newest of the bookmark's `added`, `modified` and `visited` times. When there are rows and the window is wide enough, the top right says how many entries were left out (`N left out`), before your position.

One row per entry: the name, the folder, the last use and the size; the last use reads in the same words as in a folder (`12 min ago`, `yesterday`, else the date), and in a narrow window the columns on the right are left out. What is at a path now is looked up only for the rows on screen, once, off the drawing thread: until the answer the size shows `…`, and a path on a dead disk keeps `…` instead of freezing the list. A folder shows `folder`, a symlink `link`, and a path that is gone is dimmed and struck through with `gone` as its size.

`o` uses the opener (`xdg-open` by default) and never runs a program: a file with an execute bit and a `.desktop` launcher are refused, as in Files. `d`, `D`, `m`, `c`, `r`, `n`, `N`, Space, `a`, `i`, `s`, `S`, `.` and `/` do nothing here; they only show `Not in this list: Enter shows the file in its folder.` `Enter` or `o` on a path that is gone gives `No longer there:` and the path; `Enter` on a file the folder hides gives `It is hidden: press . to show hidden files.`

#### Find files

`f` opens a search field and finds names below the folder you are in (not below the selected row), live: the list follows every key you type. The field stands in the status bar as `Find in <folder>:` with the name of the folder you are in (`/` at the top of the disk), and an empty field says `Type to find names below this folder`. `Enter` or `Down` jumps to the hits once there are any, `Esc` closes the list; `f` or `/` in the hits edits the text again; `F` in the hits, or `F5` while typing or in the hits, builds the name index again (`key.refresh`, default `F`).

Text without `*`, `?` or `[` matches every entry whose name holds it, ignoring upper and lower case; the letters in order count too (`rprt` finds `report.pdf`), but only while fewer than 500 names hold the text, and then only until 500 names with their letters in order are found: if the search stopped there, the counter shows `N+ hits` (there may be more).

As soon as the text holds `*`, `?` or `[`, the whole text is a glob on the name, also ignoring case:

- `*` is any run of characters (also none), `?` is one character, `[abc]` and `[a-z]` are one character out of that set or range, and `[!x]` (or `[^x]`) one that is not in it;
- a `[` without a closing `]` is a plain `[`;
- there is no separate `**`: the text is matched against the name alone, never against a path, and it is not a regular expression;
- a capital in the text makes the comparison case-sensitive, so `Rep` no longer finds `report` and `*.PDF` no longer finds `a.pdf`.

The names are read once into a name index on background threads and kept in memory:

- the first `f` below a folder builds it (`Indexing the names… N` while it runs, with the number of names read so far), and every key after that is answered from that index;
- the index stops at 80 MB of its own data (`the index is full: search a smaller folder`);
- it is built again when you press `f` while it is older than 10 minutes, or when this program itself changed files since it was built; when the old index is small its hits stay usable until the new one is ready (`indexing again…`), and the status bar also says how old the index is (`indexed just now`, `indexed 4 min ago`);
- hidden entries are in it only when hidden files are shown; a symlink is listed but never followed, and another disk or a pseudo file system below it (for example `/proc`, `/sys` or a tmpfs) is not entered, while btrfs subvolumes of the same disk are;
- a folder that cannot be opened is left out and counted (`N folders not readable`).

Searching only reads names, never the content of a file.

Measured on a test tree of 1,000,000 names, 6 cores: the index is built in about 0.3 s, the whole process stays under 100 MB, and typing a key updates the list in under 10 ms (p99 8.2 ms under load).

One row per hit: the icon, the name, the folder it is in relative to the folder you searched (dim, and `.` when it lies right in it) and its size; in a narrow window the columns on the right are left out, and a folder shows `folder` and a link `link`.

- At most 500 rows are shown, best first (the name itself, then a name that starts with the text, then one that holds it, then one with the letters in order), with the total beside them (`41,881 hits`, `best 500 shown`).
- A search with nothing to show says `Nothing found`, and while it waits for the answer of a big query the list says `Searching…`.
- What is at a shown row's path is looked at again, once, off the drawing thread: a row whose file is gone meanwhile is struck through and shows `gone` as its size.

`Esc`, `h`, `←` or Backspace goes back to the folder and stops a search that still runs, and so does every other way out of this list.

`o` follows the same rules as in a folder: a file goes to the opener (`xdg-open` by default) and is never run, so a file with an execute bit and a `.desktop` launcher are refused.

- `Enter` goes to the hit's folder with the cursor on it; a hit that is gone by now says `No longer there:` and the path, and a hit the folder hides says `It is hidden: press . to show hidden files.`
- `C` and `M` put the selected hit on the clipboard, with the same checks and questions as in a folder (`Clipboard: 1 item to copy · Esc, then v pastes into a folder`); `v` does not paste here and only says `v pastes into a folder: leave this view first.`, so press `Esc` to go back to the folder and paste there.
- Nothing else in this list changes a file: `d`, `D`, `m`, `c`, `r`, `n`, `N`, Space, `a`, `i`, `s`, `S`, `.`, `t`, `P`, `I` and `A` only show `Not in this list: Enter shows the item in its folder.`, `'` and `V` do nothing here, and `,` opens Settings.

The mouse works here as everywhere in Files: a click selects a row, a second click does what `Enter` does, a right click opens the menu, and the wheel moves three rows (the `Wheel step` setting changes how many).

#### Pinned folders

The sidebar block PINNED lists your pinned folders by the last part of their path; a pin that is gone is dimmed and struck through. Whether a pin is still there is looked at on a background thread, only for the pins on screen: a pin on a dead disk never holds up the screen.

`'` opens the pinned folders list: one row per pin with its name, the folder it is in and its state (`gone`, `not a folder`); in a narrow window the columns on the right are left out. `Enter` goes to the folder; a gone pin gives `No longer there:` and the path, a pin that is not a folder gives `Not a folder:` and the path. `y` copies the path, and `P` unpins the row, also when it is gone. Without pins the list says `No pinned folders: P in a folder pins it`.

In a folder, `P` pins the selected folder; when the selected row is a file or nothing is selected, it pins the folder you are in. On a pinned folder it unpins instead. It always asks first, and names the config file it would change: `y` confirms, `Esc` cancels.

The pin is a line `pin = <folder>` in the config file (normally `~/.config/cakefs/config`).

- The config file and its folder are created when they are missing, for a pin only after you press `y` (a file it creates is 0600, a folder 0700), and every other line (comments, other keys) stays as it was.
- The file is written atomically: a temporary file in the same folder, then a rename over the old one; when the file changed in between, nothing is written.
- The path stored is the resolved one (a symlink is written as the folder it points to).
- At most 256 pins fit; a path that is not absolute, is longer than 4096 bytes, is not UTF-8 text, has a control character, starts or ends with a space, or has a `.` or `..` part is refused.
- When the config file or its folder is a symlink (for example from a dotfiles tool), pins are not saved and the program says so: add the line by hand. Reading settings still follows the link.
- `--dry-run` only logs the change. A pin is only a bookmark: it does not change what may be deleted or moved.

`d`, `D`, `m`, `c`, `r`, `n`, `N`, Space, `a`, `i`, `s`, `S`, `.`, `/` and `o` do nothing here; they only show `Not in this list: Enter opens the folder, P unpins it.`

#### Devices

The sidebar block DEVICES lists each disk with a usage bar and the percentage used. `V` opens the devices list: one row per disk with its name, where it is mounted, the file system and `X free of Y`; in a narrow window the columns on the right are left out. The name is the last part of the mount point (`/` for the root). `Enter` goes to the disk in Files and `y` copies where it is mounted; the other action keys say `Not in this list: Enter opens the disk.` Without disks the list says `No disks found`.

The list is the same as the disk screen of Storage: only block devices, each disk once (btrfs subvolumes share one entry), with its shortest mount point. Network and FUSE mounts are not listed, nor disks whose free space cannot be read. Nothing is mounted or unmounted: looking only reads. Free space is read when Files starts and again after every action in Files, on a background thread, so a slow disk never holds up the screen.

`T`, `H`, `'` and `V` switch between the views; the key of the view you are in goes back to the folder.

#### Mouse and right-click menu

The mouse works in both screens, and only when it is on: `mouse = on|off` in the config file (also `muis`), on by default. Switch it in Settings. When it is off, CakeFS never puts the terminal in mouse mode, so you select and copy text with the mouse as usual.

With the mouse on, in both screens:

- a left click selects the row under the pointer;
- a second click on the same row within 400 ms does what `Enter` does: in Storage it opens the folder (on the disk list it scans the disk), in Files it does what `Enter` does there — except in the Trash and the Settings view, where a click only selects (the `Double click` setting changes the time);
- the wheel moves three rows up or down (the `Wheel step` setting changes how many);
- a click on a key hint in the bottom bar does what that key does (see below).

In Files also:

- a right click opens the right-click menu (see below);
- a click on a sidebar line does what its key does: go to a folder, or open the Trash, the recent files, the pinned folders, the devices or the Settings screen. It never mounts a disk or starts anything;
- a click on the `? help` or `b hide` button at the bottom of the sidebar does the same as that key.

The key hints in the bottom bar are clickable: a left click on `? help`, `Tab storage`, `, settings`, `→ open`, `/ filter`, `s sort` or `q quit` in a folder runs that key through the same code, so it is the same question, path check, dry-run and log as the key, and the click itself never changes a file.

- It works in the other lists too (`R restore` in the Trash, `Enter show` in the recent files and the find hits, `Enter open` in the pinned folders and the devices), in Storage (`Space mark`, `d trash`, `m move`, `c copy`, `x clean up`, `/ search` and `s sort` in the folder list, `Enter scan` and `x clean up` on the disk list), and a hint that does not fit on the line is not there to click.
- The cap shows the key you gave the action ([Change the keys](#change-the-keys)); a click runs the action itself, also when you gave it another key.

- A hint that is not a single key is never clickable: two keys in one (`C  M` in the find hits) or a combination (`C-x`, `F5`).
- Nor are the hints that delete for good and empty the trash (`D`, `E`): those only start from the keyboard, so no single click can remove something for good.
- A click on the bar does nothing while a dialog, a prompt, a text field or the filter is open, or while an action runs.
- A left click closes the help screen, as any key does.
- The mouse only starts an action and never answers a question, so `y`, `n`, `Esc` and typing the word stay on the keyboard.
- `mouse = off` turns the hint clicks off with the rest of the mouse.

A right click on a row selects that row and opens its menu; a right click on the empty space below the rows of a folder opens the menu of the folder shown (never of the selected row), and on the empty space of the other views nothing happens. The menu opens next to the pointer, shifted left or up when there is no room, so it stays whole inside the window above the status bar. Every line shows its key on the right, and when items are marked the frame of a row menu says how many (for example `3 marked`): the actions act on the marks.

| Right click on | Lines (their keys) |
|----------------|--------------------|
| A row in a folder | `Open` (`Enter`), `Open terminal here` (`t`, folders only), `Copy` (`C`), `Cut` (`M`), `Rename` (`r`), `Move to trash` (`d`), `Pin` (`P`, folders only), `Mark` (`Space`), `Properties` (`I`) |
| Empty space in a folder | `New folder` (`n`), `New file` (`N`), `Paste` (`v`, dimmed when the clipboard is empty), `Open terminal here` (`t`), `Show hidden files` or `Hide hidden files` (`.`), `Properties` (`I`, of the folder shown) |
| A row in Trash | `Restore` (`R`) |
| A row in Recents | `Show in folder` (`Enter`), `Open` (`o`), `Copy path` (`y`) |
| A row in Find | `Show in folder` (`Enter`), `Open` (`o`), `Copy` (`C`), `Cut` (`M`) |
| A row in Pinned | `Open` (`Enter`), `Unpin` (`P`) |

A line is chosen with a left click, or with `j`/`k` (or the arrow keys) and `Enter`. `Esc`, `q` or a click outside the menu closes it, and a click outside only closes it; a dimmed line does nothing. While the menu is open the other keys do nothing, also the keys shown beside its lines: `n`, `d`, `y`, `r` and the rest only work with the menu closed, or by choosing that line.

Every line does exactly what its key does, through the same code: the same question, path check, dry-run and log.

- `Move to trash` opens the same `Move to the trash` question as `d`, and nothing changes on disk until you press `y`; the menu never confirms anything and never has a permanent delete.
- `Open` does what `Enter` does and never runs a program: a program (a file with an execute bit) gets the same menu as any other file.
- There is no menu with `mouse = off`, in Storage, in Devices and Settings, while a dialog, a prompt, the filter or the help screen is open, while a job runs, or with Shift, Ctrl or Alt held.

The middle button, releasing, dragging, moving and clicks with Shift, Ctrl or Alt are ignored. The mouse only starts the same actions as the keys and never confirms or answers a question: in a window only its close key (`Esc`, `any key`) works and the wheel moves in a list it shows (the largest files, the growth, the clean-up suggestions, the duplicates, the folder picker, the rename preview); while a prompt or the filter is open the mouse does nothing at all.

In Storage the mouse works the same as in Files: a click selects a row, a second click opens a folder (or scans a disk), the wheel moves, and a click on a hint in the bottom bar does what that key does.

- There is no right-click menu and no sidebar there, and switching between Files and Storage keeps the mouse on.
- The keys keep working as everywhere: `Tab` goes to Files, and `,` opens the same Settings screen (it lives in Files); like every other action, `,` can be given another key with `key.settings` in the config file ([Change the keys](#change-the-keys)).
- To select text while the mouse is on, hold Shift while dragging (that works in kitty, foot, alacritty, ghostty and most terminals); with `mouse = off` you select text as usual.

The terminal is always put back when CakeFS stops: on quit, on an error, on a panic and on `SIGTERM`, `SIGHUP`, `SIGINT` and `SIGQUIT`. After `kill -9` nothing can clean up; run `reset` if the terminal is left with the mouse on. A broken mouse report from a faulty terminal can make the program ignore input until the next `M` or `m` ends the report; nothing else happens.

#### Clipboard

`C` puts the marked entries, or the selected row when nothing is marked, on the clipboard to copy; `M` does the same to move. The marks stay after `C` or `M`. `v` pastes the clipboard into the folder shown on the screen.

- In the hit list of find, `C` and `M` put the selected hit on the clipboard; `v` does not paste there (`v pastes into a folder: leave this view first.`), so press `Esc` first and paste in a folder.
- In the Trash, the recent files view, the pinned folders, the devices and Settings, `v` only shows that same message.
- With nothing on the clipboard, `v` says `The clipboard is empty: C copies, M cuts.`

The clipboard lives in memory only.

- It holds the paths and a stamp of how each item was when it was put there (device, inode, size and modification time; for a folder only device and inode), never the content of a file.
- Nothing is written to disk and the system clipboard is not used; after quit the clipboard is empty. A new `C` or `M` replaces what was on it.
- At most 10,000 items fit; with more nothing is put on it (`At most 10,000 items fit on the clipboard (N chosen); nothing was put on it.`).
- Items that cannot be read are left out (`(N not readable)`), and when none can be read nothing is put on it.

After `C` or `M` in a folder the status bar says `Clipboard: 1 item to copy` / `to move` for one item and `Clipboard: N items to ...` for more, followed by `· v pastes into the folder shown`. While something is on it, the status bar in a folder shows `clipboard: N to copy · v pastes here` (or `to move`), with the marks in front (`N marked ·`) when there is room; in a narrow window the line shortens to `clipboard: N to move` and then `clip: N cut` (`copy` for a copy), and is left out when even that does not fit.

`v` goes through the same confirmation, conflict choice (`s` skips, `k` keeps both as `name (2).ext`, `Esc` cancels, never overwritten), Guard, free-space check and dry-run (`--dry-run`: only a PLAN line in the log, nothing changes) as `c` and `m`. A cut is a normal move: to another disk the item is copied, compared byte for byte and only then removed. A move that was pasted is undone by `u` like any move; a pasted copy cannot be undone.

`v` refuses an item with a reason: `changed since copied` or `changed since cut` when the item differs from when it was put on the clipboard (a changed file needs a new `C` or `M`; a new entry in a folder does not count, because a folder is stamped by device and inode); `already in this folder` when a move would put an item in the folder it is already in; and `a folder cannot go into itself` when a folder would go into itself or one of its own subfolders. Copying into the same folder is not refused: the conflict question comes up, and `k` makes a copy like `a (2).txt`.

After a real move the moved items leave the clipboard (and an item that is trashed, deleted or moved elsewhere leaves it too); after a copy and after a dry run the clipboard stays as it was.

#### Rename many

In a folder, `r` with two or more marks opens the `Rename <N>: find … → replace with …` prompt: rename all marked items at once. With zero or one mark, `r` is the plain rename of the selected row. All marks must be in one folder (`Renaming many works within one folder: mark items of one folder.`), and at most 10,000 items can be renamed at once (`At most 10,000 items can be renamed at once (N marked); nothing was done.`).

There are two fields, the text to find and the text to replace it with: `Tab` (also Shift+Tab) switches between them, `Enter` shows the preview and `Esc` cancels. The find text is plain text, not a regular expression, and case-sensitive. Every occurrence in the name is replaced, the extension included. `{n}` in the replacement becomes the number of the item in screen order, with leading zeros to the width of the count (`01`…`12` for 12 items). An empty find text is refused (`Type the text to find first.`).

The preview (`Rename many`) shows each row as `old → new`; names that do not change show `(stays)`.

- It is all or nothing: if one row is refused, `y` is not offered and the rows are shown with the reason.
- A row is refused when the new name is not valid (empty, `/`, control characters, `.` or `..`, more than 255 bytes), is not valid UTF-8, is the same new name as another row (`same new name as X`), or already exists (`X already exists`; also when it is the name of another item of the same batch, so a swap or a chain is refused); when the item is gone or cannot be read; or when the safety guard refuses it.
- When no name contains the find text the preview says so and `y` does nothing.
- `j`/`k`, the arrows, PgUp/PgDn and `g`/`G` scroll the list.

`y` renames; `Esc` (or `q`) goes back to the fields with the text kept.

- The renames go through the move engine: the safety guard, the log first with a `RENAME PLAN` line, never overwriting (`NOREPLACE`), and with `--dry-run` nothing is renamed (only PLAN lines).
- If a source changed between the preview and `y`, that item is refused (`changed since previewed`, or `it changed or is gone`) and the others go on.
- The status bar says `N items renamed`; refused items are listed with their reason in a `Not everything worked` dialog.
- `u` undoes the renames that were done (see Safety in Files), and the marks of the renamed items are cleared with the old rows.

A rename within the same folder is logged as `RENAME` (not `MOVE`), also the undo of such a rename; a move to another folder stays `MOVE`. A rename that only changes the case (`A.TXT` to `A.txt`) also works on a folder that ignores case: it goes through a temporary name, and only when the item has one hard link; with more hard links the preview refuses it (`A.txt already exists`).

#### Safety in Files

`d` and `D` use the same engine, dialogs and log as in Storage: they remove the marked entries, or the selected row when nothing is marked, to the trash or permanently after `y` and typing the word `delete`.

- `c` and `m` copy or move them the same way, through a destination picker; if a name already exists at the destination you choose: `s` skips those items, `k` keeps both (the new entry becomes `name (2).ext`), Esc cancels.
- Nothing is overwritten, not even through a symlink, and a move compares the copy byte for byte before the original is removed.
- `C`, `M` and `v` go through the same confirmation, conflict choice, dry-run and checks through the clipboard (see Clipboard).

`r`, `n` and `N` work in the folder of the selected row, with Enter to confirm and Esc to cancel; a name may not be empty, contain `/` or control characters, be `.` or `..` or be longer than 255 bytes, and a name that is taken is refused. With two or more marks, `r` renames all marked items of one folder at once, after a preview (see Rename many).

The protections from Storage apply here too:

- in a system folder nothing can be deleted, moved, renamed or created, and a system folder is refused as a destination;
- every home folder itself and every mount point cannot be deleted, moved or renamed;
- the folders directly under `/` cannot be renamed, and nothing can be created directly in `/`.

Every action is written to the log first; `--dry-run` shows what would happen and changes nothing.

`u` undoes the last action this view did, and only when it was `d`, `r` or `m`; it asks before it starts (`y` confirms, `Esc` cancels).

- The record is kept in memory for this session only: when the program closes it is gone, and there is no redo.
- It only ever covers the latest action: a new trash or move replaces it, a successful rename becomes the new undo, and any other action, also in Storage, ends it, so `D`, `c`, `n`, `N` and a copy pasted with `v` cannot be undone.
- Before an item goes back the program checks that it is still the same item the action moved; if it changed or is gone it is not touched, and after a failed or stopped undo `u` cannot try again.
- If the old place is taken again you choose: `s` skips the item, `k` puts it back as `name (2)`, `Esc` cancels, and `y` then confirms. Nothing is overwritten, and a folder that no longer exists is not recreated, so the item stays where it is.
- A restore from the trash goes back to the folder the program remembers, not to the path in the `.trashinfo` file (that file is only checked, and a path that does not match refuses the restore); moving back to another disk copies, compares and only then removes, like `m`.
- In `--dry-run` nothing goes to the trash, so a dry-run `d` leaves nothing to undo, and the undo of a dry-run move is itself a dry run.

The Trash view only reads until you act: opening it never creates a trash folder, and a symlink is never followed.

- `R` restores the marked rows, or the selected row, after `y`, to where they came from; when an old place is taken you choose: `s` skips that item, `k` restores it as `name (2)`, and `Esc` cancels, after which `y` confirms.
- If the folder it came from no longer exists it is not recreated, so the item stays; a restore never goes into a system folder, and never into `/` or directly under it — except the top of the disk that holds the item's own trash.
- `D` and `E` delete for good after `y` and typing the word `empty`; `Esc` stops between items, `--dry-run` only logs, and neither a restore nor an empty can be undone with `u`.
- `C` removes leftover `.trashinfo` files whose item is gone, after `y`: only regular files directly in the trash's `info` folder, only when the file is at least a minute old (an item may be on its way into the trash) and `files/NAME` is still missing; a symlink or a fresh file is left alone with the reason. No item is touched; the action is logged first and `--dry-run` only logs.

A file is opened with the opener (`opener = <program>` in the config file, or the `Opener` row in Settings, below `Terminal`); with no opener, `xdg-open` (from `xdg-utils`) opens it.

- The file is never run: programs (files with an execute bit, also behind a symlink) and `.desktop` launchers are refused, with any opener (`Not opened: programs and launchers are never started from here.`).
- The opener is one program, never a command line: spaces and arguments are refused, and so is a relative path; a bare name is looked up in `PATH` (empty and relative `PATH` parts are skipped), or give an absolute path.
- It is only started when it is a regular executable file after following symlinks, owned by you or root and not writable by others, in a folder that is also not writable by others, and never from the folder of the file it opens, because files from the list are never run.
- It is started without a shell and gets the path of the file as its only argument.
- When the opener cannot be used, `xdg-open` opens the file and the message says why (`The opener nope is not in PATH; opened with xdg-open: /home/you/notes.txt`).
- A folder is only expanded into the list when it really is a folder: a symlink is never followed.
- Known limitation: between the check and the moment the opener starts, another process that can write to the folder could swap the file, and which application opens a file is decided by your opener (or by your desktop, with `xdg-open`), not by CakeFS.

Colors and characters follow the same rules as in Storage (see [Themes and icons](#themes-and-icons)): `NO_COLOR` (set and not empty) means no colors, and without a UTF-8 locale (for example `LANG=C`) only ASCII is drawn.

### Storage view

`Tab` switches to Storage, and `cakefs FOLDER` starts there right away. Storage opens on the disk list:

- a card per disk with its name, mount point, file system, a wide usage bar (`used · free · total`) and the percentage. The bar and the percentage are green, yellow from 75% and red from 90%; with little room, one line per disk;
- a top line that says how many disks there are and how much of them is used.

`Enter` scans the selected disk and shows its folder list while it fills in. Only block devices are listed, each disk once (btrfs subvolumes share one entry) at its shortest mount point, without network and FUSE mounts or disks whose free space cannot be read. Looking only reads: nothing is mounted or unmounted.

In the folder list a row shows its size (colored by size as in Files), its share of the folder shown as a bar and a percentage, the number of items for a folder when the window has room for those columns, and its name.

- The Share bar is 10 characters from 58 columns, 14 from 80, 20 from 110, 30 from 140 and 40 from 180.
- From 110 columns the header shows the disk of the scanned folder with its bar: `disk ━━━━━───── 54% used · 106.1 GiB free`, in the same colors as the sidebar bar. That disk bar is not shown when you start with a folder argument (`cakefs PATH`).
- An empty folder says `This folder is empty.`; a filter without hits `Nothing found for "<text>".`; a folder without read permission `No permission to read this folder.`; a scan that has not found anything yet `Still scanning...`.

`x` lists clean-up suggestions, `F` looks for files with the same content (duplicates), `L` lists the largest files below the scanned folder and `n` shows where it grew since an earlier scan; in the folder list all four ask you to wait while the scan is still running.

Once the scan is done, `L` shows the 100 largest files below the scanned folder, biggest first:

- the space used on disk (as in the folder list), the name and the folder the file is in;
- hidden folders such as `~/.cache` count too;
- folders, symlinks, removed files and files in a folder that was removed or moved are left out;
- `j`, `k`, `g`, `G`, PgUp and PgDn move; `Enter` shows the file in its folder with the cursor on it, where `d`, `D`, `m` and `c` work as always, with their usual question; `y` copies the path; `Esc`, `q` or `L` again closes the list.

The list makes no new disk access: it only reads the tree of the scan, and building it takes about 12 ms over 3.9 million items (under 20 ms).

In a folder, `r` or `F5` scans the folder you are in again, in the background: the list stays as it is while it scans, and the status bar says `Scanning <folder> again · N items · Esc stops`.

- When it is done the folder shows its new content and the folders above it their new sizes (`Scanned again: <folder> · 2.4 MiB -> 4.3 MiB`), and the cursor stays on the same name.
- At the top of the scan the same keys start a new full scan, shown as it runs like the first one; `Esc` then acts as during the first scan: it stops the scan and goes back to the disk list (with `cakefs FOLDER` there is no disk list, so it quits).
- `Esc` while a folder is scanned again stops it and leaves everything as it was (`Stopped: the folder was not scanned again.`); a folder that was deleted meanwhile says `Not updated: the folder was deleted meanwhile.`
- It only reads and uses the same scan settings as the first scan (for example `-x`); while it runs, `d`, `D`, `m`, `c`, `x`, `F`, `L` and `n` say `Wait until the scan is done.`

With the scan done, `n` in the folder list shows where the folder grew since an earlier scan:

- a header like `Since the scan of Dec 18 19:49 (1 of 1)` with `142.7 MiB -> 146.6 MiB (+3.8 MiB)`;
- then the folders that grew, biggest first, at most 50 (`+2.9 MiB  …/Documents`; a folder that was not in the earlier scan is labelled `new`);
- a folder is left out when one folder inside it holds at least half of the growth, because that one tells more, and when nothing grew it says `No folder grew.`;
- the first time it says `No earlier scan of this folder yet.`, and only scans of the same folder with the same scan settings (`-x`, `--apparent-size`) are compared.

`j`/`k` (also ↑/↓, PgUp/PgDn and `g`/`G`) move, `←`/`→` pick an older or newer earlier scan, `Enter` jumps to the folder in the folder list, and `Esc` (also `q` or `n`) closes.

Every full scan is remembered in the background — also one started at the top with `r` or `F5`; scanning one folder again is not remembered.

- Per folder only its size and number of items are kept, in `$XDG_CACHE_HOME/cakefs/history` (`~/.cache/cakefs/history`).
- It is a file of yours only: the folder 0700, the file 0600, and never used through a symlink.
- No names stand in it: every path is a 64-bit hash made with a random salt that is kept in the same file, so nobody can read the folder names from it — but someone who can read the file can still check a path they already know.
- At most 5 scans of each scanned folder and 20 MB in all are kept (the oldest go first; a scan that alone is too big is not kept, with a message).
- Writing is safe: a new temporary file, `fsync`, then a rename over the old one.
- A broken or newer file is never trusted and never crashes the program: it says why, and the next full scan starts a new history.
- `--dry-run` writes nothing, and with `history = off` (the `Scan history` row in Settings) nothing is read or written and `n` says the history is off.

#### Clean-up suggestions

In Storage (the disk list and the folder list), `x` lists the usual space hogs with their size:

- `~/.cache`, and the 5 biggest folders in it
- the yay and paru caches (`yay -Sc` / `paru -Sc`)
- the pacman package cache (`sudo paccache -r`, or `sudo pacman -Sc` without `pacman-contrib`)
- orphan packages (`sudo pacman -Rns $(pacman -Qtdq)`)
- module folders of removed kernels (`sudo rm -r /usr/lib/modules/<version>`)
- the system journal (`sudo journalctl --vacuum-size=200M`)
- crash dumps (`sudo systemd-tmpfiles --clean`)
- podman and docker (`podman system prune` / `docker system prune`)
- unused Flatpak runtimes (system and user, `flatpak uninstall [--user] --unused`)
- the trash (`gio trash --empty`, only when `gio` is there)
- the biggest `node_modules` and Rust `target` folders in the scanned folder

- `Enter` jumps to the selected folder, with the cursor on it (a folder outside the scan is scanned first).
- A folder in your home folder is then cleaned up with `d`, with the normal confirmation, and `y` copies its path.
- For system and tool-managed things the program only shows the command; those rows show `y copy command` and copy that command. You paste it into a terminal yourself, and the program never runs any of these commands.
- Sizes of things outside the scanned folder are measured in the background and come in while the list is open (`measuring...` until each size is there); measured on a real machine, from the disk list every size was there in about 0.1 s.

Orphan packages are read from pacman's own list in `/var/lib/pacman/local`, without starting pacman, and counted the way `pacman -Qtdq` counts them: installed as a dependency that no installed package needs, optional dependencies included. A folder in `/usr/lib/modules` counts as removed when no `vmlinuz` is in it, no package owns it, and its name holds nothing but letters, digits and `._+-` (a hidden folder is left alone). The yay and paru caches have their own row, so they are never shown again as a plain cache folder. A row that turns out to hold nothing is left out.

### The window size

The screen follows the size of the terminal: every time the window changes size, everything is calculated again. The selected row stays in view, the right-click menu closes (it belonged to a spot on the old screen), dialogs fit the new size, and the bottom bar leaves hints out when there is little room — in Files `q quit` goes first, then the others from the end; `? help` and `, settings` stay longest.

The sidebar follows the window.

- With `sidebar = auto` (the default) it is shown from 80 columns and 16 rows, disappears when the window is smaller and comes back when it grows again.
- `b` shows or hides it for now — with `auto` until the window goes from narrow to wide or the other way, and with `on` or `off` for the whole session. `on` and `off` (also the older `yes` and `no`) do not follow the size.
- The `Sidebar` row in Settings (`,`) switches between `auto`, `on` and `off`.
- The sidebar is never wider than half the window, and a window narrower than 60 columns never shows it, whatever the setting.

The columns follow the width too: under 80 columns the folder list, the Trash and the recent files leave out the date column, and under 60 columns every list — also the find hits, the pinned folders and the devices — shows only the icon and the name.

Below 40 columns or 10 rows the screen shows only the line `Terminal too small`, and no key does anything except `Ctrl+C` (and `Esc` to stop a running action): a question that cannot be seen is never answered. Mouse clicks are ignored there too.

The icons are characters of the terminal's font, so their size is set in the terminal (zoom with Ctrl+plus and Ctrl+minus); the program keeps every icon two cells wide.

## JSON report

`cakefs -s --json [FOLDER]` prints the scan as a JSON report on stdout, for scripts. The statistics line stays on stderr, so a pipe stays clean: `cakefs -s --json ~ | jq .size`. Plain `-s` prints `<bytes><TAB><folder>` on stdout and the same statistics line on stderr. Without `-s` it is an error (`--json only works with -s (--summary)`, exit code 2). Like `-s` it ignores the config file, only reads, and needs no extra dependency.

```json
{
  "version": 1,
  "path": "/home/you",
  "apparent_size": false,
  "one_file_system": false,
  "size": 819195904,
  "items": 200000,
  "errors": 0,
  "seconds": 0.070,
  "entries": [
    {"name": ".cache", "kind": "dir", "size": 12345678, "items": 1234},
    {"name": "notes.txt", "kind": "file", "size": 4096, "items": 0}
  ],
  "entries_omitted": 0,
  "largest_files": [
    {"path": "/home/you/Videos/film.mkv", "size": 4000000000}
  ]
}
```

`version` (1) only goes up when a field changes meaning or goes away; new fields may come. `path` is the folder scanned (the full path, a symlink resolved), `size` the space used in bytes that `-s` prints (with `--apparent-size`: file sizes instead of real disk usage), `items` the entries below the folder, `errors` the entries that could not be read, `seconds` how long the scan took; `apparent_size` and `one_file_system` repeat the scan settings in force.

`entries` holds at most 100 entries directly in the folder, biggest first, with `name`, `kind` (`dir`, `file`, `symlink` or `other` for a pipe, device or socket), `size` and `items` (what is below a folder); `entries_omitted` says how many did not fit. `largest_files` holds the 100 largest files below the folder, biggest first (`path`, `size`) — the same list as `L`. An entry only gets `other_file_system` (skipped by `-x`) or `error` (could not be read) when that is true.

A name or path that is not valid UTF-8 gets `�` (U+FFFD) in place of the bad bytes and, next to it, a `name_hex` or `path_hex` field with the exact bytes in hex, so the report is always valid UTF-8. On any tree the report stays small (around 20 KB): those 200 rows are all it ever holds.

## Keys

`?` opens the help of the screen you are in; any key closes it. `Ctrl+C` quits right away everywhere, `Tab` switches between Files and Storage, and `Esc` stops a running action. The tables below list every screen; the Settings view has its own table in [Settings](#settings). Most keys in them are defaults and can be given another key (see [Change the keys](#change-the-keys)). The arrows, `Enter`, `Esc`, `Tab`, `Backspace`, `PgUp`/`PgDn`, `Home`/`End`, `Ctrl+C` and `1`-`9` stay fixed.

### Files list

| Key | Action |
|-----|--------|
| ↑/↓  j/k | up / down |
| →  l | open a folder inline in the list |
| ←  h | close it again, or go up one folder |
| Enter | show the folder as the new root, or open a file with the default app |
| Backspace | parent folder |
| g / G  (Home / End) | top / bottom |
| PgUp / PgDn | page up / down |
| 1-9 | home folder from the sidebar |
| s | sort: name, size, date |
| S | reverse the sort order |
| . | hidden files on/off |
| / | filter in this folder (Esc clears) |
| f | find a name below this folder as you type (see Find files) |
| b | sidebar on/off for now |
| p | preview pane on/off |
| Space | mark a row on or off, then move down |
| a / i | mark all shown / invert the marks |
| d | move to the trash (confirm with `y`) |
| D | delete permanently (`y`, then type the word `delete`) |
| c / m | copy / move to another folder or disk (pick the destination, confirm with `y`) |
| C / M | put the marks, else the selected row, on the clipboard to copy / move (see Clipboard) |
| v | paste the clipboard into this folder (confirm with `y`) |
| r | rename the selected row (the field starts with the current name); with two or more marks: rename them all at once (see Rename many) |
| u | undo the last trash, rename or move (confirm with `y`) |
| n / N | new folder / empty file, in the folder of the selected row |
| o | open with the default app |
| y | copy the path |
| A | analyze this folder in Storage |
| H | recent files view |
| T | trash view |
| ' | pinned folders view |
| V | devices view |
| , | settings screen |
| P | pin or unpin the selected folder (this folder when a file is selected) |
| I | properties of the selected row, else this folder |
| t | open a terminal here (asks first) |
| Tab | Storage view |
| q | quit |
| Esc | clears an active filter, then the marks; it never quits |
| ? | help |

`f` means two things: in Storage it shows the folder you are in in Files; in Files it opens the find list below the folder you are in, where the hits follow every key you type (see [Find files](#find-files)).

A left click on a hint in the bottom bar does what that key does: the same question, path check, dry-run and log, in Files and in Storage. A hint that is not a single key (`C  M` for two keys in one, `C-x` for a combination) and the hints that delete for good or empty the trash (`D`, `E`) are never clickable, and a click does nothing while a dialog, a prompt, a text field, the filter or an action is open; a left click closes the help, and the mouse never answers a question. `mouse = off` turns it off. See [Mouse and right-click menu](#mouse-and-right-click-menu).

### Storage

The disk list is the first screen of Storage; the folder list is what `Enter` on a disk or a folder argument shows. The notes say when a key works in the folder list only.

| Key | Action |
|-----|--------|
| ↑/↓  j/k | up / down |
| →  Enter  l | open the disk (disk list) / open the folder (folder list) |
| ←  Backspace  h | parent folder (folder list) |
| g / G  (Home / End) | top / bottom |
| PgUp / PgDn | page up / down |
| s | sort: size, name, date, items (folder list) |
| S | reverse the sort order (folder list) |
| . | hidden files on/off (folder list) |
| / | search in this folder (Esc clears) (folder list) |
| r  (F5) | scan this folder again (folder list; at the top of the scan: a new full scan) |
| n | what grew since an earlier scan (folder list; wait until the scan is done) |
| Space | mark (`a` = all, `i` = invert) (folder list) |
| d | move to the trash (confirm with `y`) (folder list) |
| D | delete permanently (`y`, then type the word `delete`) (folder list) |
| m / c | move / copy to another folder or disk (confirm with `y`) (folder list) |
| o | open in the file manager (folder list) |
| y | copy the path (folder list) |
| x | clean-up suggestions; in the folder list: wait until the scan is done |
| F | find duplicate files by content (folder list; wait until the scan is done) |
| L | list the 100 largest files below the scanned folder (folder list; wait until the scan is done) |
| f | show this folder in Files (folder list) |
| Esc during an action | stop |
| q / Esc | back / quit (in the folder list: back; at the disk list: quit) |
| Ctrl+C | quit right away |
| Tab | Files view |
| , | settings screen (in Files) |
| ? | help |

### Trash

| Key | Action |
|-----|--------|
| ↑/↓  j/k | up / down |
| PgUp / PgDn | page up / down |
| g / G  (Home / End) | top / bottom |
| Space | mark a row on or off, then move down |
| a / i | mark all shown / invert the marks |
| R | restore the marked rows, else the selected row, to where it came from |
| D | delete the marked or selected rows for good (`y`, then type the word `empty`) |
| E | empty the whole trash (`y`, then type the word `empty`) |
| C | remove `.trashinfo` files that have no item (`y`) |
| d | `Already in the trash: R restores, D deletes for good.` |
| u | undo the last trash, rename or move (confirm with `y`), not a restore or an empty |
| H | recent files view |
| ' | pinned folders view |
| V | devices view |
| , | settings screen |
| T  h  Esc  ←  Backspace | back to the folder |
| b | sidebar on/off for now |
| Tab | Storage view |
| q | quit |
| ? | help |

### Recents

| Key | Action |
|-----|--------|
| ↑/↓  j/k | up / down |
| PgUp / PgDn | page up / down |
| g / G  (Home / End) | top / bottom |
| Enter  →  l | show the file selected in its folder; a folder is entered |
| o | open with the default app |
| y | copy the path |
| u | undo the last trash, rename or move (confirm with `y`) |
| H  h  Esc  ←  Backspace | back to the folder |
| T | trash view |
| ' | pinned folders view |
| V | devices view |
| , | settings screen |
| b | sidebar on/off for now |
| Tab | Storage view |
| q | quit |
| ? | help |

### Find

The hit list of find.

| Key | Action |
|-----|--------|
| ↑/↓  j/k | up / down |
| PgUp / PgDn | page up / down |
| g / G  (Home / End) | top / bottom |
| Enter  →  l | show the hit in its folder, with the cursor on it |
| o | open with the default app |
| y | copy the path |
| C / M | put the selected hit on the clipboard to copy / move (see Clipboard) |
| f  / | edit the search text again |
| F  (F5) | build the name index again |
| u | undo the last trash, rename or move (confirm with `y`) |
| b | sidebar on/off for now |
| T  H | trash view, recent files view |
| , | settings screen |
| Esc  h  ←  Backspace | back to the folder |
| Tab | Storage view |
| q | quit |
| ? | help |

### Pinned

| Key | Action |
|-----|--------|
| ↑/↓  j/k | up / down |
| PgUp / PgDn | page up / down |
| g / G  (Home / End) | top / bottom |
| Enter  →  l | go to the folder |
| P | unpin the selected folder (also a gone one) |
| y | copy the path |
| u | undo the last trash, rename or move (confirm with `y`) |
| '  h  Esc  ←  Backspace | back to the folder |
| T | trash view |
| H | recent files view |
| V | devices view |
| , | settings screen |
| b | sidebar on/off for now |
| Tab | Storage view |
| q | quit |
| ? | help |

### Devices

| Key | Action |
|-----|--------|
| ↑/↓  j/k | up / down |
| PgUp / PgDn | page up / down |
| g / G  (Home / End) | top / bottom |
| Enter  →  l | open the disk in Files |
| y | copy where it is mounted |
| u | undo the last trash, rename or move (confirm with `y`) |
| V  h  Esc  ←  Backspace | back to the folder |
| ' | pinned folders view |
| T | trash view |
| H | recent files view |
| , | settings screen |
| b | sidebar on/off for now |
| Tab | Storage view |
| q | quit |
| ? | help |

### Right-click menu

The menu's lines are listed in [Mouse and right-click menu](#mouse-and-right-click-menu); every line does what its key does.

| Key | Action |
|-----|--------|
| Right click on a row | select that row and open its menu |
| Right click on empty space in a folder | open the menu of the folder shown, never of the selected row |
| Left click on a line | choose that line |
| ↑/↓  j/k | move to the previous / next line |
| Enter | choose the highlighted line |
| Esc  q | close the menu |
| Left click outside the menu | close it; nothing else happens |
| Any other key while the menu is open | nothing; the keys beside its lines only work with the menu closed or by choosing that line |
| Right click with Shift, Ctrl or Alt held | ignored |

## Settings

### Config file

Settings live in `~/.config/cakefs/config` (`$XDG_CONFIG_HOME/cakefs/config` when that is set and absolute): plain `key = value` lines, and `#` starts a comment. The program creates the file only when you pin a folder (`P`, after you confirm) or change a setting in Settings (`,`); a file it creates is 0600, in a folder 0700.

The file is written atomically (a temporary file next to it, then a rename over the old one), and every other line — comments, other keys, pins, line endings — stays byte for byte; when the file changed in between, nothing is written. Only a regular file, at most 64 KiB and valid UTF-8, is read. When the config file or its folder is a symlink (for example from a dotfiles tool), a change is refused: edit the file by hand (reading still follows the link). `--dry-run` only logs a pin change; a Settings change under `--dry-run` is used for this session only and not saved.

The example, with every key (a `#` starts a comment, except in the `start`, `terminal`, `opener` and `pin` lines):

```
sort = size             # Storage: size, name, date or items
hidden = yes            # show hidden files in both views
apparent-size = no      # like --apparent-size
one-file-system = no    # like -x
theme = default         # default (standard), light, mono, orange, nord,
                        # gruvbox, catppuccin-mocha, tokyo-night or system
icons = nerd            # file icons: nerd (default, Nerd Font), unicode or ascii
look = flat             # Files: flat or boxed
mouse = on              # mouse: on or off
dirs-first = no         # Files: folders before files
files-sort = name       # Files: how it sorts at the start (name, size, date)
files-reverse = no      # Files: the other way round
dates = relative        # relative (5 h ago, yesterday) or fixed
units = binary          # binary (1 KiB = 1024 bytes) or decimal (1 kB = 1000)
size-colors = yes       # sizes colored by size
disk-bars = yes         # a usage bar for each disk (no: the free space)
sidebar = auto          # the sidebar in Files: auto, on or off
sidebar-width = auto    # auto, or 16 to 40 cells (never over half the window)
preview = no            # the preview pane at the start
history = on            # folder sizes of past scans, no names, for n in Storage
start-view = files      # files or storage: the view without a folder argument
scroll = 3              # rows per turn of the mouse wheel (1 to 10)
double-click = 400      # ms within which two clicks open a row (200 to 800)
# Where Files starts (leave the key out: the home folder). This line and the
# three lines further down keep their text as written: a # is not a comment.
start = /home/you/Pictures
# The program t starts (leave the key out: automatic: $TERMINAL, else the
# first terminal in PATH); one program, without spaces or arguments.
terminal = kitty
# The program o and Enter start to open a file (leave the key out:
# xdg-open); one program, without spaces or arguments.
opener = xdg-open
# One pinned folder per line, up to 256 (see Pinned folders).
pin = /mnt/data
```

| Key | Values | What it does |
|-----|--------|--------------|
| `sort` | `size` (default), `name`, `date`, `items` | sort order of the Storage folder list (the `Storage sort` row in Settings) |
| `hidden` | `yes` / `no` | hidden files in both views; when not set, Storage shows them and Files hides them |
| `apparent-size` | `yes` / `no` (default `no`) | like `--apparent-size`: count file sizes instead of real disk usage |
| `one-file-system` | `yes` / `no` (default `no`) | like `-x`: skip other disks |
| `theme` | `default` (the default), `light`, `mono`, `orange`, `nord`, `gruvbox`, `catppuccin-mocha`, `tokyo-night`, `system` | colors; see [Themes and icons](#themes-and-icons) |
| `icons` | `nerd` (default), `unicode`, `ascii` | icons; see [Themes and icons](#themes-and-icons) |
| `look` | `flat` (default) / `boxed` | look of the lists in Files |
| `mouse` | `on` (default) / `off` | the mouse in both screens |
| `dirs-first` | `yes` / `no` (default `no`) | folders before files in Files (the `Folders first` row) |
| `files-sort` | `name` (default), `size`, `date` | how Files sorts a folder at the start (the `Files sort` row; `s` changes it for now) |
| `files-reverse` | `yes` / `no` (default `no`) | Files sorts the other way round (the `Files order` row; `S` flips it for now) |
| `dates` | `relative` (default) / `fixed` | recent times as `5 h ago` and `yesterday`, else always the date and time |
| `units` | `binary` (default) / `decimal` | `1 KiB = 1024 bytes` (as `du`, `ls`) or `1 kB = 1000 bytes` |
| `size-colors` | `yes` (default) / `no` | sizes colored by size in the lists |
| `disk-bars` | `yes` (default) / `no` | a usage bar for each disk (off: the free space as text) |
| `sidebar` | `auto` (default), `on`, `off` | the sidebar in Files; `auto`: shown from 80 columns and 16 rows (see [The window size](#the-window-size)); `on`/`off` (also `yes`/`no`) do not follow the size |
| `sidebar-width` | `auto` (default) or `16` to `40` | width of the sidebar in cells; `auto`: by the screen width, never wider than half the window |
| `preview` | `yes` / `no` (default `no`) | the preview pane at the start |
| `history` | `on` (default) / `off` | folder sizes and item counts of earlier full scans, no names, kept for the growth list (`n` in Storage); `off`: nothing is read or written |
| `start-view` | `files` (default) / `storage` | the view at the start without a folder argument |
| `start` | `<folder>` | where Files starts (kept as written; an absolute path, without a `.` or `..` part); a folder that is gone gives the home folder and a message |
| `scroll` | `1` to `10` (default `3`) | rows per turn of the mouse wheel |
| `double-click` | `200` to `800` (default `400`; `ms` may be written) | two clicks within this time open a row |
| `terminal` | `<program>` | the program `t` starts (kept as written); leave the key out for automatic: `$TERMINAL`, else the first terminal in `PATH`; one program, no spaces or arguments |
| `opener` | `<program>` | the program `o` and `Enter` start to open a file (kept as written); leave the key out for `xdg-open`; one program, no spaces or arguments; an opener that cannot be used falls back to `xdg-open` with the reason |
| `pin` | `<folder>` | one pinned folder per line, up to 256 (see Pinned folders) |

Key names are not case-sensitive and `_` and `-` are treated alike; values are read in lower case, and `yes`/`true`/`on`/`1` and `no`/`false`/`off`/`0` all work. The `start`, `terminal`, `opener` and `pin` values keep their text as written. The older Dutch keys and values (`sorteren = naam`, `thema = licht`, `muis`, `uiterlijk`) are still accepted.

- Command line options win over the config file (they can only switch `--apparent-size` and `-x` on).
- An unknown key or a bad value gives one message at the bottom (`Config file: line N: …; the defaults apply there`); with more than one problem the message ends with `(and N more: Settings, Config file)`, and the `Config file` row in Settings (`,`) lists them all. That line then uses its default.
- No setting can switch off a question, a check or the dry run.
- `-s` ignores the config file, so scripts always get the same result.

### Settings view

`,` opens the Settings screen, from a folder and from every other Files view; the `, Settings` line in the sidebar does the same. Opening it closes the view you were in; `,`, `Esc` or `Backspace` then shows the folder again.

One row per setting.

- `Enter`, `Space`, `→` or `l` give the next value and `←` or `h` the previous one; the values go round.
- `Show hidden` starts as `not set` when the key is not in the config file: Storage then shows hidden entries and Files hides them.
- The `Terminal`, `Opener` and `Start folder` rows are typed: `Enter` opens a field under the rows, `Enter` again saves what you typed and an empty field puts that key back to its default (`Esc` cancels).
- The last row, `Keys`, opens the key screen (see [Change the keys](#change-the-keys)).
- With the cursor on the `Theme` row a sample line shows each kind of thing in its color (when the window has room), and the note of that row says when `NO_COLOR` is set or the terminal shows only 16 colors.
- The line under the rows (when the window has room for it) says where a change is saved.

The rows, in the order of the screen; the default comes first:

| Row | Values | What it does |
|-----|--------|--------------|
| `Mouse` | `on` (default) / `off` | the mouse in both screens |
| `Theme` | `standard` (default), `light`, `mono`, `orange`, `nord`, `gruvbox`, `catppuccin-mocha`, `tokyo-night`, `system` | colors; see [Themes and icons](#themes-and-icons) |
| `Icons` | `nerd` (default), `unicode`, `ascii` | icons; see [Themes and icons](#themes-and-icons) |
| `Look` | `flat` (default) / `boxed` | look of the lists |
| `Show hidden` | `not set` (default) / `yes` / `no` | hidden entries; `not set`: Storage shows them and Files hides them |
| `Storage sort` | `size` (default), `name`, `date`, `items` | how Storage sorts a folder |
| `Files sort` | `name` (default), `size`, `date` | how Files sorts a folder |
| `Files order` | `normal` (default) / `reversed` | the other way round |
| `Folders first` | `off` (default) / `on` | folders before files in Files |
| `Dates` | `relative` (default) / `fixed` | `5 h ago` and `yesterday`, or always the date and time |
| `Units` | `binary` (default) / `decimal` | `1 KiB = 1024 bytes` (as `du`, `ls`) or `1 kB = 1000 bytes` |
| `Size colors` | `on` (default) / `off` | sizes colored by size |
| `Disk bars` | `on` (default) / `off` | a usage bar for each disk (off: the free space as text) |
| `Sidebar` | `auto` (default) / `on` / `off` | the sidebar in Files; `auto`: shown from 80 columns and 16 rows |
| `Sidebar width` | `auto` (default), `16`, `18`, … `40` | the width in cells; `auto`: by the screen width, never wider than half the window |
| `Preview` | `off` (default) / `on` | the preview pane at the start |
| `Scan history` | `on` (default) / `off` | folder sizes of past scans, no names, for `n` in Storage |
| `Start in` | `files` (default) / `storage` | the view at the next start without a folder argument |
| `Start folder` | `home folder` (default) or a folder | where Files starts at the next start; a folder that is gone gives the home folder and a message |
| `Wheel step` | `1` … `10` (default `3`) | rows per turn of the mouse wheel |
| `Double click` | `200` … `800` ms (default `400`) | two clicks within this time open a row |
| `Terminal` | `automatic` (default) or a program | the program `t` starts; `automatic`: `$TERMINAL`, else the first terminal in `PATH` |
| `Opener` | `xdg-open` (default) or a program | the program `o` and `Enter` start to open a file |
| `Config file` | `no problems` / `1 problem` / `N problems` | every problem in the config file; `Enter` shows them (that line uses its default) |
| `Keys` | `default` / `1 changed` / `N changed` | `Enter` opens the key screen (see [Change the keys](#change-the-keys)) |

The defaults are what the screens did before: nothing looks different until you pick another value.

A change is used at once, without a restart:

- the colors and icons change, the look of the lists changes, the mouse turns on or off, `Show hidden` applies to both views, the Storage list follows the new sort key, the Files list follows `Files sort`, `Files order` and `Folders first`, and the dates, the units, the size colors, the disk bars, the sidebar and its width, the preview pane, the wheel step and the double-click time change right away; `Scan history` takes effect at once as well;
- `Start in` and `Start folder` are used at the next start.

It is saved to the config file (`~/.config/cakefs/config`) in the same step:

- only the last line of that key becomes `key = value` (a line at the end when the key is not there yet; a Dutch alias such as `muis` becomes the English key), and comments, other keys, pins and line endings stay as they were;
- a missing file is created (0600, in a folder 0700); the change is logged first (`SETTING`) and the file is written atomically, as a pin is;
- when the config file or its folder is a symlink, the change is refused and not used: edit the file by hand;
- `--dry-run` uses a change for this session only and saves nothing.

| Key | Action |
|-----|--------|
| ↑/↓  j/k | up / down |
| g / G  PgUp / PgDn | top / bottom |
| Enter  Space  →  l | next value |
| ←  h | previous value |
| ,  Esc  Backspace | back to the folder |
| T  H  '  V | trash view, recent files, pinned folders, devices |
| u | undo the last trash, rename or move (confirm with `y`) |
| b | sidebar on/off for now |
| Tab | Storage view |
| q | quit |
| ? | help |

`d`, `D`, `m`, `c`, `r`, `n`, `N`, `a`, `i`, `s`, `S`, `.`, `/`, `o`, `P` and `y` do nothing here; they only show `Not in this list: Enter changes the setting.`

### Change the keys

Every action of Files and Storage has a name and a default key. `key.<action> = <key>[, <key>]` in the config file gives the action other keys, for example:

```
key.trash = x
key.down = j, C-n
key.refresh = F5
```

A key is one character (`x`, `X`), `Space`, `C-x` (Ctrl), `A-x` (Alt) or `F1` to `F12`; capitals stay capitals (`d` and `D` are different keys). An action may have more than one key, separated by commas. The names, each with the default key and where it works (`Files`, `Storage` or `both`), in the order of the screen:

| Action | Default key | Where |
|--------|-------------|-------|
| `quit` | `q` | both |
| `help` | `?` | both |
| `settings` | `,` | both |
| `up` | `k` | both |
| `down` | `j` | both |
| `top` | `g` | both |
| `bottom` | `G` | both |
| `open-here` | `l` | both |
| `back` | `h` | both |
| `open` | `o` | both |
| `copy-path` | `y` | both |
| `sort` | `s` | both |
| `reverse` | `S` | both |
| `hidden` | `.` | both |
| `filter` | `/` | both |
| `find` | `f` | Files |
| `refresh` | `F` | Files |
| `sidebar` | `b` | Files |
| `preview` | `p` | Files |
| `mark` | `Space` | both |
| `mark-all` | `a` | both |
| `invert` | `i` | both |
| `rename` | `r` | Files |
| `new-folder` | `n` | Files |
| `new-file` | `N` | Files |
| `undo` | `u` | Files |
| `trash-view` | `T` | Files |
| `recents` | `H` | Files |
| `pinned` | `'` | Files |
| `devices` | `V` | Files |
| `terminal` | `t` | Files |
| `properties` | `I` | Files |
| `pin` | `P` | Files |
| `analyze` | `A` | Files |
| `copy-to` | `c` | both |
| `move-to` | `m` | both |
| `clip-copy` | `C` | Files |
| `clip-cut` | `M` | Files |
| `paste` | `v` | Files |
| `trash` | `d` | both |
| `delete` | `D` | both |
| `restore` | `R` | Files |
| `empty-trash` | `E` | Files |
| `show-in-files` | `f` | Storage |
| `clean-up` | `x` | Storage |
| `duplicates` | `F` | Storage |
| `largest` | `L` | Storage |
| `rescan` | `r` | Storage |
| `growth` | `n` | Storage |

The screen does the same without typing: `,` opens Settings and its last row, `Keys`, opens the screen. Every row shows the action, its keys and `(default)` or `(changed)`.

- `Enter` and then the new key gives the action that key; `Backspace` (also `Delete`) gives the action its default key back, and the last row, `Reset all keys`, puts every key back after `y`.
- A key another action already has is never taken silently: the screen asks `s` to swap the two keys (the other action gets the old one), and any other key, also `Esc`, changes nothing; `Esc`, `h`, `←` or `,` goes back to the settings rows.
- A change is used at once and saved to the config file like any other setting: only the `key.*` lines change (comments, other lines and line endings stay), the change is logged first (`SETTING`), `--dry-run` keeps it for this session only, and a config file or config folder that is a symlink is refused.

Keys that can never be changed: the arrow keys, `Enter`, `Esc`, `Tab`, `Backspace`, `PgUp`/`PgDn`, `Home`/`End`, `Ctrl+C` and `1`-`9` (the home folders in Files). Dialogs and text fields always get the real key (`y`, `n`, `Esc`, typing). A default key that was given to another action does nothing any more. `delete` (delete for good) and `empty-trash` (empty the trash) only accept a key that is hard to press by accident — a capital letter, `C-x`, `A-x` or `F1`-`F12` — and they keep their own question, with typing the word.

A bad line — an unknown action, a key that is not a key, a fixed key, or a key another action already has — gives one message at start (`Config file: line N: …; the defaults apply there`) and that action keeps its default key. A name that both views have (like `trash`) applies to both; when a line clashes in one view only, that view keeps its default and the line applies in the other.

The right-click menu always works, whatever you rebound, and shows your keys; the help screen and the status bars show the keys in use.

### Mouse

The mouse works in both screens, and only when it is on: `mouse = on|off` in the config file (also `muis`), on by default. Switch it in Settings. When it is off, CakeFS never puts the terminal in mouse mode, so you select and copy text with the mouse as usual.

What the clicks do is described under [Mouse and right-click menu](#mouse-and-right-click-menu); in short:

- a left click selects a row, a second click does what `Enter` does, a right click opens the menu (Files only), and the wheel moves three rows (the `Wheel step` and `Double click` settings change those);
- a left click on a hint in the bottom bar does what that key does; the hints that are not a single key (two keys in one, a `C-x` combination) and the hints for deleting for good and emptying the trash are never clickable;
- no click works while a prompt, the filter or an action is on screen (a dialog only takes its close key and the wheel in a list; a left click closes the help); the mouse never answers a question.

### Look

`look = flat | boxed` in the config file (also `uiterlijk`) says how the lists of Files look; the `Look` row in Settings switches it. `flat` is the default.

The flat look:

- no frame around the list;
- the selected row is a bar over the full width, with a small accent mark `▎` before the name and the name in the accent color (not in the light theme, where that combination is too faint); with 24-bit colors and a theme with its own colors the bar is a soft tint of the accent (see [Themes and icons](#themes-and-icons));
- a thin line runs under the path bar (when the window is at least 16 lines tall) and between the sidebar and the list; both are dimmed;
- a folder is marked by its arrow, `›` or `▾` when it is open, and by its color, without a `/` after the name;
- in the sidebar the place you are in stands on a colored bar; the headings are dim and in capitals, and the one of the section you are in takes the accent color;
- the home folders there show an icon in place of `1`-`9` (with the Nerd icons each well-known folder its own), and every disk stands with a dim line under its name holding a thin bar of the space used and the percentage (`━━━━━━╸─────  54%`), green, yellow from 75% and red from 90%; with the ASCII icons the bar is `======-----`, and when the sidebar is too narrow for a bar that line keeps `X free`.

The boxed look is the one Files had before: a rounded box around the selected row, a `/` after a folder and its name in bold, and the free space at the right on the disk's own line.

The look is for Files only: Storage looks the same in both, and the keys stay the same (`1`-`9` still jump to the home folders that show an icon).

## Themes and icons

### Themes

`theme` in the config file: `default`, `light`, `mono`, `orange`, `nord`, `gruvbox`, `catppuccin-mocha` or `tokyo-night`, the same list as the `Theme` row in Settings.

- `default` (Settings shows and saves it as `standard`) leaves the terminal's own colors as they are, so the palette of your terminal applies;
- `light` is for a light background; `mono` has no colors;
- `orange` keeps the terminal background and turns the accent orange (256-color 208), with a dark orange selected row when 24-bit colors are used (with 256 colors that bar stays the terminal's gray);
- `nord`, `gruvbox`, `catppuccin-mocha` and `tokyo-night` bring their own colors and fill the whole screen: the list on their own background, the sidebar, the title bar and the status bar a shade darker.

`theme = system` (also `desktop`) follows the colors of your desktop: it reads the palette of the active Omarchy theme from `$XDG_STATE_HOME/omarchy/current/theme/colors.toml` (normally `~/.local/state/omarchy/current/theme/colors.toml`) and fills the whole screen with it, the same way as the themes above.

- The file is read only when it is a regular file of yours (never through a symlink), at most 16 KiB of UTF-8 text, and only `"#rrggbb"` values count.
- When you switch the desktop theme, the program follows within about a second, without a restart.
- A color that would be hard to read is moved towards the text color once, when the palette is loaded; when the palette cannot be made readable, or the file is missing or not valid, the default theme is used with one message in the status bar.
- The same rules for `COLORTERM`, 256 colors and `NO_COLOR` apply. On another desktop use one of the themes above; the `default` theme already follows the palette of your terminal.

The themes with their own colors (`nord`, `gruvbox`, `catppuccin-mocha`, `tokyo-night` and `system`) need a 256-color or truecolor terminal.

- 24-bit colors are used only when `COLORTERM` holds `truecolor` or `24bit`; otherwise the nearest 256-color is used.
- When `TERM` does not say `256color` and `COLORTERM` says neither `truecolor` nor `24bit`, such a theme falls back to `default`, with one message in the status bar: `theme nord needs 256 colors; this terminal reports 16: default is used`.
- `NO_COLOR` (set and not empty) always wins: the theme is `mono`, whatever the file says.
- Every color is picked to stay readable: text keeps a contrast of at least 4.5 against the background of the list, and frames and icons at least 3.0.

### Icons

`icons = nerd | unicode | ascii`: the marks before names in Files. `nerd` is the default (`icons = default` and `standard` also mean `nerd`): Nerd Font glyphs from the Material Design block of Nerd Font version 3, and Omarchy ships such a font.

- A terminal without a Nerd Font shows empty or wrong boxes with `nerd`: set `icons = unicode` in the config file, or switch the `Icons` row in Settings (`,`).
- `unicode` uses plain characters most fonts have; `ascii` uses only ASCII in the icons.
- This setting is for Files, and with `nerd` the folder list of Storage also shows the icons; the theme is for the whole program.

With the Nerd icons every well-known thing has its own glyph:

- each home folder in the sidebar (Documents, Downloads, Music, Pictures, Videos, Desktop, Games, Projects, ...);
- the views in the sidebar (a clock for Recents, a bin for Trash, a pin for Pinned, a disk for Devices, a gear for Settings);
- the disks by sort (internal, removable, network, optical);
- the file kinds: image, audio, video, archive, pdf, text, code, config (`cfg`, `conf`, `desktop`, `ini`, `json`, `service`, `toml`, `yaml`, `yml`), program (a file with an execute bit), link, special file (a pipe, device or socket) and folder.

The kind comes from a fixed list for the exact part after the last dot or the exact folder name, never from the file content, and an execute bit wins over the extension. Every icon is exactly two cells wide (the glyph and a space) in all three sets.

In the flat look the sidebar's home folders show an icon in place of `1`-`9` and the views an icon in place of their key; in the boxed look home folders keep `1`-`9` and the views their key. Without Nerd icons the views always show their key.

- In the `unicode` set the marks are, for example, `▣` image, `♪` audio, `▶` video, `▤` archive, `≡` text and pdf, `·` plain (also code and config), `*` program, `@` link, `◇` special and `■` folder; in the sidebar a few home folders have their own mark too (`≡` Documents, `↓` Downloads, `♪` Music, `▣` Pictures, `▶` Videos).
- In the `ascii` set a folder is `#`, a file `.`, a link `@`, a program `*` and a special file `=`; in a UTF-8 locale the rest of the screen (frame lines, `›`) is still Unicode, and with `LANG=C` everything is ASCII. Without a UTF-8 locale the icons are always ASCII, whatever the config file says.
- `NO_COLOR` and the `mono` theme keep the icons, without color.

### Colors by file kind

The mark before a name in Files takes the color of what the entry is: a folder, a link, an executable file, an archive, an image, audio or video, and a special file (a pipe, a device or a socket; `◇` in the Unicode set).

- An executable (a file with an execute bit) wins over the name and is marked `*` in the Unicode and ASCII sets (`nerd` gives it its own glyph): `cat.jpg` with an execute bit is a program, not an image.
- The kind comes from the exact part after the last dot, from a fixed list (`png`, `jpg`, `webp` … for images, `mp3`, `flac`, `ogg` … for audio, `mkv`, `mp4`, `webm` … for video, `zip`, `tar`, `gz` … for archives), never from looking inside the file: `photo.jpgx`, `photo.xjpg`, `jpg` and `.jpg` are plain files.
- Everything else stays dim: plain, code, text, pdf and config files, though with the Nerd icons each of those still gets its own glyph (in the Unicode set text and pdf share `≡`, and code, config and plain files stay `·`).

The default theme draws all of it with the 16 colors of your terminal, so your palette decides how it looks; the themes with their own colors bring their own.

### Softer look

The softer look goes beyond the lists.

- The title bar of Files shows the folder icon of the folder shown at the start (the home icon in your home folder), with the last part of the path in bold, and key caps in the bottom bar use a calm color (the theme's selection color).
- In a folder, from 100 columns wide, the status bar starts with `N items · X free` for the folder shown: the number of entries and the free space of its disk. Below 100 columns, as in an 80x24 window, only the keys show.
- In Storage the usage bars turn yellow from 1 GiB and red from 10 GiB, like the size beside them (display only).
- Dialogs get more room around the text from a window of 60x20. A dialog title is a colored label: the title in black on the color of the dialog (accent for info, yellow for a warning or the trash, red for danger; reversed bold with `mono`), and a danger dialog keeps its capitals and its double border.

With 24-bit colors (`COLORTERM` holds `truecolor` or `24bit`), the selected row in the flat look gets a soft tint of the accent in the themes with their own palette (`nord`, `gruvbox`, `catppuccin-mocha`, `tokyo-night` and `system`); `orange` keeps its dark orange bar (`#4a3210`). The tint is the most accent (at most 22%) that keeps both the text and the accent at a contrast of at least 4.5 on it; when no tint passes that check, the theme's own selection color is used. The `default` theme and 256-color terminals use no 24-bit colors and keep the old selection color; with `mono` and with `NO_COLOR` the selection stays reversed, without colors.

## Safety

- **Ask first, trash first.** Nothing is deleted, moved, renamed, copied or pasted without a question. `d` moves to the trash after `y`; `D` deletes permanently only after `y` and typing the word `delete`; emptying the trash (`D` or `E` in the Trash view) asks `y` and the word `empty`.
- **Log first.** Every action is written to the log (`~/.local/state/cakefs/log`, or `$XDG_STATE_HOME/cakefs/log`) before it happens, and its result after. If the log line cannot be written, nothing happens. The log folder is protected by the guard too.
- **Dry run.** `--dry-run` shows and logs what would happen (`PLAN` lines) and changes nothing on disk; in Settings a change applies to this session only.
- **The guard (`Guard`).** Every action that changes something is checked first. Protected with everything inside them: `/` and the system trees (`/boot`, `/etc`, `/usr`, `/bin`, `/sbin`, `/lib`, `/lib64`, `/var`, `/proc`, `/sys`, `/dev`, `/run`, `/root`). Protected themselves: every home folder and every mount point. A system folder is refused as a destination. Nothing is renamed or created directly in `/`. A restore never goes into a system folder, into `/` or directly under it — except the top of the disk that holds the item's own trash. If a path cannot be resolved, the answer is no.
- **Never follows symlinks.** Deleting, moving or renaming acts on the link itself, never on what it points to; a folder is only expanded in the list when it really is a folder; properties and the searches never follow a link.
- **Never overwrites.** A conflict is chosen, not overwritten: `s` skips, `k` keeps both as `name (2).ext`, `Esc` cancels; a name that exists is refused (`NOREPLACE` for renames and moves).
- **Safe moves.** To another disk the item is copied, compared byte for byte and only then removed; on an error or `Esc` the partial copy is removed and the original stays. Owner and extended attributes (xattrs) come along; if that is not possible, the move stops and the original stays. Free space is checked before copying.
- **Never runs a program.** `o` and `Enter` hand a file to your opener (`opener = <program>`, else `xdg-open`) and never run the file itself: a file with an execute bit (also behind a symlink) and a `.desktop` launcher are refused. The only programs CakeFS starts are that opener and the terminal for `t`; the terminal starts only after `y` and its checks, and clean-up commands are only shown and copied, never run.
- **No root.** The interactive screen refuses to start as root, because a slip could remove system files; `-s`, `--help` and `--version` still work, and `--update` never runs as root.
- **Undo is one step, this session.** `u` undoes the last trash, rename or move after a question; the record lives in memory only, there is no redo, and `D`, a copy, a pasted copy, a restore and an empty cannot be undone.
- **The terminal is restored.** After quit, an error, a panic, Ctrl+C, closing the terminal or `kill`, the terminal is put back; a running action then stops the same safe way as with `Esc`.

## Speed

Measured on build ee8baa8 (defaults), 7 rounds alternating, in a temp dir, pty 140x40, warm cache, load 2.8-3.1 on 6 cores.

Open and list (median):

| case | cakefs | ls | ls -f | ls -l | eza -l |
|------|-----------------|----|-------|-------|--------|
| small folder (40 items) | 3.7 ms | - | - | 3.9 ms | 5.2 ms |
| 100k folder, first rows vs all output in a pty | 26.9 ms | 345.7 ms | 104.6 ms | 700.2 ms | 779.1 ms |
| 100k folder, ls to /dev/null | - | 171.9 ms | - | 499.1 ms | not measured (eza writes nothing when output is not a terminal) |
| memory (RSS), 100k folder | 20.0 MiB | 26.5 MiB | 26.0 MiB | 27.3 MiB | 230.5 MiB |

`j`/`k` in the 100k folder: key to first byte, median 1.10 ms, p99 1.53 ms, max 2.62 ms, 0 of 300 above 5 ms.

Not the same work: `ls` prints all 100,000 lines; CakeFS also reads and sorts the whole folder but draws only the first screen.

Disk usage, tree of 200,000 files: `cakefs -s` 70.2 ms (with `--apparent-size` 65.5 ms), `du -s` 271.1 ms. CPU time is almost the same (271 ms vs 268 ms): it is faster because the work is spread over several cores. Memory 12.8 MiB vs 11.2 MiB. Totals match `du -sB1` exactly (819,195,904 bytes; with apparent size 160,900,000). A second check on a tree of 50,100 files gave 22-23 ms vs 64 ms.

Find from the name index (`f`), measured on a test tree of 1,000,000 names, 6 cores: the index is built in about 0.3 s, the whole process stays under 100 MB, and typing a key updates the list in under 10 ms (p99 8.2 ms under load).

Not measured because not installed: nnn, yazi, ranger, mc, lf, vifm, broot, xplr, ncdu, gdu, dust, dua, hyperfine. So there is no comparison of key latency with another file manager. Cold cache was not measured (needs root).

## Troubleshooting

- **Empty boxes or wrong symbols where the icons should be.** The default icon set `nerd` needs a Nerd Font in your terminal. Set `icons = unicode` in the config file, or switch the `Icons` row in Settings (`,`). With `icons = ascii` only ASCII marks are used.
- **A colored theme looks like the default.** The themes with their own colors need a 256-color or truecolor terminal; on a 16-color terminal they fall back to `default` with one message in the status bar, for example `theme nord needs 256 colors; this terminal reports 16: default is used`. Check `TERM` (256color) and `COLORTERM` (`truecolor` or `24bit`). `NO_COLOR` always gives `mono`, and without a UTF-8 locale (for example `LANG=C`) everything is drawn in ASCII.
- **Text selection with the mouse does not work.** With the mouse on, CakeFS uses the mouse for clicks and the wheel in both screens. Hold Shift while dragging to select text (that works in kitty, foot, alacritty, ghostty and most terminals), or set `mouse = off` in the config file or in Settings.
- **The first scan of a disk is slow.** The first scan of a cold disk can take long (for example 73 seconds for 3.5 million files right after booting); a second scan is much faster. The screen appears at once and fills in while the scan runs, and `Esc` stops it.
- **`--update` refuses: "belongs to the package manager".** A program under `/usr` belongs to the package manager: update it with pacman or an AUR helper. `--update` also refuses to run as root, and only replaces a program of yours in a folder only you (or root) can change.
- **A setting or pin is refused: "is a link (for example from a dotfiles tool); the program does not change it there, edit it by hand".** The config file or its folder is a symlink. Reading settings still follows the link, but writes (a Settings change and a pin) are refused; edit the file by hand.
- **Where are the log and the config?** Log: `~/.local/state/cakefs/log` (`$XDG_STATE_HOME/cakefs/log` when that is set). Config: `~/.config/cakefs/config` (`$XDG_CONFIG_HOME/cakefs/config`). Every action is logged before it happens; `--dry-run` also only writes to the log.
- **A line in the config file is ignored.** The program says `Config file: line N: …; the defaults apply there`, or that the file is ignored, for an unknown key, a bad value, a file larger than 64 KiB, a non-regular file or non-UTF-8 text. That setting uses its default.
- **Files and Storage show different hidden files.** When `hidden` is not in the config file, Storage shows hidden entries and Files hides them; set `hidden = yes|no` to make both the same, or use `.` in either view.
- **`t` does not start a terminal.** It needs `terminal = <program>` in the config file (or the `Terminal` row in Settings, `,`), `$TERMINAL`, or one of `xdg-terminal-exec`, `alacritty`, `ghostty`, `kitty`, `foot`, `wezterm`, `xterm` in `PATH`; the status bar says why when it finds none or refuses one. The value is one program, without arguments.

## Known limitations

- FAT and exFAT USB sticks cannot store xattrs. Moving files with xattrs (for example browser downloads) to such a stick therefore stops safely. Copying (`c`) works.
- Hard links inside a moved or copied folder become separate files.
- The first scan of the whole computer can take long when the disk is still "cold", for example 73 seconds for 3.5 million files right after booting. A second scan is much faster.
- Free space is checked before copying. If the disk still fills up during the copy, it stops safely and the original stays.
- After copying, the copy shows up in the list only after a new scan.
- Scanning a folder again (`r` or `F5`) can count a hard link that crosses the border of that folder once too often; a full scan counts exactly. The old entries of a folder stay in memory until you scan from the top again.
- If two programs finish a scan at the same moment, the last one to write the scan history wins; a program killed with `kill -9` can leave a hidden `.history.tmp-…` file behind in the cache folder, which is ignored.

## For developers

- Build: `cargo build --release` (program: `target/release/cakefs`)
- Check (fmt, clippy, tests): `scripts/check.sh`
- Tests: `cargo test`; tests that delete or move anything run only in temporary folders, and read-only system data for tests lives in `tests/fixtures/`.
- Layout of `src/`:
  - `main.rs`, `cli.rs` — start-up, command-line options, `--help`, root refusal.
  - `app.rs` — the app state, key routing between the screens and the action flow.
  - `storage/` — scanner, size tree, folder list, clean-up suggestions, duplicates and the Storage screens (`storage/ui/`, including `help.rs`).
  - `files/` — Files view state and keys, listing, preview, properties, search, rename-many, clipboard, the right-click menu, terminal, and the extra views in `files/views/` (trash, recents, find, pinned, devices, settings, look).
  - `core/` — shared safe core: safety guard, log, trash, delete/move/copy engines, mounts, config, undo, theme, system theme, recent files.
  - `ui/` — drawing widgets, theme colors and icons; `tui.rs` — terminal setup and restore; `update.rs` — `--check-update` and `--update`; `testdir.rs` — temporary folders for the tests.

## License

MIT — see [LICENSE](LICENSE).
