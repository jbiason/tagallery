//! egui front end. All data logic lives in the `tagallery` core crate; this
//! module only renders it and translates input into core calls.

mod grid;
mod sidebar;
mod tag_dialog;
mod thumbnails;

use std::collections::VecDeque;
use std::path::PathBuf;

use eframe::egui;
use tagallery::gallery::Gallery;
use tagallery::library::{Library, ScanCandidate};
use tagallery::tag_editor::TagEditor;

use sidebar::Sidebar;
use tag_dialog::{Outcome, TagDialog};
use thumbnails::ThumbnailCache;

/// Images waiting to be added, each asked for tags in turn.
struct AddQueue {
    current: ScanCandidate,
    dialog: TagDialog,
    rest: VecDeque<ScanCandidate>,
    total: usize,
    added: usize,
}

impl AddQueue {
    fn new(mut candidates: VecDeque<ScanCandidate>) -> Option<Self> {
        let total = candidates.len();
        let first = candidates.pop_front()?;
        Some(Self::with(first, candidates, total, 0))
    }

    fn with(current: ScanCandidate, rest: VecDeque<ScanCandidate>, total: usize, added: usize) -> Self {
        let position = total - rest.len();
        let title = format!("Add image ({position} of {total})");
        let editor = TagEditor::new(current.tags.clone().unwrap_or_default());
        Self { dialog: TagDialog::new(title, editor, true), current, rest, total, added }
    }

    /// Moves to the next image, or `None` when done.
    fn advance(mut self) -> Option<Self> {
        let next = self.rest.pop_front()?;
        Some(Self::with(next, self.rest, self.total, self.added))
    }
}

pub struct App {
    db_path: PathBuf,
    library: Library,
    gallery: Gallery,
    thumbs: ThumbnailCache,
    sidebar: Sidebar,
    adding: Option<AddQueue>,
    /// Last message for the status bar (errors, warnings, results).
    status: Option<String>,
}

impl App {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        db_path: PathBuf,
        library: Library,
        to_add: Vec<ScanCandidate>,
    ) -> anyhow::Result<Self> {
        let gallery = Gallery::new(library.db())?;
        let thumbs = ThumbnailCache::new(&cc.egui_ctx);
        let adding = AddQueue::new(to_add.into());
        Ok(Self { db_path, library, gallery, thumbs, sidebar: Sidebar::default(), adding, status: None })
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

    fn apply_filter(&mut self, action: sidebar::Action) {
        let db = self.library.db();
        let result = match action {
            sidebar::Action::Add(tag) => self.gallery.add_filter(db, tag),
            sidebar::Action::Remove(tag) => self.gallery.remove_filter(db, tag),
            sidebar::Action::Clear => self.gallery.clear_filter(db),
        };
        self.report(result);
    }

    fn adding_ui(&mut self, ctx: &egui::Context) {
        let Some(queue) = &mut self.adding else { return };
        match queue.dialog.show(ctx, &queue.current.path, self.library.db(), &mut self.thumbs) {
            Outcome::Pending => return,
            Outcome::Save => {
                let path = queue.current.path.clone();
                let tags = queue.dialog.editor.tags().to_vec();
                let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
                let result = self.library.add_image(&path, &tags);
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
            Outcome::Cancel => {
                let left = queue.rest.len() + 1;
                self.status = Some(format!("Added {} image(s); {left} not added.", queue.added));
                self.adding = None;
                return;
            }
        }
        let queue = self.adding.take().expect("queue present");
        let added = queue.added;
        self.adding = queue.advance();
        if self.adding.is_none() {
            self.status = Some(format!("Added {added} image(s)."));
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.thumbs.begin_frame(ui.ctx());

        egui::Panel::top("status").show(ui, |ui| {
            ui.horizontal(|ui| {
                let n = self.gallery.images().len();
                ui.label(format!("{n} image{}", if n == 1 { "" } else { "s" }));
                if let Some(status) = &self.status {
                    ui.separator();
                    ui.label(status);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.weak(self.db_path.display().to_string());
                });
            });
        });

        let action = egui::Panel::right("filter")
            .resizable(true)
            .default_size(240.0)
            .size_range(160.0..=480.0)
            .show(ui, |ui| {
                let shortcuts = self.adding.is_none();
                self.sidebar.show(ui, &self.gallery, shortcuts)
            })
            .inner;
        if let Some(action) = action {
            self.apply_filter(action);
        }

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
            if let Some(index) = grid::show(ui, &filter, self.gallery.images(), &mut self.thumbs) {
                // Full view comes next; for now just record the selection.
                self.gallery.open(index);
            }
        });

        self.adding_ui(&ui.ctx().clone());
    }
}
