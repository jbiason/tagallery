# Tagallery

*An image gallery that sorts your pictures by tags instead of folders.*

![Tagallery's main window: a grid of photos, with the tag list in the sidebar](docs/screenshot.png)

---

> **A confession, before anything else.**
>
> This project was vibecoded. I described what I wanted, and an AI wrote the
> code. I read some of it. I ran all of it. I understood a respectable portion.

---

## What it does

Tagallery shows your images as a grid of thumbnails. You give each image
tags when you add it, then find images by picking tags rather than by
digging through folders.

- **Tag as you add.** Each new image asks for its tags, suggesting the ones
  you already use as you type.
- **Filter by tags.** Pick tags in the sidebar to see only the images that
  have all of them.
- **Spot duplicates.** Adding an image warns when the library already has
  one that looks the same, even resized, re-encoded or cropped a little
  differently, and lets you compare the two side by side.
- **Your files stay put.** Images are never copied, moved or renamed. Move
  or sync the whole folder and the library keeps working.
- **Tags travel with the images.** Each image's tags are also kept in a
  small text file next to it, which doubles as a backup.
- **Works from the keyboard.** Most buttons show their shortcut, and the
  grid and sidebar can be used without the mouse.
- **Formats:** JPEG, PNG, WebP, GIF (animated too), BMP and TIFF.
- **Fits your desktop.** It uses your desktop's fonts and font size (GNOME
  and KDE Plasma, including GNOME's large-text setting).

## Getting started

1. **Download** the latest `.tar.gz` for Linux (x86_64) from the
   [releases page](https://codeberg.org/jbiason/tagallery/releases). It
   needs glibc 2.31 or newer: Ubuntu 20.04, Debian 11, Fedora 32, RHEL 9 or
   later, and SteamOS all work.

2. **Unpack and run it** (replace `vX.Y.Z` with the version you
   downloaded):

   ```sh
   sha256sum -c tagallery-vX.Y.Z-x86_64-linux.tar.gz.sha256   # optional check
   tar xzf tagallery-vX.Y.Z-x86_64-linux.tar.gz
   cd tagallery-vX.Y.Z-x86_64-linux
   ./tagallery
   ```

3. **Install it** (optional), to start it from your application menu and
   see its icon in the taskbar. From the same folder:

   ```sh
   install -Dm755 tagallery ~/.local/bin/tagallery
   install -Dm644 tagallery.svg ~/.local/share/icons/hicolor/scalable/apps/tagallery.svg
   install -Dm644 tagallery.desktop ~/.local/share/applications/tagallery.desktop
   ```

   The menu entry runs `tagallery`, so `~/.local/bin` must be in your
   `PATH`.

4. **Choose your library folder.** On the first run, Tagallery asks for the
   folder that holds your pictures, for example `~/Pictures`. It keeps its
   database there, in `tagallery.db`.

5. **Add images.** Click **Add folder…** in the sidebar, choose a folder
   (the library folder itself, or one inside it), and whether to include
   its subfolders. Tagallery then shows each image that isn't in the
   library yet and asks for its tags.

6. **Find them again.** Click a tag in the sidebar to show only the images
   that have it. Click more tags to narrow it down further.

## Using Tagallery

### The main window

The grid shows the images that match the filter: all of them when the
filter is empty. Click a thumbnail to open it in [full view](#full-view).

The sidebar on the right has:

- **Filter:** the tags you picked. Click one (it has a ✕) to take it out,
  or **Clear** to start over.
- **Search tags:** type to narrow the tag list.
- **The tag list:** with an empty filter, every tag; otherwise the tags
  found on the images shown, to narrow things down further. The number is
  how many images have that tag. Click a tag to add it to the filter, or ✏
  to [change it](#changing-a-tag).
- **Add images…** to pick image files, **Add folder…** to add every image
  in a folder that isn't in the library yet, and **Change tag…**.
- **Add vault…**, at the top, to open another library (see
  [Vaults](#vaults)).

| Key | Action |
|-----|--------|
| ← → ↑ ↓ | Move the highlight between images |
| Home / End | Highlight the first / last image |
| Enter / Space | Open the highlighted image in full view |
| Page Up / Page Down | Scroll by a screenful |
| Tab | Switch between the grid and the sidebar |
| Esc | Clear the filter |
| Ctrl+F | Go to the tag search |
| A | Add images… |
| D | Add folder… |
| C | Change tag… |

In the sidebar:

| Key | Action |
|-----|--------|
| ↑ / ↓ | Move through the filter's tags, the search box and the tag list |
| Enter | In the search box, add the first matching tag to the filter. On a tag in the filter, take it out. On a tag in the list, add it |
| Esc | In the search box, clear it. On a tag, go back to the grid |
| Tab | Back to the grid |

While you're typing in the search box, letters and the arrow keys go to
the search, not to the grid.

### Adding images

**Add images…** and **Add folder…** show the new images one at a time,
each in the tag dialog. Type a tag and press Enter to add it. The list
below suggests the tags you already use, matching anywhere in the name;
anything else becomes a new tag through the "Create" entry at the top.
When the tags are right, **Save** (Ctrl+Enter, or Enter with nothing
typed: a tag's Enter followed by another one) adds the image and moves on
to the next one.

- **Skip** leaves this image out and goes on to the next one.
- **Cancel** (Esc) stops adding; the images not handled yet are left out.
- **Delete** moves the image file to the trash (see
  [Deleting images](#deleting-images)).
- **Copy image** copies it to the clipboard.

**Add folder…** first asks whether to include the folder's subfolders:
press O for this folder only, S to include them, or Esc to cancel.

A strip along the bottom of the dialog shows the images added so far, the
one being added (outlined) and the next one (dimmed). To fix an image
added earlier, go back to it with Alt+← (or click it): it shows with its
saved tags. Saving then updates them and moves one image forward, Delete
removes it from the library and moves it to the trash, and **Back** (Esc)
returns to the image being added, with whatever you had typed for it
still there. Alt+→ moves forward, up to the image being added.

The same dialog, without Skip and Delete, edits the tags of an image
already in the library (E in full view).

| Key | Action |
|-----|--------|
| Enter | Add the typed or highlighted tag |
| ↑ / ↓ | Move through the suggestions |
| Tab | Complete the highlighted suggestion |
| Backspace | Remove the last tag (when nothing is typed) |
| Ctrl+Enter | Save |
| Enter | Save, when nothing is typed or highlighted |
| Alt+← / Alt+→ | Move through the images added so far (when adding) |
| Del | Move the image to the trash (when adding, and nothing is typed) |
| Ctrl+C | Copy the image (or the selected text, if any) |
| Esc | Cancel |

#### Similar images

If the library already has images that look like the one being added,
they're listed above the dialog's buttons, with their size compared to the
new one. "Looks like" survives resizing, re-encoding, small edits and
slightly different crops. For animations, any of several frames across the
clip can match.

The 🔍 next to a match opens both images side by side, with their size,
file size and tags:

- **Keep this and delete incoming** (K): the new image goes to the trash,
  and the library's image stays.
- **Replace with incoming** (R): the library's image goes to the trash,
  and the new one is added with all of its tags.
- **Close** (Esc): back to the tag dialog, nothing changes.

The first time you open a library from an older version, Tagallery looks
through its images in the background so they can be found as similar.
Matches can show up while that happens.

### Full view

Click a thumbnail, or highlight it and press Enter, to see the image
filling the window. Its tags are shown in the bottom-left corner: click
one to show only the images with that tag, or the "+" after it to add it
to the current filter; the image stays open either way. Moving the mouse
shows a bar with the file name, its dimensions and size, and the keys.

| Key | Action |
|-----|--------|
| ← / → | Previous / next image (of those matching the filter) |
| Home / End | First / last image |
| E | Edit the image's tags |
| S | List the images similar to this one |
| Del | Move the image to the trash |
| Ctrl+C | Copy the image to the clipboard |
| F11 | Fullscreen |
| Esc | Back to the grid |

S lists the images that look like the one open, with their sizes and
tags. Click one to open it (if the filter leaves it out, the filter is
cleared first); S or Esc closes the list.

When you go back to the grid, the image you were looking at is
highlighted, so the arrow keys carry on from there.

### Changing a tag

Click ✏ next to a tag in the sidebar, or **Change tag…** (C) to pick the
tag from a list, then type what it should become:

- **A new name** renames the tag on every image that has it.
- **The name of another tag** moves all its images to that tag and deletes
  the old one. Use this to merge tags.

The line under the name tells you which of the two will happen, and how
many images it affects. Either way, the images' tag files are updated.

| Key | Action |
|-----|--------|
| (type) | Search the tag list |
| ↑ / ↓ | Move through the tag list, or the tags suggested under the name |
| Enter | Pick the highlighted tag; otherwise confirm |
| Tab | Take the highlighted suggestion |
| Esc | Close the tag list, or the dialog |

### Deleting images

Del deletes the image open in full view, or the one being added. The file
and its tag file go to your desktop's trash, so you can get them back from
there. If the trash isn't available, Tagallery asks before deleting them
for good.

### Vaults

A vault is a library you've registered: a folder holding images and their
database. You can have several, say one for photos and one for
wallpapers.

- With a single vault, Tagallery opens it straight away.
- With several, it starts with the vault list, where you can open one or
  delete it from the list. Deleting only removes the entry: the folder,
  its images and its database are left alone. The last vault can't be
  deleted.
- **Add vault…**, at the top of the sidebar, registers another folder and
  switches to it.

The list is kept in `~/.config/tagallery/tagallery.toml`.

### The library folder

The folder the database is in is the *library folder*. Images must be in
it or in a folder below it; images from anywhere else are refused. Paths
are stored relative to it, so you can move, copy or sync the whole folder,
database and images together, and the library keeps working.

Symbolic links are followed first: a link inside the library folder that
leads outside it counts as outside, and **Add folder…** skips it. A link
to an image inside the folder is added under the image's real path, so it
isn't added twice. Linked folders are never looked into.

### Tagging before importing

You don't have to type every tag in the app. Before adding images, write a
tag file next to each one: a hidden file named after the full image name,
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
dropped (case doesn't matter). When the image is added, these tags come
already filled in, ready to save or change. Since the tag files are plain
text, a script can generate them from wherever your tags already live.

Tagallery keeps the files up to date when you change tags in the app, so
they also work as a backup: if the database is lost, add the folder again
and every image comes back with its tags filled in.

### Command line

```sh
tagallery                          # open your vault, or the vault list
tagallery --db-path ~/Pictures     # open this library instead
TAGALLERY_DB=~/Pictures tagallery  # the same
```

`--db-path` takes the database file, or the folder holding it (meaning
`tagallery.db` in it), and skips the vault list.

## Questions

**What are the hidden files next to my images?** For each image added,
Tagallery writes a thumbnail (`.tmb_<name>`) and its tags
(`.<name>.tag`). Their names start with a dot, so file managers hide
them.

**How do I move my library to another disk?** Move the whole library
folder, database included. Then use **Add vault…** to register the new
location, and delete the old entry from the vault list.

**I deleted or moved an image outside Tagallery. Now what?** It stays in
the grid (its thumbnail may even still show), but it can't be opened.
Open it anyway and press Del: since the file is already gone, Tagallery
just forgets it. If you moved it within the library folder, add
it again from its new place.

**Does it work on Windows or macOS?** There are no ready-made binaries,
and it's only tested on Linux, but it may build from source (see
[Building](#building)).

## Uninstalling

Remove the program, its menu entry and icon, and its list of vaults:

```sh
rm ~/.local/bin/tagallery
rm ~/.local/share/applications/tagallery.desktop
rm ~/.local/share/icons/hicolor/scalable/apps/tagallery.svg
rm -r ~/.config/tagallery
```

Your images are untouched. Each library folder still has its
`tagallery.db`, and the hidden files next to the images. If you don't need
them anymore, delete `tagallery.db` and the thumbnails; for example, this
deletes every `.tmb_` file under `~/Pictures`:

```sh
find ~/Pictures -name '.tmb_*' -delete
```

You may want to keep the `.tag` files: they hold your tags, in plain text.

## Building

You'll need a recent stable Rust toolchain (the code uses the 2024 edition)
and a C compiler and linker, since SQLite is compiled into the binary.

```sh
cargo build --release
```

The binary ends up in `target/release/tagallery`. To install it, use the
commands from [Getting started](#getting-started) with
`target/release/tagallery`, `assets/tagallery.svg` and
`assets/tagallery.desktop`. The icon is also built into the binary, but
Wayland desktops ignore that and only show the icon from an installed
desktop entry.

## How it's put together

The core (`src/lib.rs` and its modules: database, library, gallery state,
tag files, thumbnails, similarity search, the add queue, tag changes and
the background work) knows nothing about any GUI toolkit. The egui front
end lives in `src/ui/` and only draws, handles input and calls the core.
The idea is that a different interface could be put on top one day.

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
