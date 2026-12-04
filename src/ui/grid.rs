//! The thumbnail grid. Only visible rows are laid out, so it scales to large
//! libraries; thumbnails are requested lazily as rows scroll into view.

use eframe::egui::{
    self, Align2, Color32, FontId, Rect, Sense, Spinner, Stroke, StrokeKind, pos2, vec2,
};
use tagallery::db::Image;

use super::thumbnails::{Thumbnail, ThumbnailCache};

/// Minimum cell side; cells grow to fill the row width.
const MIN_CELL: f32 = 160.0;
const GAP: f32 = 8.0;
const ROUNDING: f32 = 4.0;

pub struct View {
    /// Image to outline (e.g. the last one viewed in full).
    pub highlight: Option<usize>,
    /// Scroll so `highlight` is centred.
    pub reveal: bool,
}

/// Draws the grid. Returns the index of a clicked image, if any.
/// `scroll_key` identifies the current view (e.g. the active filter) so each
/// one keeps its own scroll position.
pub fn show(
    ui: &mut egui::Ui,
    scroll_key: impl std::hash::Hash + std::fmt::Debug,
    images: &[Image],
    view: &View,
    thumbs: &mut ThumbnailCache,
) -> Option<usize> {
    let width = ui.available_width();
    let columns = (((width + GAP) / (MIN_CELL + GAP)).floor() as usize).max(1);
    let cell = ((width - GAP * (columns - 1) as f32) / columns as f32).floor();
    let rows = images.len().div_ceil(columns);
    let mut clicked = None;

    ui.spacing_mut().item_spacing = vec2(GAP, GAP);
    let mut area = egui::ScrollArea::vertical().id_salt(scroll_key).auto_shrink(false);
    if view.reveal
        && let Some(index) = view.highlight
    {
        let row_top = (index / columns) as f32 * (cell + GAP);
        area = area.vertical_scroll_offset((row_top - (ui.available_height() - cell) / 2.0).max(0.0));
    }
    area.show_rows(ui, cell, rows, |ui, visible| {
        for row in visible {
            ui.horizontal(|ui| {
                let start = row * columns;
                let end = (start + columns).min(images.len());
                for (index, image) in images[start..end].iter().enumerate() {
                    let highlighted = view.highlight == Some(start + index);
                    if cell_ui(ui, image, cell, highlighted, thumbs).clicked() {
                        clicked = Some(start + index);
                    }
                }
            });
        }
    });
    clicked
}

fn cell_ui(
    ui: &mut egui::Ui,
    image: &Image,
    side: f32,
    highlighted: bool,
    thumbs: &mut ThumbnailCache,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(side, side), Sense::click());
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let visuals = ui.visuals();
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, ROUNDING, visuals.extreme_bg_color);

    let mut failure = None;
    match thumbs.get(&image.path) {
        Thumbnail::Ready(texture) => {
            let size = texture.resolution_vec2();
            let fitted = size * (side / size.max_elem());
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            painter.image(texture.id(), Rect::from_center_size(rect.center(), fitted), uv, Color32::WHITE);
        }
        Thumbnail::Loading => {
            let spinner = Rect::from_center_size(rect.center(), vec2(24.0, 24.0));
            Spinner::new().paint_at(ui, spinner);
        }
        Thumbnail::Failed(err) => {
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                "⚠",
                FontId::proportional(side / 4.0),
                visuals.warn_fg_color,
            );
            failure = Some(err.clone());
        }
    }

    if response.hovered() || highlighted {
        let width = if highlighted { 3.0 } else { 2.0 };
        let stroke = Stroke::new(width, ui.visuals().selection.stroke.color);
        painter.rect_stroke(rect, ROUNDING, stroke, StrokeKind::Inside);
    }

    let path = image.path.display().to_string();
    match failure {
        Some(err) => response.on_hover_text(format!("{path}\n\n{err}")),
        None => response.on_hover_text(path),
    }
}
