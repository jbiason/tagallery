// Tagallery: an image gallery that sorts pictures by tags.
// Copyright (C) 2026 Julio Biason
// SPDX-License-Identifier: AGPL-3.0-or-later

//! egui front end. All data logic lives in the `tagallery` core crate; this
//! module only renders it and translates input into core calls.

mod categories;
mod compare;
mod fonts;
mod grid;
mod queue_strip;
mod sidebar;
mod similar;
mod tag_dialog;
mod tag_look;
mod tag_tools;
mod thumbnails;
mod vaults;
mod viewer;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;

use eframe::egui::{self, Key, Modifiers};
use tagallery::add_queue::{AddQueue, Done, Handled};
use tagallery::background::{FolderScan, IndexProgress, Indexer, ScanOutcome};
use tagallery::db::{Database, ImageId, Tag};
use tagallery::gallery::Gallery;
use tagallery::library::{IMAGE_EXTENSIONS, Library, Removal, ScanCandidate};
use tagallery::picture;
use tagallery::tag_editor::TagEditor;
use tagallery::workers::Notify;

use categories::CategoryDialog;
use sidebar::Sidebar;
use similar::{Fingerprinter, SimilarDialog, SimilarSearch};
use tag_dialog::{Env, Outcome, TagDialog};
use tag_tools::ToolDialog;
use thumbnails::ThumbnailCache;
use viewer::Viewer;

pub use vaults::Root;

/// The images waiting to be added, and the tag dialog for the current one.
struct Adding {
    queue: AddQueue,
    dialog: TagDialog,
    /// An image added earlier in the queue, being looked at again. The
    /// current image's dialog is kept as it was meanwhile.
    past: Option<Past>,
}

/// The tag dialog of an image added earlier in the queue.
struct Past {
    /// Which of the queue's added images ([`AddQueue::done`]).
    index: usize,
    dialog: TagDialog,
}

impl Adding {
    fn new(candidates: Vec<ScanCandidate>) -> Option<Self> {
        let queue = AddQueue::new(candidates)?;
        let dialog = Self::dialog_for(&queue);
        Some(Self {
            queue,
            dialog,
            past: None,
        })
    }

    fn dialog_for(queue: &AddQueue) -> TagDialog {
        let current = queue.current();
        let (position, total) = queue.position();
        let editor = TagEditor::new(current.tags.clone().unwrap_or_default());
        let mut dialog = TagDialog::new(format!("Add image ({position} of {total})"), editor, true);
        dialog.deletable = true;
        dialog.similar = Some(SimilarSearch::new(current.path.clone(), None, false));
        dialog
    }

    /// Moves on to the next image; `false` when there's none left.
    fn advance(&mut self, handled: Handled) -> bool {
        let more = self.queue.advance(handled);
        if more {
            self.dialog = Self::dialog_for(&self.queue);
        }
        more
    }

    fn current(&self) -> &Path {
        &self.queue.current().path
    }

    /// Which added image is shown again (`None`: the current one).
    fn selected(&self) -> Option<usize> {
        self.past.as_ref().map(|p| p.index)
    }

    /// Shows the `index`th added image again, with its tags as saved, or
    /// goes back to the current image (`None`, or no such image).
    fn select(&mut self, index: Option<usize>, db: &Database) {
        let index = index.filter(|&i| i < self.queue.done().len());
        if index == self.selected() {
            return;
        }
        self.past = index.map(|index| {
            let done = &self.queue.done()[index];
            let tags = db.tags_of(done.image).unwrap_or_default();
            let (_, total) = self.queue.position();
            let title = format!("Added image ({} of {total})", done.position);
            let editor = TagEditor::from_names(tags.iter().map(|t| &t.name));
            let mut dialog = TagDialog::new(title, editor, false);
            dialog.deletable = true;
            dialog.revisiting = true;
            Past { index, dialog }
        });
        if self.past.is_none() {
            self.dialog.reveal_strip();
        }
    }

    /// One image back in the queue (Alt+←).
    fn back(&mut self, db: &Database) {
        let target = match self.selected() {
            None => self.queue.done().len().checked_sub(1),
            Some(index) => index.checked_sub(1),
        };
        if target.is_some() {
            self.select(target, db);
        }
    }

    /// One image forward (Alt+→), no further than the current one.
    fn forward(&mut self, db: &Database) {
        if let Some(index) = self.selected() {
            self.select(Some(index + 1), db);
        }
    }

    /// An item of [`Self::strip`] was clicked.
    fn pick(&mut self, item: usize, db: &Database) {
        let added = self.queue.done().len();
        if item <= added {
            // Past the added images is the current one.
            self.select((item < added).then_some(item), db);
        }
    }

    /// The `index`th added image was deleted: shows the one after it.
    fn forgot(&mut self, index: usize, db: &Database) {
        self.queue.forget(index);
        self.past = None;
        self.select(Some(index), db);
    }

    /// The queue strip: the added images, the current one and the next.
    fn strip(&self) -> Vec<queue_strip::Item> {
        let selected = self.selected();
        let mut items: Vec<_> = self
            .queue
            .done()
            .iter()
            .enumerate()
            .map(|(i, done)| queue_strip::Item {
                path: done.path.clone(),
                kind: queue_strip::Kind::Added,
                selected: selected == Some(i),
            })
            .collect();
        items.push(queue_strip::Item {
            path: self.current().to_path_buf(),
            kind: queue_strip::Kind::Current,
            selected: selected.is_none(),
        });
        if let Some(next) = self.queue.upcoming() {
            items.push(queue_strip::Item {
                path: next.path.clone(),
                kind: queue_strip::Kind::Next,
                selected: false,
            });
        }
        items
    }
}

