// Tagallery: an image gallery that sorts pictures by tags.
// Copyright (C) 2026 Julio Biason
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The thumbnail grid. Only visible rows are laid out, so it scales to large
//! libraries; thumbnails are requested lazily as rows scroll into view.

use eframe::egui::{
    self, Align2, Color32, FontId, Key, Modifiers, Rect, Sense, Spinner, Stroke, StrokeKind, pos2,
    vec2,
};
use tagallery::db::Image;

use super::thumbnails::{Thumbnail, ThumbnailCache};

/// Minimum cell side; cells grow to fill the row width.
const MIN_CELL: f32 = 160.0;
const GAP: f32 = 8.0;
const ROUNDING: f32 = 4.0;

pub struct View {
    /// Image to outline: the last one viewed in full, or the one picked with
    /// the arrow keys.
    pub highlight: Option<usize>,
    /// Scroll so `highlight` is centred.
    pub reveal: bool,
    /// Handle the keys: arrows and Home/End move the highlight, Enter/Space
    /// open it, and Page Up/Down scroll.
    pub keys: bool,
}

/// What happened in the grid this frame.
pub struct Output {
    /// Image to open in full view (clicked, or Enter/Space on the highlight).
    pub open: Option<usize>,
    /// The highlight after the arrow keys moved it.
    pub highlight: Option<usize>,
}

/// Draws the grid. `scroll_key` identifies the current view (e.g. the
/// active filter) so each one keeps its own scroll position.
pub fn show(
    ui: &mut egui::Ui,
    scroll_key: impl std::hash::Hash + std::fmt::Debug,
    images: &[Image],
    view: &View,
    thumbs: &mut ThumbnailCache,
) -> Output {
    let viewport = ui.available_height();
    let layout = |width: f32| {
        let columns = (((width + GAP) / (MIN_CELL + GAP)).floor() as usize).max(1);
        let cell = ((width - GAP * (columns - 1) as f32) / columns as f32).floor();
        (columns, cell, images.len().div_ceil(columns))
    };
    let (mut columns, mut cell, mut rows) = layout(ui.available_width());
    if rows as f32 * (cell + GAP) > viewport {
        // It scrolls: the scroll bar takes its own space at the side.
        let bar = ui.spacing().scroll.allocated_width();
        (columns, cell, rows) = layout(ui.available_width() - bar);
    }
    let row_height = cell + GAP;
    let mut open = None;
    let mut highlight = view.highlight.filter(|&i| i < images.len());

    // Where the grid was scrolled to last frame, to tell whether the
    // highlight moved out of sight.
    let offset_id = egui::Id::unique(("grid-offset", &scroll_key));
    let offset = ui.data(|d| d.get_temp::<f32>(offset_id)).unwrap_or(0.0);

    ui.spacing_mut().item_spacing = vec2(GAP, GAP);
    let mut area = egui::ScrollArea::vertical()
        .id_salt(&scroll_key)
        .auto_shrink(false);
    if view.keys && !ui.ctx().text_edit_focused() {
        match selection_keys(ui, highlight, columns, images.len(), offset, row_height) {
            Selection::Move(index) => {
                highlight = Some(index);
                // Scroll just enough to bring its row into view.
                let top = (index / columns) as f32 * row_height;
                if top < offset {
                    area = area.vertical_scroll_offset(top);
                } else if top + cell > offset + viewport {
                    area = area.vertical_scroll_offset(top + cell - viewport);
                }
            }
            Selection::Open => open = highlight,
            Selection::None => {}
        }
    }
    if view.reveal
        && let Some(index) = highlight
    {
        let row_top = (index / columns) as f32 * row_height;
        area = area.vertical_scroll_offset((row_top - (viewport - cell) / 2.0).max(0.0));
    }
    let delta = if view.keys {
        scroll_keys(ui, row_height, viewport)
    } else {
        0.0
    };
    let shown = area.show_rows(ui, cell, rows, |ui, visible| {
        if delta != 0.0 {
            ui.scroll_with_delta(vec2(0.0, delta));
        }
        for row in visible {
            ui.horizontal(|ui| {
                let start = row * columns;
                let end = (start + columns).min(images.len());
                for (index, image) in images[start..end].iter().enumerate() {
                    let highlighted = highlight == Some(start + index);
                    if cell_ui(ui, image, cell, highlighted, thumbs).clicked() {
                        open = Some(start + index);
                    }
                }
            });
        }
    });
    ui.data_mut(|d| d.insert_temp(offset_id, shown.state.clamped_offset().y));
    Output { open, highlight }
}

