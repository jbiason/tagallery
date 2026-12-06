# Tagallery

*An image gallery that sorts your pictures by tags instead of folders.*

---

> **A confession, before anything else.**
>
> This project was vibecoded. I described what I wanted, and an AI wrote the
> code. I read some of it. I ran all of it. I understood a respectable portion.

---

## What it does

Tagallery shows every image in its library as a grid of thumbnails. You give
each image tags when you add it, then find images by filtering on those tags
rather than by digging through folders.

- **Tag on import.** Adding images asks for each one's tags. The list of
  tags you already use narrows as you type, matching anywhere in the name
  (names starting with the text come first). Anything else becomes a new tag
  through the "Create" entry at the top of the list.
- **Similar images.** Adding an image warns when the library already has
  one that looks alike (resized, re-encoded, slightly edited or cropped a
  little differently; for animations, any of several frames across the clip
  counts), with its size. The 🔍 button next to a match shows both side by side, to keep the
  library's image (the new one goes to the trash) or replace it with the new
  one, which takes over its tags. In full view, S lists the images similar to the open one, with their
  sizes and tags. Libraries from older versions are indexed (again, for
  libraries from 1.2) in the background the first time they're opened.
- **Delete.** Del deletes the image open in full view, or the one being
  added. The file and its tag file go to the desktop's trash; if the trash
  isn't available, Tagallery asks before deleting them for good.
- **Filter by tags.** The sidebar narrows the grid to images that have every
  tag in the filter, and suggests related tags found on the matching images.
- **Full view.** Click a thumbnail (or pick it with the arrow keys and
  press Enter) to open it filling the window, then move
  through the filtered images with the arrow keys. The image's tags are
  shown in the window's bottom-left corner.
- **Tag maintenance.** Change a tag (✏ next to it in the sidebar, or
  **Change tag…**): a new name renames it, and the name of another tag moves
  its images to that tag and deletes it. Either way, the images' tag files
  are updated.