/// Where a deletion was asked from, to know what to do after it.
#[derive(Clone, Copy)]
enum DeleteFrom {
    FullView,
    Adding,
    /// The add dialog, revisiting the queue's `n`th added image.
    AddedEarlier(usize),
    /// Replacing this library image with the one being added.
    Replacing(ImageId),
}

/// A file that couldn't go to the trash, waiting for the user to decide
/// whether to delete it for good.
struct PendingDelete {
    path: PathBuf,
    reason: String,
    from: DeleteFrom,
}

/// What the native file dialog returned (`None`: cancelled).
enum Picked {
    Files(Option<Vec<PathBuf>>),
    Folder(Option<PathBuf>),
}

/// Editing the tags of the image opened in full view.
struct EditTags {
    image: ImageId,
    path: PathBuf,
    dialog: TagDialog,
}

/// Window title; the open image's path is appended in full view.
pub const APP_TITLE: &str = concat!("Tagallery v", env!("CARGO_PKG_VERSION"));

/// What a click on the full view's tag strip asks for.
enum TagClick {
    /// Filter by this tag alone.
    Only(Tag),
    /// Add this tag to the filter.
    Add(Tag),
}

/// Background of the full view's info bar and tags: black, about two
/// thirds opaque.
const OVERLAY_FILL: egui::Color32 = egui::Color32::from_black_alpha(170);
/// Share of the window's width the filter sidebar takes.
const SIDEBAR_SHARE: f32 = 0.2;
/// The sidebar's width in small windows.
const SIDEBAR_MIN_WIDTH: f32 = 200.0;
/// Seconds the full-view info bar stays visible after the mouse moves.
const OVERLAY_SECONDS: f32 = 2.0;
/// Height of the full view's bottom info bar, at egui's default text size
/// (see [`overlay_bar_height`]).
const OVERLAY_BAR_HEIGHT: f32 = 32.0;

/// Wakes the interface from a background thread (see [`Notify`]).
fn repaint(ctx: &egui::Context) -> Notify {
    let ctx = ctx.clone();
    Arc::new(move || ctx.request_repaint())
}

/// The info bar's height, grown with the text size.
fn overlay_bar_height(ui: &egui::Ui) -> f32 {
    fonts::scaled(ui, OVERLAY_BAR_HEIGHT)
        .size
        .max(OVERLAY_BAR_HEIGHT)
}

pub struct App {
    ctx: egui::Context,
    db_path: PathBuf,
    library: Library,
    gallery: Gallery,
    thumbs: ThumbnailCache,
    viewer: Viewer,
    sidebar: Sidebar,
    adding: Option<Adding>,
    editing: Option<EditTags>,
    tool: Option<ToolDialog>,
    categories: Option<CategoryDialog>,
    /// Pending native file dialog (runs on its own thread).
    picker: Option<Receiver<Picked>>,
    /// Folder picked with "Add folder…", waiting for the user to choose
    /// whether subfolders are included.
    folder: Option<PathBuf>,
    scan: Option<FolderScan>,
    /// Directory the "Add images…" dialog starts in (last one used).
    last_dir: Option<PathBuf>,
    /// Tags of the image open in full view (cached per image).
    open_tags: Option<(ImageId, Vec<Tag>)>,
    /// Dimensions and file size of the image open in full view (cached per
    /// file), for the info bar.
    open_summary: Option<(PathBuf, String)>,
    /// Grid index of the highlighted image: the last one viewed in full, or
    /// the one picked with the arrow keys.
    last_viewed: Option<usize>,
    /// Scroll the grid to `last_viewed` on the next frame.
    reveal: bool,
    /// Last message for the status bar (errors, warnings, results).
    status: Option<String>,
    /// Window title last sent to the OS.
    title: String,
    /// "Add vault…" was clicked; [`Root`] picks the folder and switches.
    add_vault: bool,
    fingerprints: Fingerprinter,
    /// The full view's "Similar images" dialog.
    similar: Option<SimilarDialog>,
    indexer: Option<Indexer>,
    confirm_delete: Option<PendingDelete>,
}

impl App {
    fn new(ctx: &egui::Context, db_path: PathBuf, library: Library) -> anyhow::Result<Self> {
        Ok(Self {
            ctx: ctx.clone(),
            gallery: Gallery::new(library.db())?,
            library,
            thumbs: ThumbnailCache::new(ctx),
            viewer: Viewer::new(ctx),
            sidebar: Sidebar::default(),
            adding: None,
            editing: None,
            tool: None,
            categories: None,
            picker: None,
            folder: None,
            scan: None,
            last_dir: None,
            open_tags: None,
            open_summary: None,
            last_viewed: None,
            reveal: false,
            status: None,
            title: APP_TITLE.to_owned(),
            add_vault: false,
            fingerprints: Fingerprinter::new(repaint(ctx)),
            similar: None,
            indexer: Some(Indexer::start(&db_path, repaint(ctx))),
            confirm_delete: None,
            db_path,
        })
    }

    fn dialog_open(&self) -> bool {
        self.adding.is_some()
            || self.editing.is_some()
            || self.tool.is_some()
            || self.categories.is_some()
            || self.folder.is_some()
            || self.similar.is_some()
            || self.confirm_delete.is_some()
    }

    /// Picks up the indexer's progress; reports when it's done.
    fn poll_indexer(&mut self) {
        let Some(indexer) = &mut self.indexer else {
            return;
        };
        let Some(IndexProgress {
            done,
            total,
            failed,
        }) = indexer.poll()
        else {
            return;
        };
        self.indexer = None;
        if total > 0 && self.status.is_none() {
            let mut status = format!("Indexed {} image(s) for similarity search.", done - failed);
            if failed > 0 {
                status.push_str(&format!(" {failed} couldn't be read."));
            }
            self.status = Some(status);
        }
    }

    fn indexing(&self) -> bool {
        self.indexer.is_some()
    }

