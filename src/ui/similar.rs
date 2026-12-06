// Tagallery: an image gallery that sorts pictures by tags.
// Copyright (C) 2026 Julio Biason
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Similar images: fingerprints computed in the background, the search
//! against the library, the result list (shared by the add dialog and the
//! full view's dialog) and the full view's "Similar images" dialog.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use eframe::egui::{self, Id, Key, Modifiers, RichText, Sense};
use tagallery::db::{Database, ImageId, SimilarImage};
use tagallery::library::Prepared;
use tagallery::similar::{self, Fingerprint};
use tagallery::thumbs;

use super::loader::Loader;
use super::thumbnails::{Thumbnail, ThumbnailCache};

/// (image path, whether to also keep its thumbnail, see
/// [`Fingerprinter::prepare`])
type Job = (PathBuf, bool);
type Done = Result<(Fingerprint, Option<image::DynamicImage>), String>;

/// Fingerprints of images, computed by a background worker and kept.
pub struct Fingerprinter {
    loader: Loader<Job, Done>,
    known: HashMap<PathBuf, Option<Result<Fingerprint, String>>>,
    /// Thumbnails made along the way for images about to be added.
    thumbnails: HashMap<PathBuf, image::DynamicImage>,
}

impl Fingerprinter {
    pub fn new(ctx: &egui::Context) -> Self {
        let loader = Loader::new(ctx, "fingerprint", 1, |(path, prepare): &Job| {
            let result = if *prepare {
                thumbs::generate(path).and_then(|thumb| {
                    let print = similar::fingerprint_with_thumbnail(path, &thumb)?;
                    Ok((print, Some(thumb)))
                })
            } else {
                similar::fingerprint(path).map(|print| (print, None))
            };
            result.map_err(|e| e.to_string())
        });
        Self { loader, known: HashMap::new(), thumbnails: HashMap::new() }
    }

    /// Picks up finished fingerprints. Call once per frame.
    pub fn begin_frame(&mut self) {
        for ((path, _), result) in self.loader.results() {
            let print = result.map(|(print, thumb)| {
                if let Some(thumb) = thumb {
                    self.thumbnails.insert(path.clone(), thumb);
                }
                print
            });
            self.known.insert(path, Some(print));
        }
    }

    /// The fingerprint of `path`, or `None` while it's being computed.
    fn get(&mut self, path: &Path) -> Option<&Result<Fingerprint, String>> {
        self.known
            .entry(path.to_path_buf())
            .or_insert_with(|| {
                self.loader.request((path.to_path_buf(), false));
                None
            })
            .as_ref()
    }

    /// Gets images about to be added (the first one first) ready in the
    /// background: their fingerprint, and a thumbnail to write when they
    /// are added (see [`Fingerprinter::take_prepared`]). Thumbnails kept
    /// for any other image are dropped.
    pub fn prepare(&mut self, paths: &[&Path]) {
        self.thumbnails.retain(|path, _| paths.contains(&path.as_path()));
        // The loader serves the newest request first.
        for path in paths.iter().rev() {
            if !self.known.contains_key(*path) {
                self.known.insert(path.to_path_buf(), None);
                self.loader.request((path.to_path_buf(), true));
            }
        }
    }

    /// What is ready for adding `path`; anything missing (e.g. still being
    /// computed) is left for the library to compute.
    pub fn take_prepared(&mut self, path: &Path) -> Prepared {
        let fingerprint = match self.known.get(path) {
            Some(Some(Ok(print))) => Some(print.clone()),
            _ => None,
        };
        Prepared { fingerprint, thumbnail: self.thumbnails.remove(path) }
    }

    /// Drops what is known about `path` (e.g. it was deleted).
    pub fn forget(&mut self, path: &Path) {
        self.known.remove(path);
        self.thumbnails.remove(path);
    }
}

/// A similar image, with its tags if they were asked for.
pub struct Row {
    pub similar: SimilarImage,
    pub tags: Vec<String>,
}

pub struct Found {
    /// The searched image's own fingerprint.
    pub print: Fingerprint,
    pub rows: Vec<Row>,
}

