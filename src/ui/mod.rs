// Tagallery: an image gallery that sorts pictures by tags.
// Copyright (C) 2026 Julio Biason
// SPDX-License-Identifier: AGPL-3.0-or-later

//! egui front end. All data logic lives in the `tagallery` core crate; this
//! module only renders it and translates input into core calls.

mod compare;
mod fonts;
mod grid;
mod loader;
mod sidebar;
mod similar;
mod tag_dialog;
mod tag_tools;
mod thumbnails;
mod vaults;
mod viewer;

use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::path::{Path, PathBuf};

use eframe::egui::{self, Key, Modifiers};
use tagallery::db::ImageId;
use tagallery::gallery::Gallery;
use tagallery::library::{IMAGE_EXTENSIONS, Library, Removal, ScanCandidate};
use tagallery::tag_editor::TagEditor;

use sidebar::Sidebar;
use similar::{Fingerprinter, SimilarDialog, SimilarSearch};
use tag_dialog::{Env, Outcome, TagDialog};
use tag_tools::ToolDialog;
use thumbnails::ThumbnailCache;
use viewer::Viewer;

pub use vaults::Root;

/// Images waiting to be added, each asked for tags in turn.
struct AddQueue {
    current: ScanCandidate,
    dialog: TagDialog,
    rest: VecDeque<ScanCandidate>,
    total: usize,
    added: usize,
    replaced: usize,
    deleted: usize,
}

impl AddQueue {
    fn new(mut candidates: VecDeque<ScanCandidate>) -> Option<Self> {
        let total = candidates.len();
        let first = candidates.pop_front()?;
        Some(Self::with(first, candidates, total, (0, 0, 0)))
    }

    /// `counts`: images added, replaced and deleted so far.
    fn with(current: ScanCandidate, rest: VecDeque<ScanCandidate>, total: usize, counts: (usize, usize, usize)) -> Self {
        let (added, replaced, deleted) = counts;
        let position = total - rest.len();
        let title = format!("Add image ({position} of {total})");
        let editor = TagEditor::new(current.tags.clone().unwrap_or_default());
        let mut dialog = TagDialog::new(title, editor, true);
        dialog.deletable = true;
        dialog.similar = Some(SimilarSearch::new(current.path.clone(), None, false));
        Self { dialog, current, rest, total, added, replaced, deleted }
    }

    /// Moves to the next image, or `None` when done.
    fn advance(mut self) -> Option<Self> {
        let next = self.rest.pop_front()?;
        let counts = (self.added, self.replaced, self.deleted);
        Some(Self::with(next, self.rest, self.total, counts))
    }

    /// "Added 3 images, replaced 1, deleted 1" for the status bar.
    fn summary(&self) -> String {
        let mut text = format!("Added {} image(s)", self.added);
        if self.replaced > 0 {
            text.push_str(&format!(", replaced {}", self.replaced));
        }
        if self.deleted > 0 {
            text.push_str(&format!(", deleted {}", self.deleted));
        }
        text
    }
}

/// Where a deletion was asked from, to know what to do after it.
#[derive(Clone, Copy)]
enum DeleteFrom {
    FullView,
    Adding,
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

/// Background computation of the fingerprints missing from the library
/// (images added by older versions).
struct Indexer {
    /// (done, total, failed) every so often; disconnects when finished.
    progress: Receiver<(usize, usize, usize)>,
    last: (usize, usize, usize),
}

impl Indexer {
    /// How many images are indexed between progress reports.
    const REPORT_EVERY: usize = 20;