    fn report<T>(&mut self, result: tagallery::Result<T>) -> Option<T> {
        let warnings = self.library.take_warnings();
        match result {
            Ok(v) => {
                if !warnings.is_empty() {
                    self.status = Some(format!("Warning: {}", warnings.join("; ")));
                }
                Some(v)
            }
            Err(e) => {
                self.status = Some(format!("Error: {e}"));
                None
            }
        }
    }

    fn sidebar_action(&mut self, action: sidebar::Action) {
        let db = self.library.db();
        let result = match action {
            sidebar::Action::Add(tag) => self.gallery.add_filter(db, tag),
            sidebar::Action::Remove(tag) => self.gallery.remove_filter(db, tag),
            sidebar::Action::Clear => self.gallery.clear_filter(db),
            sidebar::Action::Rename(tag) => {
                let dialog = ToolDialog::new(db, self.library.categories(), tag);
                self.tool = self.report(dialog);
                return;
            }
            sidebar::Action::Categories => {
                let dialog = CategoryDialog::new(&self.library);
                self.categories = self.report(dialog);
                return;
            }
            sidebar::Action::AddImages => {
                self.open_picker(false);
                return;
            }
            sidebar::Action::AddFolder => {
                self.open_picker(true);
                return;
            }
            sidebar::Action::AddVault => {
                self.add_vault = true;
                return;
            }
        };
        self.last_viewed = None;
        self.report(result);
    }

    /// Opens the native file dialog, for images or for a folder, without
    /// blocking the UI.
    fn open_picker(&mut self, folder: bool) {
        if self.picker.is_some() || self.scan.is_some() {
            return; // already choosing, or a scan will open the add dialog
        }
        let (tx, rx) = mpsc::channel();
        // Images must be in the library folder, so start there. Folders
        // always do; images in the last folder picked from, if any.
        let root = self.library.root().to_path_buf();
        let dir = if folder {
            Some(root)
        } else {
            self.last_dir.clone().or(Some(root))
        };
        let ctx = self.ctx.clone();
        thread::spawn(move || {
            // Portal filters are case-sensitive globs, so `*.jpg` alone would
            // hide `photo.JPG`; list both cases. "All files" is a fallback for
            // anything else (unsupported picks are skipped and reported).
            let extensions: Vec<String> = IMAGE_EXTENSIONS
                .iter()
                .flat_map(|e| [e.to_string(), e.to_uppercase()])
                .collect();
            let mut dialog = rfd::FileDialog::new();
            if let Some(dir) = dir {
                dialog = dialog.set_directory(dir);
            }
            let picked = if folder {
                Picked::Folder(dialog.set_title("Add folder").pick_folder())
            } else {
                let dialog = dialog
                    .set_title("Add images")
                    .add_filter("Images", &extensions)
                    .add_filter("All files", &["*"]);
                Picked::Files(dialog.pick_files())
            };
            let _ = tx.send(picked);
            ctx.request_repaint();
        });
        self.picker = Some(rx);
        self.status = Some(
            if folder {
                "Choosing a folder…"
            } else {
                "Choosing images…"
            }
            .into(),
        );
    }