enum State {
    Waiting,
    Ready(Found),
    Failed(String),
}

/// Most height the add dialog's list of similar images takes before it
/// scrolls.
const COMPACT_LIST_HEIGHT: f32 = 170.0;

/// While the library is being indexed, searches are repeated this often
/// (in seconds) to pick up newly indexed images.
const RESEARCH_SECONDS: f64 = 1.0;

/// Looks for images in the library similar to one image.
pub struct SimilarSearch {
    path: PathBuf,
    /// The image itself, if it's in the library (left out of the results).
    exclude: Option<ImageId>,
    with_tags: bool,
    state: State,
    /// When the last search ran, and whether the library was being indexed
    /// then (so it's searched again, see [`RESEARCH_SECONDS`]).
    searched_at: f64,
    while_indexing: bool,
}

impl SimilarSearch {
    pub fn new(path: PathBuf, exclude: Option<ImageId>, with_tags: bool) -> Self {
        Self { path, exclude, with_tags, state: State::Waiting, searched_at: 0.0, while_indexing: false }
    }

    /// Runs the search once the fingerprint is known, and again while the
    /// library is being indexed and once it's done. Call every frame.
    pub fn update(&mut self, ctx: &egui::Context, db: &Database, fingerprints: &mut Fingerprinter, indexing: bool) {
        if let State::Ready(found) = &self.state {
            if !self.while_indexing {
                return;
            }
            let wait = self.searched_at + RESEARCH_SECONDS - ctx.input(|i| i.time);
            if indexing && wait > 0.0 {
                ctx.request_repaint_after_secs(wait as f32);
                return;
            }
            let print = found.print.clone();
            self.run(ctx, db, print, indexing);
            return;
        }
        if !matches!(self.state, State::Waiting) {
            return;
        }
        let stored = match self.exclude {
            Some(id) => db.fingerprint(id).unwrap_or(None),
            None => None,
        };
        let print = match stored {
            Some(print) => print,
            None => match fingerprints.get(&self.path) {
                None => return,
                Some(Err(e)) => {
                    self.state = State::Failed(e.clone());
                    return;
                }
                Some(Ok(print)) => print.clone(),
            },
        };
        self.run(ctx, db, print, indexing);
    }

    fn run(&mut self, ctx: &egui::Context, db: &Database, print: Fingerprint, indexing: bool) {
        self.state = match self.search(db, &print) {
            Ok(rows) => State::Ready(Found { print, rows }),
            Err(e) => State::Failed(e.to_string()),
        };
        self.searched_at = ctx.input(|i| i.time);
        self.while_indexing = indexing;
        if indexing {
            ctx.request_repaint_after_secs(RESEARCH_SECONDS as f32);
        }
    }

    fn search(&self, db: &Database, print: &Fingerprint) -> tagallery::Result<Vec<Row>> {
        db.similar_images(print, similar::MAX_DISTANCE, self.exclude)?
            .into_iter()
            .map(|similar| {
                let tags = if self.with_tags {
                    db.tags_of(similar.image.id)?.into_iter().map(|t| t.name).collect()
                } else {
                    Vec::new()
                };
                Ok(Row { similar, tags })
            })
            .collect()
    }

    /// The image's own fingerprint, once known.
    pub fn print(&self) -> Option<&Fingerprint> {
        match &self.state {
            State::Ready(found) => Some(&found.print),
            _ => None,
        }
    }

    /// The image's own size, once known.
    pub fn dimensions(&self) -> Option<(u32, u32)> {
        self.print().map(|p| (p.width, p.height))
    }

    /// Whether [`SimilarSearch::compact_ui`] shows anything (after
    /// [`SimilarSearch::update`]).
    pub fn has_compact_ui(&self, indexing: bool) -> bool {
        match &self.state {
            State::Waiting => false,
            State::Ready(found) => indexing || !found.rows.is_empty(),
            State::Failed(_) => true,
        }
    }