    fn start(ctx: &egui::Context, db_path: &Path) -> Self {
        let (tx, progress) = mpsc::channel();
        let db_path = db_path.to_path_buf();
        let ctx = ctx.clone();
        let _ = thread::Builder::new().name("indexer".into()).spawn(move || {
            let Ok(mut library) = Library::open(&db_path) else { return };
            let Ok(todo) = library.db().images_without_fingerprint() else { return };
            let total = todo.len();
            let mut failed = 0;
            for (n, image) in todo.iter().enumerate() {
                if library.index(image).is_err() {
                    failed += 1;
                }
                let done = n + 1;
                if (done % Self::REPORT_EVERY == 0 || done == total) && tx.send((done, total, failed)).is_err() {
                    return; // the library was closed
                }
                if done % Self::REPORT_EVERY == 0 {
                    ctx.request_repaint();
                }
            }
            ctx.request_repaint();
        });
        Self { progress, last: (0, 0, 0) }
    }
}

/// What the native file dialog returned (`None`: cancelled).
enum Picked {
    Files(Option<Vec<PathBuf>>),
    Folder(Option<PathBuf>),
}

/// A folder scan running on its own thread.
struct Scan {
    folder: PathBuf,
    result: Receiver<ScanResult>,
}

/// New images found (or the error, as text), plus warnings.
type ScanResult = (Result<Vec<ScanCandidate>, String>, Vec<String>);

/// Editing the tags of the image opened in full view.
struct EditTags {
    image: ImageId,
    path: PathBuf,
    dialog: TagDialog,
}

/// Window title; the open image's path is appended in full view.
pub const APP_TITLE: &str = concat!("Tagallery v", env!("CARGO_PKG_VERSION"));

/// Seconds the full-view info bar stays visible after the mouse moves.
const OVERLAY_SECONDS: f32 = 2.0;
/// Height of the full view's bottom info bar, at egui's default text size
/// (see [`overlay_bar_height`]).
const OVERLAY_BAR_HEIGHT: f32 = 32.0;

/// The info bar's height, grown with the text size.
fn overlay_bar_height(ui: &egui::Ui) -> f32 {
    fonts::scaled(ui, OVERLAY_BAR_HEIGHT).size.max(OVERLAY_BAR_HEIGHT)
}

pub struct App {
    ctx: egui::Context,
    db_path: PathBuf,
    library: Library,
    gallery: Gallery,
    thumbs: ThumbnailCache,
    viewer: Viewer,
    sidebar: Sidebar,
    adding: Option<AddQueue>,
    editing: Option<EditTags>,
    tool: Option<ToolDialog>,
    /// Pending native file dialog (runs on its own thread).
    picker: Option<Receiver<Picked>>,
    /// Folder picked with "Add folder…", waiting for the user to choose
    /// whether subfolders are included.
    folder: Option<PathBuf>,
    scan: Option<Scan>,
    /// Directory the file dialog starts in (last one used).
    last_dir: Option<PathBuf>,
    /// Tag names of the image open in full view (cached per image).
    open_tags: Option<(ImageId, Vec<String>)>,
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
            picker: None,
            folder: None,
            scan: None,
            last_dir: None,
            open_tags: None,
            last_viewed: None,
            reveal: false,
            status: None,
            title: APP_TITLE.to_owned(),
            add_vault: false,
            fingerprints: Fingerprinter::new(ctx),
            similar: None,
            indexer: Some(Indexer::start(ctx, &db_path)),
            confirm_delete: None,
            db_path,
        })
    }

    fn dialog_open(&self) -> bool {
        self.adding.is_some()
            || self.editing.is_some()
            || self.tool.is_some()
            || self.folder.is_some()
            || self.similar.is_some()
            || self.confirm_delete.is_some()
    }

    /// Picks up the indexer's progress; reports when it's done.
    fn poll_indexer(&mut self) {
        let Some(indexer) = &mut self.indexer else { return };
        loop {
            match indexer.progress.try_recv() {
                Ok(progress) => indexer.last = progress,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => break,
            }
        }
        let (done, total, failed) = indexer.last;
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
                let dialog = ToolDialog::new(db, tag);
                self.tool = self.report(dialog);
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
        // Images must be in the library folder, so start there.
        let dir = self.last_dir.clone().or_else(|| Some(self.library.root().to_path_buf()));
        let ctx = self.ctx.clone();
        thread::spawn(move || {
            // Portal filters are case-sensitive globs, so `*.jpg` alone would
            // hide `photo.JPG`; list both cases. "All files" is a fallback for
            // anything else (unsupported picks are skipped and reported).
            let extensions: Vec<String> =
                IMAGE_EXTENSIONS.iter().flat_map(|e| [e.to_string(), e.to_uppercase()]).collect();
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
        self.status = Some(if folder { "Choosing a folder…" } else { "Choosing images…" }.into());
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
                self.last_dir = folder.as_deref().and_then(Path::parent).map(Path::to_path_buf);
                self.folder = folder;
                return;
            }
        };
        let Some(paths) = paths.filter(|p| !p.is_empty()) else { return };
        self.last_dir = paths[0].parent().map(Path::to_path_buf);

        let result = self.library.candidates(&paths);
        let Some(sorted) = self.report(result) else { return };
        let mut notes = Vec::new();
        if !sorted.known.is_empty() {
            notes.push(format!("{} already in the library", sorted.known.len()));
        }
        if !sorted.unsupported.is_empty() {
            notes.push(format!("{} not a supported image", sorted.unsupported.len()));
        }
        if !notes.is_empty() {
            self.status = Some(format!("Skipped: {}.", notes.join(", ")));
        }
        if !sorted.outside.is_empty() {
            let count = sorted.outside.len();
            let error = format!(
                "Error: {count} image{} outside the library folder {} not added (images must be in that folder or below it).",
                if count == 1 { "" } else { "s" },
                self.library.root().display()
            );
            self.status = Some(match self.status.take() {
                Some(skipped) => format!("{error} {skipped}"),
                None => error,
            });
        }
        self.adding = AddQueue::new(sorted.candidates.into());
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
        let (tx, rx) = mpsc::channel();
        let db_path = self.db_path.clone();
        let dir = folder.clone();
        let ctx = self.ctx.clone();
        thread::spawn(move || {
            let result = Library::open(&db_path).map(|mut library| {
                let found = library.scan(&dir, recursive);
                (found, library.take_warnings())
            });
            let sent = match result {
                Ok((found, warnings)) => (found.map_err(|e| e.to_string()), warnings),
                Err(e) => (Err(e.to_string()), Vec::new()),
            };
            let _ = tx.send(sent);
            ctx.request_repaint();
        });
        self.status = Some(format!("Scanning {}…", folder.display()));
        self.scan = Some(Scan { folder, result: rx });
    }

    /// Picks up a finished scan, waiting while another dialog is open so the
    /// add dialog doesn't open on top of it.
    fn poll_scan(&mut self) {
        let Some(scan) = &self.scan else { return };
        if self.dialog_open() {
            return;
        }
        let (found, warnings) = match scan.result.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => (Err("the scan stopped unexpectedly".into()), Vec::new()),
            Ok(result) => result,
        };
        let folder = self.scan.take().expect("scan present").folder;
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
            self.adding = AddQueue::new(found.into());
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
            tag_tools::Outcome::Rename { tag, new_name } => (
                self.library.rename_tag(tag, &new_name),
                format!("Renamed tag to “{new_name}”."),
            ),
            tag_tools::Outcome::Move { from, to } => (
                self.library.move_tag(from, &to).map(|_| ()),
                format!("Changed tag to the existing “{to}”."),
            ),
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

    // -------------------------------------------------------------- grid

    fn grid_ui(&mut self, ui: &mut egui::Ui) {
        if self.adding.is_none() {
            // Free full-size previews left over from the add dialog.
            self.viewer.clear();
        }
        let action = egui::Panel::right("filter")
            .resizable(true)
            .default_size(240.0)
            .size_range(160.0..=480.0)
            .show(ui, |ui| {
                let shortcuts = !self.dialog_open();
                self.sidebar.show(ui, &self.gallery, shortcuts)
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
                if let Some(Indexer { last: (done, total, _), .. }) = &self.indexer
                    && *total > 0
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
        let Some(index) = self.gallery.selected_index() else { return };
        let images = self.gallery.images();
        let path = images[index].path.clone();
        let neighbours: Vec<&Path> = [index.checked_sub(1), Some(index + 1)]
            .into_iter()
            .flatten()
            .filter_map(|i| images.get(i).map(|img| img.path.as_path()))
            .collect();
        self.viewer.focus(ui.ctx(), &path, &neighbours);

        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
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
            self.gallery.open(self.gallery.images().len().saturating_sub(1));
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
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let mut status = match how {
            Removal::Trash => format!("Moved {name} to the trash."),
            Removal::Permanent => format!("Deleted {name}."),
        };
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
                // Reported in the queue's summary when it ends.
                if let Some(queue) = &mut self.adding {
                    queue.deleted += 1;
                }
                self.status = Some(status);
                self.next_in_queue();
            }
        }
    }

    /// Replaces a library image with the one being added (see
    /// [`Library::replace`]). If the library's image can't go to the trash,
    /// asks whether to delete it for good.
    fn replace(&mut self, existing: ImageId, how: Removal) {
        let Some(queue) = &self.adding else { return };
        let incoming = queue.current.path.clone();
        let old = self.library.db().image(existing).ok().flatten().map(|i| i.path);
        let prepared = self.fingerprints.take_prepared(&incoming);
        let result = self.library.replace(existing, &incoming, how, prepared);
        if let Err(tagallery::Error::Trash { path, reason }) = result {
            self.confirm_delete = Some(PendingDelete { path, reason, from: DeleteFrom::Replacing(existing) });
            return;
        }
        let warnings = self.library.take_warnings();
        if let Err(e) = result {
            self.status = Some(format!("Error: {e}"));
            return; // keep the dialog open so the error can be read
        }
        let new_name = incoming.file_name().unwrap_or_default().to_string_lossy();
        let mut status = format!("Added {new_name} in place of the library's similar image");
        if let Some(old) = &old {
            self.fingerprints.forget(old);
            let old_name = old.file_name().unwrap_or_default().to_string_lossy();
            status = match how {
                Removal::Trash => format!("Replaced {old_name} (now in the trash) with {new_name}"),
                Removal::Permanent => format!("Replaced {old_name} (deleted) with {new_name}"),
            };
        }
        status.push('.');
        if !warnings.is_empty() {
            status.push_str(&format!(" Warning: {}", warnings.join("; ")));
        }
        self.status = Some(status);
        self.open_tags = None;
        let refreshed = self.gallery.refresh(self.library.db());
        self.report(refreshed);
        if let Some(queue) = &mut self.adding {
            queue.replaced += 1;
        }
        self.next_in_queue();
    }

    /// Asks whether to delete a file for good after the trash failed.
    fn confirm_delete_ui(&mut self, ctx: &egui::Context) {
        let Some(pending) = &self.confirm_delete else { return };
        let mut confirmed = false;
        let mut cancelled = false;
        let modal = egui::Modal::new(egui::Id::unique("confirm-delete")).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.heading("Delete permanently?");
            ui.add_space(8.0);
            let name = pending.path.file_name().unwrap_or_default().to_string_lossy();
            ui.add(egui::Label::new(format!("{name} couldn't be moved to the trash: {}", pending.reason)).wrap());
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
        let Some(dialog) = &mut self.similar else { return };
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
                if let Some(index) = self.gallery.images().iter().position(|i| i.id == id) {
                    self.gallery.open(index);
                }
                self.similar = None;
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
        ui.ctx().request_repaint_after_secs(OVERLAY_SECONDS - idle + 0.05);

        let image = &self.gallery.images()[index];
        let name = image.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let total = self.gallery.images().len();

        let rect = ui.max_rect();
        let bar = egui::Rect::from_min_max(egui::pos2(rect.left(), rect.bottom() - overlay_bar_height(ui)), rect.max);
        let painter = ui.painter();
        painter.rect_filled(bar, 0.0, egui::Color32::from_black_alpha(170));
        let font = fonts::scaled(ui, 14.0);
        let left = format!("{name}   {}/{total}", index + 1);
        painter.text(bar.left_center() + egui::vec2(12.0, 0.0), egui::Align2::LEFT_CENTER, left, font.clone(), egui::Color32::WHITE);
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
    fn tag_strip(&mut self, ui: &mut egui::Ui, index: usize, bar_visible: bool) {
        const MARGIN: f32 = 12.0;
        /// Gap between the tags and the bottom edge (or the info bar).
        const BOTTOM_MARGIN: f32 = 6.0;
        let id = self.gallery.images()[index].id;
        let tags = self.tags_of(id);
        if tags.is_empty() {
            return;
        }
        let text = tags.join("   ");

        let view = ui.max_rect();
        let mut bottom = view.bottom() - BOTTOM_MARGIN;
        if bar_visible {
            bottom -= overlay_bar_height(ui);
        }
        let painter = ui.painter();
        let wrap = (view.width() - 2.0 * MARGIN).max(100.0);
        let galley = painter.layout(text, fonts::scaled(ui, 15.0), egui::Color32::WHITE, wrap);
        let pos = egui::pos2(view.left() + MARGIN, bottom - galley.size().y);
        for (offset, alpha) in [(2.0, 90), (1.0, 220)] {
            painter.galley_with_override_text_color(
                pos + egui::vec2(offset, offset),
                galley.clone(),
                egui::Color32::from_black_alpha(alpha),
            );
        }
        painter.galley(pos, galley, egui::Color32::WHITE);
    }

    fn tags_of(&mut self, id: ImageId) -> &[String] {
        if self.open_tags.as_ref().is_none_or(|(cached, _)| *cached != id) {
            let tags = self.library.db().tags_of(id).unwrap_or_default();
            self.open_tags = Some((id, tags.into_iter().map(|t| t.name).collect()));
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
        let Some(image) = self.gallery.selected().cloned() else { return };
        let tags = self.tags_of(image.id).to_vec();
        let dialog = TagDialog::new("Edit tags".into(), TagEditor::new(tags), false);
        self.editing = Some(EditTags { image: image.id, path: image.path, dialog });
    }

    /// What the tag dialogs read from and draw with.
    fn env(&mut self) -> Env<'_> {
        let indexing = self.indexing();
        Env {
            db: self.library.db(),
            viewer: &mut self.viewer,
            thumbs: &mut self.thumbs,
            fingerprints: &mut self.fingerprints,
            indexing,
        }
    }

    fn editing_ui(&mut self, ctx: &egui::Context) {
        let Some(mut edit) = self.editing.take() else { return };
        let shown = edit.dialog.show(ctx, &edit.path, true, None, self.env());
        self.editing = Some(edit);
        let Some(edit) = &mut self.editing else { return };
        match shown {
            Outcome::Pending => return,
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
        let Some(mut queue) = self.adding.take() else { return };
        let next = queue.rest.front().map(|c| c.path.clone());
        // Decoding is done in the background while the tags are chosen, so
        // saving only has to write the results.
        let upcoming: Vec<&Path> = [Some(queue.current.path.as_path()), next.as_deref()].into_iter().flatten().collect();
        self.fingerprints.prepare(&upcoming);
        let shown = queue.dialog.show(ctx, &queue.current.path, false, next.as_deref(), self.env());
        self.adding = Some(queue);
        let Some(queue) = &mut self.adding else { return };
        match shown {
            Outcome::Pending => return,
            Outcome::Save => {
                let path = queue.current.path.clone();
                let tags = queue.dialog.editor.tags().to_vec();
                let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
                let prepared = self.fingerprints.take_prepared(&path);
                let result = self.library.add_prepared(&path, &tags, prepared);
                if self.report(result).is_none() {
                    return; // keep the dialog open so the error can be read
                }
                let refreshed = self.gallery.refresh(self.library.db());
                self.report(refreshed);
                if let Some(queue) = &mut self.adding {
                    queue.added += 1;
                }
            }
            Outcome::Skip => {}
            Outcome::Delete => {
                let path = queue.current.path.clone();
                self.delete(path, Removal::Trash, DeleteFrom::Adding);
                return;
            }
            Outcome::Replace(existing) => {
                self.replace(existing, Removal::Trash);
                return;
            }
            Outcome::Cancel => {
                let left = queue.rest.len() + 1;
                self.status = Some(format!("{}; {left} not added.", queue.summary()));
                self.adding = None;
                return;
            }
        }
        self.next_in_queue();
    }

    /// Moves the add queue on to its next image, or ends it.
    fn next_in_queue(&mut self) {
        let Some(queue) = self.adding.take() else { return };
        let summary = queue.summary();
        self.adding = queue.advance();
        if self.adding.is_none() {
            self.status = Some(format!("{summary}."));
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
        self.fingerprints.begin_frame();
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
        self.folder_ui(&ctx);
    }
}