    fn poll_picker(&mut self) {
        let Some(rx) = &self.picker else { return };
        let picked = match rx.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                self.picker = None;
                self.status = Some("Error: the file dialog failed to open.".into());
                return;
            }
            Ok(picked) => picked,
        };
        self.picker = None;
        self.status = None;
        let paths = match picked {
            Picked::Files(paths) => paths,
            Picked::Folder(folder) => {
                self.folder = folder;
                return;
            }
        };
        let Some(paths) = paths.filter(|p| !p.is_empty()) else {
            return;
        };
        self.last_dir = paths[0].parent().map(Path::to_path_buf);

        let result = self.library.candidates(&paths);
        let Some(sorted) = self.report(result) else {
            return;
        };
        if let Some(report) = sorted.report(self.library.root()) {
            self.status = Some(report);
        }
        self.adding = Adding::new(sorted.candidates);
    }

    /// Asks whether a picked folder's subfolders are included, then scans it.
    fn folder_ui(&mut self, ctx: &egui::Context) {
        let Some(folder) = &self.folder else { return };
        let mut recursive = None;
        let modal = egui::Modal::new(egui::Id::unique("add-folder-dialog")).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.heading("Add folder");
            ui.add_space(8.0);
            ui.add(egui::Label::new(folder.display().to_string()).wrap());
            ui.add_space(8.0);
            ui.separator();
            ui.horizontal(|ui| {
                let button = |text, key| egui::Button::new(text).shortcut_text(key);
                if ui.add(button("This folder only", "O")).clicked() {
                    recursive = Some(false);
                }
                if ui.add(button("Include subfolders", "S")).clicked() {
                    recursive = Some(true);
                }
                if ui.add(button("Cancel", "Esc")).clicked() {
                    ui.close();
                }
            });
        });
        // Esc already closes the modal.
        ctx.input_mut(|i| {
            if i.consume_key(egui::Modifiers::NONE, egui::Key::O) {
                recursive = Some(false);
            } else if i.consume_key(egui::Modifiers::NONE, egui::Key::S) {
                recursive = Some(true);
            }
        });
        let Some(recursive) = recursive else {
            if modal.should_close() {
                self.folder = None;
            }
            return;
        };
        let folder = self.folder.take().expect("folder present");
        self.start_scan(folder, recursive);
    }

    /// Scans on a separate thread, with its own database connection, so a
    /// big folder doesn't freeze the window.
    fn start_scan(&mut self, folder: PathBuf, recursive: bool) {
        self.status = Some(format!("Scanning {}…", folder.display()));
        self.scan = Some(FolderScan::start(
            &self.db_path,
            folder,
            recursive,
            repaint(&self.ctx),
        ));
    }

    /// Picks up a finished scan, waiting while another dialog is open so the
    /// add dialog doesn't open on top of it.
    fn poll_scan(&mut self) {
        let Some(scan) = &self.scan else { return };
        if self.dialog_open() {
            return;
        }
        let Some(ScanOutcome { found, warnings }) = scan.poll() else {
            return;
        };
        let folder = self
            .scan
            .take()
            .expect("scan present")
            .folder()
            .to_path_buf();
        let mut status = match &found {
            Err(e) => format!("Error: {e}"),
            Ok(found) if found.is_empty() => format!("No new images in {}.", folder.display()),
            Ok(_) => String::new(),
        };
        if !warnings.is_empty() {
            if !status.is_empty() {
                status.push(' ');
            }
            status.push_str(&format!("Warning: {}", warnings.join("; ")));
        }
        self.status = (!status.is_empty()).then_some(status);
        if let Ok(found) = found {
            self.adding = Adding::new(found);
        }
    }

    fn tool_ui(&mut self, ctx: &egui::Context) {
        let Some(tool) = &mut self.tool else { return };
        let (result, done) = match tool.show(ctx) {
            tag_tools::Outcome::Pending => return,
            tag_tools::Outcome::Cancel => {
                self.tool = None;
                return;
            }
            tag_tools::Outcome::Change(change) => {
                (self.library.change_tag(&change), change.done_message())
            }
        };
        if self.report(result).is_none() {
            // Keep the dialog open, ready to fix the name; the error is in
            // the status bar.
            if let Some(tool) = &mut self.tool {
                tool.refocus();
            }
            return;
        }
        self.status = Some(done);
        self.tool = None;
        self.open_tags = None;
        // Picks up renamed/merged tags in the active filter, too.
        let refreshed = self.gallery.refresh(self.library.db());
        self.report(refreshed);
    }

    fn categories_ui(&mut self, ctx: &egui::Context) {
        let Some(dialog) = &mut self.categories else {
            return;
        };
        let change = match dialog.show(ctx, &self.library) {
            categories::Outcome::Pending => return,
            categories::Outcome::Close => {
                self.categories = None;
                return;
            }
            categories::Outcome::Change(change) => change,
        };
        let result = change.apply(&mut self.library);
        let failed = self.report(result).is_none();
        if let Some(dialog) = &mut self.categories {
            let reloaded = dialog.reload(&self.library, failed);
            self.report(reloaded);
        }
    }

    // -------------------------------------------------------------- grid

    fn grid_ui(&mut self, ui: &mut egui::Ui) {
        if self.adding.is_none() && self.editing.is_none() {
            // Free full-size previews left over from the tag dialogs.
            self.viewer.clear();
        }
        // A fixed share of the window: a resizable panel grows with its
        // content, so it crept wider as the tags loaded.
        let width = (ui.ctx().content_rect().width() * SIDEBAR_SHARE).max(SIDEBAR_MIN_WIDTH);
        let action = egui::Panel::right("filter")
            .resizable(false)
            .exact_size(width)
            .show(ui, |ui| {
                let shortcuts = !self.dialog_open();
                self.sidebar.show(
                    ui,
                    &self.gallery,
                    self.library.categories(),
                    self.library.root(),
                    shortcuts,
                )
            })
            .inner;
        if let Some(action) = action {
            self.sidebar_action(action);
        }

        // Added after the sidebar so it spans only the grid area.
        egui::Panel::bottom("status").show(ui, |ui| {
            ui.horizontal(|ui| {
                let n = self.gallery.images().len();
                ui.label(format!("{n} image{}", if n == 1 { "" } else { "s" }));
                if let Some(IndexProgress { done, total, .. }) =
                    self.indexer.as_ref().map(Indexer::progress)
                    && total > 0
                {
                    ui.separator();
                    ui.weak(format!("Indexing for similarity search: {done}/{total}"));
                }
                if let Some(status) = &self.status {
                    ui.separator();
                    ui.label(status);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.weak(self.db_path.display().to_string());
                });
            });
        });

        egui::CentralPanel::default().show(ui, |ui| {
            if self.gallery.images().is_empty() {
                let text = if self.gallery.filter().is_empty() {
                    "The library is empty."
                } else {
                    "No images match the filter."
                };
                ui.centered_and_justified(|ui| ui.weak(text));
                return;
            }
            let filter: Vec<_> = self.gallery.filter().iter().map(|t| t.id).collect();
            let view = grid::View {
                highlight: self.last_viewed,
                reveal: std::mem::take(&mut self.reveal),
                keys: !self.dialog_open() && !self.sidebar.in_lists(),
            };
            let shown = grid::show(ui, &filter, self.gallery.images(), &view, &mut self.thumbs);
            self.last_viewed = shown.highlight;
            if let Some(index) = shown.open {
                self.gallery.open(index);
            }
        });
    }

    // --------------------------------------------------------- full view

    fn full_view_ui(&mut self, ui: &mut egui::Ui) {
        let Some(index) = self.gallery.selected_index() else {
            return;
        };
        let images = self.gallery.images();
        let path = images[index].path.clone();
        let neighbours: Vec<&Path> = [index.checked_sub(1), Some(index + 1)]
            .into_iter()
            .flatten()
            .filter_map(|i| images.get(i).map(|img| img.path.as_path()))
            .collect();
        self.viewer.focus(ui.ctx(), &path, &neighbours);

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                self.viewer.show(ui, &path, &mut self.thumbs);
                let bar_visible = self.overlay(ui, index);
                self.tag_strip(ui, index, bar_visible);
            });

        if !self.dialog_open() {
            self.full_view_keys(ui.ctx());
        }
    }

    fn full_view_keys(&mut self, ctx: &egui::Context) {
        let pressed = |key| ctx.input_mut(|i| i.consume_key(Modifiers::NONE, key));
        if pressed(Key::ArrowRight) {
            self.gallery.next();
        }
        if pressed(Key::ArrowLeft) {
            self.gallery.previous();
        }
        if pressed(Key::Home) {
            self.gallery.open(0);
        }
        if pressed(Key::End) {
            self.gallery
                .open(self.gallery.images().len().saturating_sub(1));
        }
        let copy = ctx.input_mut(|i| {
            let copy = i.events.iter().any(|e| matches!(e, egui::Event::Copy));
            i.events.retain(|e| !matches!(e, egui::Event::Copy));
            copy
        });
        if copy && let Some(image) = self.gallery.selected() {
            let path = image.path.clone();
            self.viewer.copy_to_clipboard(&path);
        }
        if pressed(Key::F11) {
            let fullscreen = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fullscreen));
        }
        if pressed(Key::E) {
            // The key also arrives as a text event; drop it so the dialog's
            // freshly focused text box doesn't start with an "e".
            ctx.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Text(_))));
            self.start_editing();
        }
        if pressed(Key::Delete)
            && let Some(image) = self.gallery.selected()
        {
            let path = image.path.clone();
            self.delete(path, Removal::Trash, DeleteFrom::FullView);
        }
        if pressed(Key::S)
            && let Some(image) = self.gallery.selected()
        {
            ctx.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Text(_))));
            self.similar = Some(SimilarDialog::new(image.path.clone(), image.id));
        }
        if pressed(Key::Escape) {
            self.close_full_view();
        }
    }

    /// Deletes an image file (see [`Library::delete`]). If it can't go to
    /// the trash, asks whether to delete it for good.
    fn delete(&mut self, path: PathBuf, how: Removal, from: DeleteFrom) {
        let result = self.library.delete(&path, how);
        if let Err(tagallery::Error::Trash { reason, .. }) = result {
            self.confirm_delete = Some(PendingDelete { path, reason, from });
            return;
        }
        let warnings = self.library.take_warnings();
        if let Err(e) = result {
            self.status = Some(format!("Error: {e}"));
            return;
        }
        let mut status = how.deleted_message(&path);
        if !warnings.is_empty() {
            status.push_str(&format!(" Warning: {}", warnings.join("; ")));
        }
        self.fingerprints.forget(&path);
        match from {
            DeleteFrom::FullView => {
                self.status = Some(status);
                self.open_tags = None;
                let refreshed = self.gallery.refresh(self.library.db());
                self.report(refreshed);
                if self.gallery.selected().is_none() {
                    self.close_full_view();
                }
            }
            DeleteFrom::Adding | DeleteFrom::Replacing(_) => {
                self.status = Some(status);
                self.next_in_queue(Handled::Deleted);
            }
            DeleteFrom::AddedEarlier(index) => {
                self.status = Some(status);
                self.open_tags = None;
                let refreshed = self.gallery.refresh(self.library.db());
                self.report(refreshed);
                if let Some(adding) = &mut self.adding {
                    adding.forgot(index, self.library.db());
                }
            }
        }
    }

    /// Replaces a library image with the one being added (see
    /// [`Library::replace`]). If the library's image can't go to the trash,
    /// asks whether to delete it for good.
    fn replace(&mut self, existing: ImageId, how: Removal) {
        let Some(adding) = &self.adding else { return };
        let incoming = adding.current().to_path_buf();
        let tags = adding.dialog.editor.tags().to_vec();
        let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
        let old = self
            .library
            .db()
            .image(existing)
            .ok()
            .flatten()
            .map(|i| i.path);
        let prepared = self.fingerprints.take_prepared(&incoming);
        let result = self
            .library
            .replace(existing, &incoming, &tags, how, prepared);
        if let Err(tagallery::Error::Trash { path, reason }) = result {
            self.confirm_delete = Some(PendingDelete {
                path,
                reason,
                from: DeleteFrom::Replacing(existing),
            });
            return;
        }
        let warnings = self.library.take_warnings();
        let id = match result {
            Ok(id) => id,
            Err(e) => {
                self.status = Some(format!("Error: {e}"));
                return; // keep the dialog open so the error can be read
            }
        };
        let mut status = how.replaced_message(old.as_deref(), &incoming);
        if let Some(old) = &old {
            self.fingerprints.forget(old);
        }
        if !warnings.is_empty() {
            status.push_str(&format!(" Warning: {}", warnings.join("; ")));
        }
        self.status = Some(status);
        self.open_tags = None;
        let refreshed = self.gallery.refresh(self.library.db());
        self.report(refreshed);
        self.next_in_queue(Handled::Replaced(id));
    }

    /// Asks whether to delete a file for good after the trash failed.
    fn confirm_delete_ui(&mut self, ctx: &egui::Context) {
        let Some(pending) = &self.confirm_delete else {
            return;
        };
        let mut confirmed = false;
        let mut cancelled = false;
        let modal = egui::Modal::new(egui::Id::unique("confirm-delete")).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.heading("Delete permanently?");
            ui.add_space(8.0);
            let name = pending
                .path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy();
            ui.add(
                egui::Label::new(format!(
                    "{name} couldn't be moved to the trash: {}",
                    pending.reason
                ))
                .wrap(),
            );
            ui.add_space(4.0);
            ui.label("Delete it permanently instead? This can't be undone.");
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Delete permanently").clicked() {
                    confirmed = true;
                }
                if ui.button("Cancel").clicked() {
                    cancelled = true;
                }
            });
        });
        if confirmed {
            let pending = self.confirm_delete.take().expect("pending delete");
            match pending.from {
                DeleteFrom::Replacing(existing) => self.replace(existing, Removal::Permanent),
                from => self.delete(pending.path, Removal::Permanent, from),
            }
        } else if cancelled || modal.should_close() {
            self.confirm_delete = None;
        }
    }

    fn similar_ui(&mut self, ctx: &egui::Context) {
        let Some(dialog) = &mut self.similar else {
            return;
        };
        let images = self.gallery.images();
        let in_gallery = |id| images.iter().any(|i| i.id == id);
        let shown = dialog.show(
            ctx,
            self.library.db(),
            &mut self.fingerprints,
            &mut self.thumbs,
            self.indexer.is_some(),
            in_gallery,
        );
        match shown {
            similar::Outcome::Pending => {}
            similar::Outcome::Close => self.similar = None,
            similar::Outcome::Open(id) => {
                self.similar = None;
                let position = |gallery: &Gallery| gallery.images().iter().position(|i| i.id == id);
                if position(&self.gallery).is_none() {
                    let cleared = self.gallery.clear_filter(self.library.db());
                    self.report(cleared);
                }
                // Missing only if it left the library meanwhile.
                if let Some(index) = position(&self.gallery) {
                    self.gallery.open(index);
                }
            }
        }
    }

    fn close_full_view(&mut self) {
        self.last_viewed = self.gallery.selected_index();
        self.reveal = true;
        self.gallery.close();
        self.viewer.clear();
    }

    /// Bottom info bar, shown while the mouse moves. Returns whether it was
    /// drawn.
    fn overlay(&mut self, ui: &mut egui::Ui, index: usize) -> bool {
        let idle = ui.input(|i| i.pointer.time_since_last_movement());
        if idle > OVERLAY_SECONDS && !self.dialog_open() {
            return false;
        }
        ui.ctx()
            .request_repaint_after_secs(OVERLAY_SECONDS - idle + 0.05);

        let path = self.gallery.images()[index].path.clone();
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let total = self.gallery.images().len();
        if self
            .open_summary
            .as_ref()
            .is_none_or(|(cached, _)| *cached != path)
        {
            let summary = picture::summary(&path);
            self.open_summary = Some((path, summary));
        }
        let summary = &self.open_summary.as_ref().expect("just set").1;
        let name = if summary.is_empty() {
            name
        } else {
            format!("{name} ({summary})")
        };

        let rect = ui.max_rect();
        let bar = egui::Rect::from_min_max(
            egui::pos2(rect.left(), rect.bottom() - overlay_bar_height(ui)),
            rect.max,
        );
        let painter = ui.painter();
        painter.rect_filled(bar, 0.0, OVERLAY_FILL);
        let font = fonts::scaled(ui, 14.0);
        let left = format!("{name}   {}/{total}", index + 1);
        painter.text(
            bar.left_center() + egui::vec2(12.0, 0.0),
            egui::Align2::LEFT_CENTER,
            left,
            font.clone(),
            egui::Color32::WHITE,
        );
        painter.text(
            bar.right_center() - egui::vec2(12.0, 0.0),
            egui::Align2::RIGHT_CENTER,
            "← → navigate · E edit tags · S similar · Del delete · Ctrl+C copy · F11 fullscreen · Esc back",
            font,
            egui::Color32::GRAY,
        );
        true
    }

    /// The open image's tags, left to right from the window's bottom-left
    /// corner (so they sit in the margin beside or below the image when
    /// there is one), with a drop shadow so they stay readable on light
    /// pictures. Lifted above the info bar while that is visible.
    ///
    /// Each tag works as a button, in the buttons' font, outlined over the
    /// info bar's see-through black, or over its category's colour (with
    /// black or white text, whichever reads better): clicking its name
    /// filters by that tag alone; the "+" after it (left out for tags
    /// already in the filter, set apart by a divider) adds it to the
    /// filter. Either way the image stays open.
    fn tag_strip(&mut self, ui: &mut egui::Ui, index: usize, bar_visible: bool) {
        const MARGIN: f32 = 12.0;
        /// Gap between the tags and the bottom edge (or the info bar).
        const BOTTOM_MARGIN: f32 = 6.0;
        let id = self.gallery.images()[index].id;
        let tags = self.tags_of(id).to_vec();
        if tags.is_empty() {
            return;
        }
        let filtered: Vec<_> = self.gallery.filter().iter().map(|t| t.id).collect();
        let categories = self.library.categories();

        let view = ui.max_rect();
        let mut bottom = view.bottom() - BOTTOM_MARGIN;
        if bar_visible {
            bottom -= overlay_bar_height(ui);
        }
        let painter = ui.painter();
        let font = egui::TextStyle::Button.resolve(ui.style());
        let padding = ui.spacing().button_padding;
        let gap = ui.spacing().item_spacing;
        let width = (view.width() - 2.0 * MARGIN).max(100.0);
        let radius = ui.visuals().widgets.inactive.corner_radius;

        // Lay the parts out in rows from (0, 0), a tag's name and its "+"
        // kept on the same row; then move them so the last row ends at
        // `bottom`.
        let mut parts = Vec::new();
        // Each tag's outline, and where the divider before its "+" goes.
        let mut chips = Vec::new();
        let (mut x, mut y, mut row_height) = (0.0, 0.0, 0.0_f32);
        for tag in tags {
            let shown = categories.show_tag(&tag.name);
            let fill = shown.color.map(tag_look::color32);
            let text_color = shown.color.map_or(egui::Color32::WHITE, |c| {
                tag_look::color32(tagallery::categories::text_on(c))
            });
            let mut chip = Vec::new();
            if !filtered.contains(&tag.id) {
                chip.push((String::from("+"), TagClick::Add(tag.clone())));
            }
            chip.insert(0, (shown.label.clone(), TagClick::Only(tag)));
            let chip: Vec<_> = chip
                .into_iter()
                .map(|(text, click)| {
                    let galley = painter.layout_no_wrap(text, font.clone(), text_color);
                    let size = galley.size() + 2.0 * padding;
                    (galley, size, (click, shown.label.clone(), fill))
                })
                .collect();
            let chip_width: f32 = chip.iter().map(|(_, size, _)| size.x).sum();
            if x > 0.0 && x + chip_width > width {
                x = 0.0;
                y += row_height + gap.y;
                row_height = 0.0;
            }
            let start = x;
            let mut divider = None;
            let count = chip.len();
            for (n, (galley, size, click)) in chip.into_iter().enumerate() {
                // Rounded on the outline's ends only.
                let mut corners = radius;
                if n > 0 {
                    divider = Some(x);
                    (corners.nw, corners.sw) = (0, 0);
                }
                if n + 1 < count {
                    (corners.ne, corners.se) = (0, 0);
                }
                let rect = egui::Rect::from_min_size(egui::pos2(x, y), size);
                parts.push((rect, corners, galley, click));
                x += size.x;
                row_height = row_height.max(size.y);
            }
            let height = parts.last().map_or(0.0, |(rect, ..)| rect.height());
            let outline = egui::Rect::from_min_max(egui::pos2(start, y), egui::pos2(x, y + height));
            chips.push((outline, divider, fill));
            x += 2.0 * gap.x;
        }
        let origin = egui::vec2(view.left() + MARGIN, bottom - (y + row_height));

        // The info bar's see-through black behind each tag, so light pictures don't wash
        // out the white text and outline; or the tag's category colour.
        for (rect, _, fill) in &chips {
            painter.rect_filled(rect.translate(origin), radius, fill.unwrap_or(OVERLAY_FILL));
        }
        let mut clicked = None;
        for (i, (rect, corners, galley, (click, label, fill))) in parts.into_iter().enumerate() {
            let rect = rect.translate(origin);
            let hint = match &click {
                TagClick::Only(_) => format!("Show only images tagged “{label}”"),
                TagClick::Add(_) => format!("Add “{label}” to the filter"),
            };
            let response = ui
                .interact(
                    rect,
                    egui::Id::unique("tag-strip").with(i),
                    egui::Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(hint);
            if response.hovered() || response.is_pointer_button_down_on() {
                let hover = match fill {
                    // Lighter, still the category's colour.
                    Some(_) => egui::Color32::from_white_alpha(70),
                    None => ui.style().interact(&response).weak_bg_fill,
                };
                painter.rect_filled(rect, corners, hover);
            }
            let pos = rect.min + padding;
            // The shadow is for white text over the picture; text on a
            // solid colour doesn't need it.
            if fill.is_none() {
                for (offset, alpha) in [(2.0, 90), (1.0, 220)] {
                    painter.galley_with_override_text_color(
                        pos + egui::vec2(offset, offset),
                        galley.clone(),
                        egui::Color32::from_black_alpha(alpha),
                    );
                }
            }
            painter.galley(pos, galley, egui::Color32::WHITE);
            if response.clicked() {
                clicked = Some(click);
            }
        }
        for (rect, divider, _) in chips {
            let rect = rect.translate(origin);
            let line = egui::Stroke::new(1.0, egui::Color32::from_white_alpha(170));
            painter.rect_stroke(rect, radius, line, egui::StrokeKind::Inside);
            if let Some(x) = divider {
                painter.vline(x + origin.x, rect.y_range().shrink(1.0), line);
            }
        }

        if let Some(click) = clicked {
            let db = self.library.db();
            let result = match click {
                TagClick::Only(tag) => self.gallery.filter_only(db, tag),
                TagClick::Add(tag) => self.gallery.narrow_filter(db, tag),
            };
            if let Err(e) = result {
                self.status = Some(format!("Error: {e}"));
            }
        }
    }

    fn tags_of(&mut self, id: ImageId) -> &[Tag] {
        if self
            .open_tags
            .as_ref()
            .is_none_or(|(cached, _)| *cached != id)
        {
            let tags = self.library.db().tags_of(id).unwrap_or_default();
            self.open_tags = Some((id, tags));
        }
        &self.open_tags.as_ref().expect("just set").1
    }

    /// Shows the open image's path in the window title while in full view.
    fn update_title(&mut self, ctx: &egui::Context) {
        let title = match self.gallery.selected() {
            Some(image) => format!("{APP_TITLE} — {}", image.path.display()),
            None => APP_TITLE.to_owned(),
        };
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }

    // ----------------------------------------------------------- dialogs

    fn start_editing(&mut self) {
        let Some(image) = self.gallery.selected().cloned() else {
            return;
        };
        let editor = TagEditor::from_names(self.tags_of(image.id).iter().map(|t| &t.name));
        let dialog = TagDialog::new("Edit tags".into(), editor, false);
        self.editing = Some(EditTags {
            image: image.id,
            path: image.path,
            dialog,
        });
    }

    /// What the tag dialogs read from and draw with.
    fn env(&mut self) -> Env<'_> {
        let indexing = self.indexing();
        Env {
            db: self.library.db(),
            categories: self.library.categories(),
            viewer: &mut self.viewer,
            thumbs: &mut self.thumbs,
            fingerprints: &mut self.fingerprints,
            indexing,
        }
    }

    fn editing_ui(&mut self, ctx: &egui::Context) {
        let Some(mut edit) = self.editing.take() else {
            return;
        };
        let shown = edit
            .dialog
            .show(ctx, &edit.path, true, None, None, self.env());
        self.editing = Some(edit);
        let Some(edit) = &mut self.editing else {
            return;
        };
        match shown {
            // No strip in this dialog.
            Outcome::Pending | Outcome::Pick(_) => return,
            Outcome::Save => {
                let image = edit.image;
                let tags = edit.dialog.editor.tags().to_vec();
                let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
                let result = self.library.set_tags(image, &tags);
                if self.report(result).is_none() {
                    return; // keep the dialog open so the error can be read
                }
                self.open_tags = None;
                // The image may no longer match the filter: the gallery then
                // moves to its neighbour (or back to the grid if none is left).
                let refreshed = self.gallery.refresh(self.library.db());
                self.report(refreshed);
                if self.gallery.selected().is_none() {
                    self.viewer.clear();
                }
            }
            Outcome::Skip | Outcome::Cancel | Outcome::Delete | Outcome::Replace(_) => {}
        }
        self.editing = None;
    }

    fn adding_ui(&mut self, ctx: &egui::Context) {
        if self.confirm_delete.is_some() {
            return; // the confirmation is about this dialog's image
        }
        let Some(mut adding) = self.adding.take() else {
            return;
        };
        // Alt+←/→ move through the queue strip (not while comparing: that
        // dialog is about the image shown).
        let shown_dialog = adding.past.as_ref().map_or(&adding.dialog, |p| &p.dialog);
        if !shown_dialog.comparing() {
            let (back, forward) = ctx.input_mut(|i| {
                (
                    i.consume_key(Modifiers::ALT, Key::ArrowLeft),
                    i.consume_key(Modifiers::ALT, Key::ArrowRight),
                )
            });
            if back {
                adding.back(self.library.db());
            }
            if forward {
                adding.forward(self.library.db());
            }
        }
        let path = adding.current().to_path_buf();
        let next = adding.queue.upcoming().map(|c| c.path.clone());
        // Decoding is done in the background while the tags are chosen, so
        // saving only has to write the results.
        let upcoming: Vec<&Path> = [Some(path.as_path()), next.as_deref()]
            .into_iter()
            .flatten()
            .collect();
        self.fingerprints.prepare(&upcoming);
        let strip = adding.strip();

        if let Some(mut past) = adding.past.take() {
            let done = adding.queue.done()[past.index].clone();
            // The image after it in the strip is the likely next one.
            let after = adding
                .queue
                .done()
                .get(past.index + 1)
                .map_or(path.as_path(), |d| d.path.as_path())
                .to_path_buf();
            let shown = past.dialog.show(
                ctx,
                &done.path,
                true,
                Some(&after),
                Some(&strip),
                self.env(),
            );
            let tags = past.dialog.editor.tags().to_vec();
            let index = past.index;
            adding.past = Some(past);
            self.adding = Some(adding);
            self.revisit_outcome(shown, index, done, &tags);
            return;
        }

        let shown =
            adding
                .dialog
                .show(ctx, &path, false, next.as_deref(), Some(&strip), self.env());
        let tags = adding.dialog.editor.tags().to_vec();
        let cancelled = adding.queue.cancelled_summary();
        self.adding = Some(adding);
        let handled = match shown {
            Outcome::Pending => return,
            Outcome::Pick(item) => {
                if let Some(adding) = &mut self.adding {
                    adding.pick(item, self.library.db());
                }
                return;
            }
            Outcome::Save => {
                let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
                let prepared = self.fingerprints.take_prepared(&path);
                let result = self.library.add_prepared(&path, &tags, prepared);
                let Some(id) = self.report(result) else {
                    return; // keep the dialog open so the error can be read
                };
                let refreshed = self.gallery.refresh(self.library.db());
                self.report(refreshed);
                Handled::Added(id)
            }
            Outcome::Skip => Handled::Skipped,
            Outcome::Delete => {
                self.delete(path, Removal::Trash, DeleteFrom::Adding);
                return;
            }
            Outcome::Replace(existing) => {
                self.replace(existing, Removal::Trash);
                return;
            }
            Outcome::Cancel => {
                self.status = Some(cancelled);
                self.adding = None;
                return;
            }
        };
        self.next_in_queue(handled);
    }

    /// Acts on the add dialog's answer while it shows the `index`th image
    /// added earlier in the queue (`done`).
    fn revisit_outcome(&mut self, shown: Outcome, index: usize, done: Done, tags: &[String]) {
        match shown {
            // Skip and Replace aren't offered for added images.
            Outcome::Pending | Outcome::Skip | Outcome::Replace(_) => {}
            Outcome::Pick(item) => {
                if let Some(adding) = &mut self.adding {
                    adding.pick(item, self.library.db());
                }
            }
            Outcome::Cancel => {
                if let Some(adding) = &mut self.adding {
                    adding.select(None, self.library.db());
                }
            }
            Outcome::Save => {
                let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
                let result = self.library.set_tags(done.image, &tags);
                if self.report(result).is_none() {
                    return; // keep the dialog open so the error can be read
                }
                self.open_tags = None;
                let refreshed = self.gallery.refresh(self.library.db());
                self.report(refreshed);
                // On to the next image, to fix several in a row.
                if let Some(adding) = &mut self.adding {
                    adding.forward(self.library.db());
                }
            }
            Outcome::Delete => {
                self.delete(done.path, Removal::Trash, DeleteFrom::AddedEarlier(index));
            }
        }
    }

    /// Records what happened to the image being added and moves on to the
    /// next one, or ends the queue with a summary.
    fn next_in_queue(&mut self, handled: Handled) {
        let Some(adding) = &mut self.adding else {
            return;
        };
        if !adding.advance(handled) {
            self.status = Some(format!("{}.", adding.queue.summary()));
            self.adding = None;
        }
    }
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        if self.gallery.selected().is_none() && !self.dialog_open() {
            self.sidebar.take_keys(ctx, raw_input);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.thumbs.begin_frame(&ctx);
        self.viewer.begin_frame(&ctx);
        self.fingerprints.collect();
        self.poll_picker();
        self.poll_scan();
        self.poll_indexer();

        if self.gallery.selected().is_some() {
            self.full_view_ui(ui);
        } else {
            self.grid_ui(ui);
        }

        self.adding_ui(&ctx);
        self.editing_ui(&ctx);
        self.similar_ui(&ctx);
        self.confirm_delete_ui(&ctx);
        self.update_title(&ctx);
        self.tool_ui(&ctx);
        self.categories_ui(&ctx);
        self.folder_ui(&ctx);
    }
}