- **Formats:** JPEG, PNG, WebP, GIF (animated too), BMP and TIFF.
- **Your files stay put.** Images are never copied or moved. The library is a
  single SQLite file that stores their paths, relative to the folder it sits
  in, so that folder can be moved or synced as a whole (see
  [The library folder](#the-library-folder)).
- **Sidecar files.** Next to each added image, Tagallery writes a thumbnail
  (`.tmb_<filename>`) and its tags (`.<filename>.tag`, one tag per line).
  Tags can travel with the images, and you can write the tag files yourself
  before importing (see [Tagging before importing](#tagging-before-importing)).
- **System fonts.** The interface uses your desktop's fonts and font size:
  GNOME's interface and monospace fonts (including its large-text setting),
  or KDE Plasma's general and fixed-width fonts. Elsewhere it falls back to
  the system's default fonts (via fontconfig on Linux) at egui's sizes.

## Download

Ready-made Linux binaries (x86_64) are on the
[releases page](https://codeberg.org/jbiason/tagallery/releases). Each
release has a `.tar.gz` with the binary, the desktop entry, the icons and
the license, plus a `.sha256` file to check the download. The binary needs
glibc 2.31 or newer (Ubuntu 20.04, Debian 11, Fedora 32, RHEL 9 or later;
SteamOS works too).

```sh
sha256sum -c tagallery-v1.0.0-x86_64-linux.tar.gz.sha256
tar xzf tagallery-v1.0.0-x86_64-linux.tar.gz
cd tagallery-v1.0.0-x86_64-linux
./tagallery
```

To install it with the menu entry and icon, see
[Desktop entry and icon](#desktop-entry-and-icon), using the files from the
archive instead of the `target/release` and `assets` paths.

## Building

You'll need a recent stable Rust toolchain (the code uses the 2024 edition)
and a C compiler and linker, since SQLite is compiled into the binary.

```sh
cargo build --release
```

The binary ends up in `target/release/tagallery`. No database server or
anything else to install.

Versions follow [semantic versioning](https://semver.org). To publish a
release, bump the version in `Cargo.toml`, commit, tag it as `vX.Y.Z`, push
the commit and the tag, and run `CODEBERG_TOKEN=<token> ./release.sh`. The
token needs read and write access to the repository. The script builds the
tag in an Ubuntu 20.04 [distrobox](https://distrobox.it) named `ubuntu20`
(with `build-essential` and Rust from rustup under `/opt/rust`), so the
binary works with glibc 2.31 and newer, and uploads the archive to Codeberg.

### Desktop entry and icon

To start Tagallery from your application menu and show its icon in the
taskbar, install the desktop entry and the icon:

```sh
install -Dm755 target/release/tagallery ~/.local/bin/tagallery
install -Dm644 assets/tagallery.svg ~/.local/share/icons/hicolor/scalable/apps/tagallery.svg
install -Dm644 assets/tagallery.desktop ~/.local/share/applications/tagallery.desktop
```

The desktop entry runs `tagallery`, so `~/.local/bin` must be in your
`PATH` (or put the binary somewhere else that is). The icon is also built
into the binary, but Wayland desktops ignore that and only show the icon
from an installed desktop entry.

## Usage

```sh
# Open your vault (see "Vaults" below)
tagallery

# Use a specific library instead; a directory means <dir>/tagallery.db
tagallery --db-path ~/Pictures
TAGALLERY_DB=~/Pictures tagallery

# Find images not in the library yet and ask for their tags
# (the folder must be inside the library folder, here ~/Pictures)
tagallery --db-path ~/Pictures scan ~/Pictures/holiday
tagallery --db-path ~/Pictures scan -r ~/Pictures   # include subdirectories

# Without a window: add only images whose .tag file lists tags,
# and print the ones that were skipped
tagallery --db-path ~/Pictures scan -r --no-gui ~/Pictures
```

Images can also be added from inside the app: **Add images…** in the
sidebar picks files, and **Add folder…** works like `scan`, asking whether
to include subfolders.

### Vaults

A vault is a library you have registered: a folder holding the images and
their database, `tagallery.db`. The list lives in
`~/.config/tagallery/tagallery.toml` (on Windows, in `%APPDATA%\tagallery`).

- On the first run, Tagallery asks you to choose the folder for your first
  vault.
- With a single vault, it opens straight away.
- With several, it starts with the vault list, where you can open a vault
  or delete it from the list. Deleting only removes the entry; the folder,
  its images and its database are left alone. The last vault can't be
  deleted.
- **Add vault…**, at the top of the sidebar, registers another folder and
  switches to it.

`--db-path` (or `TAGALLERY_DB`) skips all of this and opens that library.
`scan --no-gui` needs to know which library to use, so with several vaults
(or none yet) it asks for `--db-path`.

### The library folder

The folder the database file is in is the *library folder*. Images must
be in it or in a folder below it; adding images from anywhere else fails
with an error. Paths are stored relative to it, so you can move, copy or
sync the whole folder (database and images together) and the library keeps
working.

Symbolic links are followed before checking: a link inside the library
folder that leads outside it counts as outside, and scans skip it. A link
leading to an image inside the folder is added under the image's real
path, so it isn't added twice. Linked folders are never scanned into.

Libraries created before this rule keep working: paths inside the library
folder are converted the first time the library is opened, and images
outside it stay where they are, stored with their full path.

### Tagging before importing

You don't have to type every tag in the app. Before importing, write a tag
file next to each image: a hidden file named after the full image name,
extension included, with one tag per line.

```
~/Pictures/holiday/beach.jpg
~/Pictures/holiday/.beach.jpg.tag
```

```
beach
holiday
2026
```

Blank lines and spaces around tags are ignored, and repeated tags are
dropped (case doesn't matter). When the image is imported, these tags come
pre-filled in the tag dialog, ready to accept or change. With
`scan --no-gui`, images that have tags this way are added without asking,
and the rest are listed so you can deal with them later. Since the tag
files are plain text, a script can generate them from wherever your tags
already live.

Tagallery keeps the files up to date when you edit tags in the app, so
they also work as a backup. Delete the database, scan again, and every
image comes back with its tags.

### Keys

**Grid**

| Key      | Action                 |
|----------|------------------------|
| Ctrl+F   | Focus the tag search   |
| Tab      | Switch between the grid and the sidebar (the search box) |
| A        | Add images (outside the search box) |
| D        | Add a folder (outside the search box) |
| R        | Change a tag (outside the search box) |
| Page Up / Page Down | Scroll by a screenful of rows |
| ← → ↑ ↓  | Move the highlight between images (outside the search box) |
| Enter / Space | Open the highlighted image in full view (outside the search box) |
| Home / End | Highlight the first / last image (outside the search box) |

**Sidebar**

| Key      | Action                                   |
|----------|------------------------------------------|
| ↑ / ↓    | Move through the filter's tags, the search box and the tag list |
| Enter    | In the search box, add the first matching tag to the filter; on a filter tag, remove it; on a listed tag, add it |
| Esc      | Clear the search; on a tag, go back to the grid |
| Tab      | Back to the grid                         |

**Full view**

| Key        | Action                     |
|------------|----------------------------|
| ← / →      | Previous / next image      |
| Home / End | First / last image         |
| E          | Edit this image's tags     |
| S          | Show similar images (click one to open it; S or Esc closes) |
| Del        | Move the image to the trash |
| Ctrl+C     | Copy the image to the clipboard |
| F11        | Toggle fullscreen          |
| Esc        | Back to the grid           |

**Tag dialog**

| Key          | Action                                   |
|--------------|------------------------------------------|
| Enter        | Add the typed or highlighted tag         |
| Tab          | Complete the highlighted suggestion      |
| ↑ / ↓        | Move through the suggestions             |
| Backspace    | Remove the last tag (when the input is empty) |
| Del          | Move the image to the trash (when adding, and the input is empty) |
| Ctrl+Enter   | Save                                     |
| Ctrl+C       | Copy the image to the clipboard (copies the text instead when some is selected in the input) |

**Compare (🔍 on a similar image, while adding)**

| Key | Action                                             |
|-----|----------------------------------------------------|
| K   | Keep the library's image, move the new one to the trash |
| R   | Replace the library's image with the new one       |
| Esc | Close, back to adding                              |

**Add folder**

| Key | Action                       |
|-----|------------------------------|
| O   | Add this folder only         |
| S   | Include its subfolders       |
| Esc | Cancel                       |

**Change tag**

| Key          | Action                                   |
|--------------|------------------------------------------|
| (type)       | Search the tag dropdown                  |
| ↑ / ↓        | Move through the dropdown's matches, or the "Change to" suggestions |
| Enter        | Pick the highlighted tag; otherwise confirm |
| Tab          | Take the highlighted "Change to" suggestion |
| Esc          | Close the dropdown, or the dialog        |

## How it's put together

The core (`src/lib.rs` and its modules: database, library, gallery state,
tag files, thumbnails) knows nothing about any GUI toolkit. The egui front
end lives in `src/ui/`. The idea is that a different interface could be put
on top one day.

The idea is mine, anyway. I'm told the code agrees.

## License

Copyright (C) 2026 Julio Biason

This program is free software: you can redistribute it and/or modify it
under the terms of the GNU Affero General Public License as published by
the Free Software Foundation, either version 3 of the License, or (at your
option) any later version.

This program is distributed in the hope that it will be useful, but
WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY
or FITNESS FOR A PARTICULAR PURPOSE. See the GNU Affero General Public
License for more details.

You should have received a copy of the GNU Affero General Public License
along with this program, in the [`LICENSE`](LICENSE) file. If not, see
<https://www.gnu.org/licenses/>.