    /// The add dialog's section (call [`SimilarSearch::update`] first):
    /// nothing while searching or when there's no match (except a note while
    /// the library is being indexed), otherwise a warning with the matches.
    /// Returns the match whose compare button was clicked.
    pub fn compact_ui(&self, ui: &mut egui::Ui, thumbs: &mut ThumbnailCache, indexing: bool) -> Option<SimilarImage> {
        let found = match &self.state {
            State::Ready(found) if !found.rows.is_empty() => found,
            State::Ready(_) if indexing => {
                ui.weak("Still indexing the library; similar images may show up here.");
                return None;
            }
            State::Failed(e) => {
                ui.weak(format!("Couldn't look for similar images: {e}"));
                return None;
            }
            _ => return None,
        };
        let n = found.rows.len();
        ui.colored_label(
            ui.visuals().warn_fg_color,
            format!("⚠ {n} similar image{} already in the library", if n == 1 { "" } else { "s" }),
        );
        if indexing {
            ui.weak("Still indexing the library; there may be more.");
        }
        let action = egui::ScrollArea::vertical()
            .id_salt("similar-compact")
            .max_height(COMPACT_LIST_HEIGHT)
            // Not limited by the space left: the add dialog sizes the space
            // from this section's height (see `TagDialog::side`).
            .min_scrolled_height(COMPACT_LIST_HEIGHT)
            .show(ui, |ui| rows_ui(ui, found, thumbs, 48.0, |_| false, true))
            .inner;
        match action {
            Some(RowAction::Compare(i)) => Some(found.rows[i].similar.clone()),
            _ => None,
        }
    }
}

/// Plain-words closeness for a hash distance.
pub(super) fn closeness(distance: u32) -> &'static str {
    match distance {
        0 => "identical",
        1..=4 => "nearly identical",
        _ => "similar",
    }
}

/// How `other` compares in size to `this`.
pub(super) fn size_note(this: &Fingerprint, other: &Fingerprint) -> &'static str {
    let pixels = |p: &Fingerprint| u64::from(p.width) * u64::from(p.height);
    match pixels(other).cmp(&pixels(this)) {
        std::cmp::Ordering::Greater => "larger",
        std::cmp::Ordering::Less => "smaller",
        std::cmp::Ordering::Equal => "same size",
    }
}

enum RowAction {
    /// The row was clicked.
    Open(ImageId),
    /// The compare button of this row (by index) was clicked.
    Compare(usize),
}

/// The matches, one per row: thumbnail, name, size, closeness and (if
/// loaded) tags. Rows for which `clickable` holds can be clicked; with
/// `compare`, each row has a button to compare it with the searched image.
fn rows_ui(
    ui: &mut egui::Ui,
    found: &Found,
    thumbs: &mut ThumbnailCache,
    thumb_side: f32,
    clickable: impl Fn(ImageId) -> bool,
    compare: bool,
) -> Option<RowAction> {
    let mut clicked = None;
    for (index, row) in found.rows.iter().enumerate() {
        let print = &row.similar.fingerprint;
        let path = &row.similar.image.path;
        let button_side = ui.spacing().interact_size.y;
        let inner = ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(thumb_side, thumb_side), Sense::hover());
            match thumbs.get(path) {
                Thumbnail::Ready(texture) => {
                    let size = texture.resolution_vec2();
                    let scale = (rect.width() / size.x).min(rect.height() / size.y);
                    let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                    let fitted = egui::Rect::from_center_size(rect.center(), size * scale);
                    ui.painter().image(texture.id(), fitted, uv, egui::Color32::WHITE);
                }
                Thumbnail::Loading => egui::Spinner::new().paint_at(ui, rect.shrink(thumb_side / 4.0)),
                Thumbnail::Failed(_) => {
                    let font = super::fonts::scaled(ui, 18.0);
                    let color = ui.visuals().warn_fg_color;
                    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, "⚠", font, color);
                }
            }
            ui.vertical(|ui| {
                if compare {
                    // Room for the button on the right.
                    ui.set_max_width(ui.available_width() - button_side - ui.spacing().item_spacing.x);
                }
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                ui.add(egui::Label::new(RichText::new(name).strong()).truncate());
                ui.label(format!(
                    "{} × {} ({}) · {}",
                    print.width,
                    print.height,
                    size_note(&found.print, print),
                    closeness(row.similar.distance)
                ));
                if !row.tags.is_empty() {
                    ui.add(egui::Label::new(RichText::new(row.tags.join(", ")).weak()).wrap());
                }
            });
            if compare {
                // At the right edge, centred on the row.
                let center = egui::pos2(ui.max_rect().right() - button_side / 2.0, ui.min_rect().center().y);
                let place = egui::Rect::from_center_size(center, egui::vec2(button_side, button_side));
                let button = ui.put(place, egui::Button::new("🔍"));
                if button.on_hover_text("Compare side by side with the image being added").clicked() {
                    clicked = Some(RowAction::Compare(index));
                }
            }
        });
        let id = row.similar.image.id;
        let mut response = inner.response.on_hover_text(path.display().to_string());
        if clickable(id) {
            let row_id = ui.make_persistent_id(("similar-row", id));
            response = ui.interact(response.rect, row_id, Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            if response.hovered() {
                let stroke = ui.visuals().widgets.hovered.bg_stroke;
                ui.painter().rect_stroke(response.rect.expand(2.0), 4.0, stroke, egui::StrokeKind::Outside);
            }
            if response.clicked() {
                clicked = Some(RowAction::Open(id));
            }
        }
        ui.add_space(4.0);
    }
    clicked
}