enum Selection {
    None,
    Move(usize),
    Open,
}

/// Arrow keys move the highlight (starting from the first image in view
/// when there is none); Home and End move it to the first and last image;
/// Enter and Space open it.
fn selection_keys(
    ui: &egui::Ui,
    highlight: Option<usize>,
    columns: usize,
    count: usize,
    offset: f32,
    row_height: f32,
) -> Selection {
    if count == 0 {
        return Selection::None;
    }
    ui.input_mut(|i| {
        let mut pressed = |key| i.consume_key(Modifiers::NONE, key);
        let step: Option<fn(usize, usize, usize) -> usize> = if pressed(Key::ArrowLeft) {
            Some(|index, _, _| index.saturating_sub(1))
        } else if pressed(Key::ArrowRight) {
            Some(|index, _, count| (index + 1).min(count - 1))
        } else if pressed(Key::ArrowUp) {
            Some(|index, columns, _| index.checked_sub(columns).unwrap_or(index))
        } else if pressed(Key::ArrowDown) {
            // Into a shorter last row, land on its last image.
            Some(|index, columns, count| {
                let below = index + columns;
                if below < count {
                    below
                } else if index / columns < (count - 1) / columns {
                    count - 1
                } else {
                    index
                }
            })
        } else {
            None
        };
        // Home and End go to the first and last image, highlight or not.
        if pressed(Key::Home) {
            return Selection::Move(0);
        }
        if pressed(Key::End) {
            return Selection::Move(count - 1);
        }
        if let Some(step) = step {
            return Selection::Move(match highlight {
                Some(index) => step(index, columns, count),
                None => (((offset / row_height).ceil() as usize) * columns).min(count - 1),
            });
        }
        if highlight.is_some() && (pressed(Key::Enter) || pressed(Key::Space)) {
            return Selection::Open;
        }
        Selection::None
    })
}

/// Scroll amount for the pressed scrolling key, in `scroll_with_delta` terms
/// (negative moves the content up, i.e. scrolls down).
fn scroll_keys(ui: &egui::Ui, row: f32, viewport: f32) -> f32 {
    // A single-line text box (the sidebar search) has no use for Page
    // Up/Down, so these scroll the grid even while it has focus.
    // A page is every fully visible row, so nothing is skipped.
    let page = ((viewport + GAP) / row).floor().max(1.0) * row;
    ui.input_mut(|i| {
        let mut pressed = |key| i.consume_key(Modifiers::NONE, key);
        if pressed(Key::PageDown) {
            -page
        } else if pressed(Key::PageUp) {
            page
        } else {
            0.0
        }
    })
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

    let mut failure = None;
    // What the hover and highlight outline goes around: the picture itself
    // once it's there (the rest of the cell is left empty), the whole cell
    // before that.
    let mut outline = rect;
    match thumbs.get(&image.path) {
        Thumbnail::Ready(texture) => {
            let size = texture.resolution_vec2();
            let fitted = Rect::from_center_size(rect.center(), size * (side / size.max_elem()));
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            painter.image(texture.id(), fitted, uv, Color32::WHITE);
            outline = fitted;
        }
        Thumbnail::Loading => {
            painter.rect_filled(rect, ROUNDING, visuals.extreme_bg_color);
            let spinner = Rect::from_center_size(rect.center(), vec2(24.0, 24.0));
            Spinner::new().paint_at(ui, spinner);
        }
        Thumbnail::Failed(err) => {
            painter.rect_filled(rect, ROUNDING, visuals.extreme_bg_color);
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
        painter.rect_stroke(outline, ROUNDING, stroke, StrokeKind::Inside);
    }

    let path = image.path.display().to_string();
    match failure {
        Some(err) => response.on_hover_text(format!("{path}\n\n{err}")),
        None => response.on_hover_text(path),
    }
}
