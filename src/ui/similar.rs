// Tagallery: an image gallery that sorts pictures by tags.
// Copyright (C) 2026 Julio Biason
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Similar images on screen: the result list (shared by the add dialog and
//! the full view's dialog) and the full view's "Similar images" dialog. The
//! search itself is in the core (`tagallery::similar_search`).

use std::path::PathBuf;

use eframe::egui::{self, Id, Key, Modifiers, RichText, Sense};
use tagallery::db::{Database, ImageId, SimilarImage};
use tagallery::similar;
pub use tagallery::similar_search::{Fingerprinter, SimilarSearch};
use tagallery::similar_search::{Found, State};

use super::thumbnails::{Thumbnail, ThumbnailCache};

/// Most height the add dialog's list of similar images takes before it
/// scrolls.
const COMPACT_LIST_HEIGHT: f32 = 170.0;

/// Runs [`SimilarSearch::update`] with egui's clock, and repaints when it
/// wants to search again.
pub fn update(
    search: &mut SimilarSearch,
    ctx: &egui::Context,
    db: &Database,
    fingerprints: &mut Fingerprinter,
    indexing: bool,
) {
    let now = ctx.input(|i| i.time);
    if let Some(wait) = search.update(db, fingerprints, indexing, now) {
        ctx.request_repaint_after_secs(wait as f32);
    }
}

/// Whether [`compact_ui`] shows anything (after [`update`]).
pub fn has_compact_ui(search: &SimilarSearch, indexing: bool) -> bool {
    match search.state() {
        State::Waiting => false,
        State::Ready(found) => indexing || !found.rows.is_empty(),
        State::Failed(_) => true,
    }
}

/// The add dialog's section (call [`update`] first):
/// nothing while searching or when there's no match (except a note while
/// the library is being indexed), otherwise a warning with the matches.
/// Returns the match whose compare button was clicked.
pub fn compact_ui(
    search: &SimilarSearch,
    ui: &mut egui::Ui,
    thumbs: &mut ThumbnailCache,
    indexing: bool,
) -> Option<SimilarImage> {
    let found = match search.state() {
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
        format!(
            "⚠ {n} similar image{} already in the library",
            if n == 1 { "" } else { "s" }
        ),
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
        .show(ui, |ui| {
            // Measured inside, so it leaves out the scroll bar.
            let width = ui.available_width();
            rows_ui(ui, found, thumbs, 48.0, width, |_| false, true)
        })
        .inner;
    match action {
        Some(RowAction::Compare(i)) => Some(found.rows[i].similar.clone()),
        _ => None,
    }
}

/// The compare button's real size, so it fits exactly in the space kept
/// for it at the end of each row.
fn compare_button_size(ui: &egui::Ui) -> egui::Vec2 {
    let text = egui::WidgetText::from(COMPARE_ICON).into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        egui::TextStyle::Button,
    );
    let padding = ui.spacing().button_padding;
    let size = text.size() + 2.0 * padding;
    egui::vec2(size.x, size.y.max(ui.spacing().interact_size.y))
}

const COMPARE_ICON: &str = "🔍";

enum RowAction {
    /// The row was clicked.
    Open(ImageId),
    /// The compare button of this row (by index) was clicked.
    Compare(usize),
}

/// The matches, one per row: thumbnail, name, size, closeness and (if
/// loaded) tags. Rows for which `clickable` holds can be clicked; with
/// `compare`, each row has a button to compare it with the searched image.
///
/// Rows are laid out to exactly `width`, which callers take from outside
/// the scroll area holding the list. Positions taken from inside it would
/// follow the scroll area's size, which comes from last frame's content: a
/// row a little too wide would widen the list and move everything placed
/// from its right edge (the compare button) a little further every frame.
fn rows_ui(
    ui: &mut egui::Ui,
    found: &Found,
    thumbs: &mut ThumbnailCache,
    thumb_side: f32,
    width: f32,
    clickable: impl Fn(ImageId) -> bool,
    compare: bool,
) -> Option<RowAction> {
    let mut clicked = None;
    for (index, row) in found.rows.iter().enumerate() {
        let print = &row.similar.fingerprint;
        let path = &row.similar.image.path;
        let gap = ui.spacing().item_spacing.x;
        let button_size = compare_button_size(ui);
        // Thumbnail | text | button: whatever the fixed parts leave.
        let mut text_width = width - thumb_side - gap;
        if compare {
            text_width -= button_size.x + gap;
        }
        let text_width = text_width.max(0.0);
        let inner = ui.horizontal(|ui| {
            let (rect, _) =
                ui.allocate_exact_size(egui::vec2(thumb_side, thumb_side), Sense::hover());
            match thumbs.get(path) {
                Thumbnail::Ready(texture) => {
                    let size = texture.resolution_vec2();
                    let scale = (rect.width() / size.x).min(rect.height() / size.y);
                    let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                    let fitted = egui::Rect::from_center_size(rect.center(), size * scale);
                    ui.painter()
                        .image(texture.id(), fitted, uv, egui::Color32::WHITE);
                }
                Thumbnail::Loading => {
                    egui::Spinner::new().paint_at(ui, rect.shrink(thumb_side / 4.0))
                }
                Thumbnail::Failed(_) => {
                    let font = super::fonts::scaled(ui, 18.0);
                    let color = ui.visuals().warn_fg_color;
                    ui.painter()
                        .text(rect.center(), egui::Align2::CENTER_CENTER, "⚠", font, color);
                }
            }
            ui.vertical(|ui| {
                ui.set_width(text_width);
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                ui.add(egui::Label::new(RichText::new(name).strong()).truncate());
                ui.label(format!(
                    "{} × {} ({}) · {}",
                    print.width,
                    print.height,
                    similar::size_comparison(&found.print, print),
                    similar::closeness(row.similar.distance)
                ));
                if !row.tags.is_empty() {
                    ui.add(egui::Label::new(RichText::new(row.tags.join(", ")).weak()).wrap());
                }
            });
            if compare {
                // At the right edge, centred on the row.
                let center = egui::pos2(
                    rect.left() + width - button_size.x / 2.0,
                    ui.min_rect().center().y,
                );
                let place = egui::Rect::from_center_size(center, button_size);
                let button = ui.put(place, egui::Button::new(COMPARE_ICON));
                if button
                    .on_hover_text("Compare side by side with the image being added")
                    .clicked()
                {
                    clicked = Some(RowAction::Compare(index));
                }
            }
        });
        let id = row.similar.image.id;
        let mut response = inner.response.on_hover_text(path.display().to_string());
        if clickable(id) {
            let row_id = ui.make_persistent_id(("similar-row", id));
            response = ui
                .interact(response.rect, row_id, Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if response.hovered() {
                let stroke = ui.visuals().widgets.hovered.bg_stroke;
                ui.painter().rect_stroke(
                    response.rect.expand(2.0),
                    4.0,
                    stroke,
                    egui::StrokeKind::Outside,
                );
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
    /// Open this image in full view; if the filter leaves it out, the
    /// filter is cleared first.
    Open(ImageId),
}

/// The full view's "Similar images" dialog.
pub struct SimilarDialog {
    pub search: SimilarSearch,
}

impl SimilarDialog {
    pub fn new(path: PathBuf, image: ImageId) -> Self {
        Self {
            search: SimilarSearch::new(path, Some(image), true),
        }
    }

    /// `in_gallery`: whether an image is in the grid as filtered now; any
    /// can be opened, the others with the filter cleared (see
    /// [`Outcome::Open`]).
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        db: &Database,
        fingerprints: &mut Fingerprinter,
        thumbs: &mut ThumbnailCache,
        indexing: bool,
        in_gallery: impl Fn(ImageId) -> bool,
    ) -> Outcome {
        update(&mut self.search, ctx, db, fingerprints, indexing);
        let mut outcome = Outcome::Pending;
        let max_height = ctx.content_rect().height() * 0.7;
        let modal = egui::Modal::new(Id::unique("similar-dialog")).show(ctx, |ui| {
            ui.set_width(560.0);
            ui.heading("Similar images");
            let name = self
                .search
                .path()
                .file_name()
                .unwrap_or_default()
                .to_string_lossy();
            match self.search.dimensions() {
                Some((w, h)) => ui.label(format!("{name} · {w} × {h}")),
                None => ui.label(name),
            };
            ui.add_space(6.0);
            match self.search.state() {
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
                    egui::ScrollArea::vertical()
                        .max_height(max_height)
                        .show(ui, |ui| {
                            // Measured inside, so it leaves out the scroll bar.
                            let width = ui.available_width();
                            if let Some(RowAction::Open(id)) =
                                rows_ui(ui, found, thumbs, 96.0, width, |_| true, false)
                            {
                                outcome = Outcome::Open(id);
                            }
                        });
                    if found.rows.iter().any(|r| !in_gallery(r.similar.image.id)) {
                        ui.weak("Opening an image outside the current filter clears the filter.");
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
        let close =
            ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::S)) || modal.should_close();
        if close && matches!(outcome, Outcome::Pending) {
            outcome = Outcome::Close;
        }
        outcome
    }
}