pub enum Outcome {
    Pending,
    Close,
    /// Open this image in full view.
    Open(ImageId),
}

/// The full view's "Similar images" dialog.
pub struct SimilarDialog {
    pub search: SimilarSearch,
}

impl SimilarDialog {
    pub fn new(path: PathBuf, image: ImageId) -> Self {
        Self { search: SimilarSearch::new(path, Some(image), true) }
    }

    /// `in_gallery`: whether an image can be opened (it's in the grid as
    /// filtered now).
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        db: &Database,
        fingerprints: &mut Fingerprinter,
        thumbs: &mut ThumbnailCache,
        indexing: bool,
        in_gallery: impl Fn(ImageId) -> bool,
    ) -> Outcome {
        self.search.update(ctx, db, fingerprints, indexing);
        let mut outcome = Outcome::Pending;
        let max_height = ctx.content_rect().height() * 0.7;
        let modal = egui::Modal::new(Id::unique("similar-dialog")).show(ctx, |ui| {
            ui.set_width(560.0);
            ui.heading("Similar images");
            let name = self.search.path.file_name().unwrap_or_default().to_string_lossy();
            match self.search.dimensions() {
                Some((w, h)) => ui.label(format!("{name} · {w} × {h}")),
                None => ui.label(name),
            };
            ui.add_space(6.0);
            match &self.search.state {
                State::Waiting => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Looking…");
                    });
                }
                State::Failed(e) => {
                    let color = ui.visuals().error_fg_color;
                    ui.colored_label(color, format!("Couldn't look for similar images: {e}"));
                }
                State::Ready(found) if found.rows.is_empty() => {
                    ui.weak("No similar images in the library.");
                }
                State::Ready(found) => {
                    egui::ScrollArea::vertical().max_height(max_height).show(ui, |ui| {
                        if let Some(RowAction::Open(id)) = rows_ui(ui, found, thumbs, 96.0, &in_gallery, false) {
                            outcome = Outcome::Open(id);
                        }
                    });
                    if found.rows.iter().any(|r| !in_gallery(r.similar.image.id)) {
                        ui.weak("Images outside the current filter can't be opened from here.");
                    }
                }
            }
            if indexing {
                ui.weak("Still indexing the library; results may be incomplete.");
            }
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Close").clicked() {
                    outcome = Outcome::Close;
                }
                ui.weak("Click an image to open it · S or Esc to close");
            });
        });
        let close = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::S)) || modal.should_close();
        if close && matches!(outcome, Outcome::Pending) {
            outcome = Outcome::Close;
        }
        outcome
    }
}
