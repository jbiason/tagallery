// Tagallery: an image gallery that sorts pictures by tags.
// Copyright (C) 2026 Julio Biason
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The add dialog's footer: a strip of thumbnails with the images of the
//! queue added so far, the one being added and the next one. Only those:
//! thumbnails of the rest of the queue would be made for images that may
//! never be looked at.

use std::path::PathBuf;

use eframe::egui::{self, Color32, Rect, Sense, Stroke, StrokeKind, Vec2};

use super::thumbnails::{Thumbnail, ThumbnailCache};

/// Side of each thumbnail.
const THUMB_SIDE: f32 = 64.0;
/// Room around each thumbnail for its outline.
const MARGIN: f32 = 3.0;
/// Height the strip takes.
pub const HEIGHT: f32 = THUMB_SIDE + 2.0 * MARGIN;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// In the library already; can be revisited.
    Added,
    /// The image being added.
    Current,
    /// The one after it; shown, but can't be picked before the current one
    /// is done.
    Next,
}

pub struct Item {
    pub path: PathBuf,
    pub kind: Kind,
    /// The image the dialog shows.
    pub selected: bool,
}

/// Draws the strip. `reveal`: scroll the selected item into view (when the
/// selection changed). Returns the index of a clicked item, if any.
pub fn show(
    ui: &mut egui::Ui,
    items: &[Item],
    thumbs: &mut ThumbnailCache,
    reveal: bool,
) -> Option<usize> {
    let mut clicked = None;
    egui::ScrollArea::horizontal()
        .id_salt("add-queue-strip")
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                for (index, item) in items.iter().enumerate() {
                    let sense = if item.kind == Kind::Next {
                        Sense::hover()
                    } else {
                        Sense::click()
                    };
                    let (cell, response) = ui.allocate_exact_size(Vec2::splat(HEIGHT), sense);
                    paint(ui, cell, item, thumbs);
                    if reveal && item.selected {
                        response.scroll_to_me(Some(egui::Align::Center));
                    }
                    let name = item.path.file_name().unwrap_or_default().to_string_lossy();
                    let hover = match item.kind {
                        Kind::Added => format!("{name}\nAdded · Alt+← / Alt+→ to move"),
                        Kind::Current => format!("{name}\nBeing added"),
                        Kind::Next => format!("{name}\nNext"),
                    };
                    let response = response.on_hover_text(hover);
                    if response.clicked() {
                        clicked = Some(index);
                    }
                    if item.kind != Kind::Next {
                        response.on_hover_cursor(egui::CursorIcon::PointingHand);
                    }
                }
            });
        });
    clicked
}

fn paint(ui: &egui::Ui, cell: Rect, item: &Item, thumbs: &mut ThumbnailCache) {
    let area = cell.shrink(MARGIN);
    // Images being added aren't in the library: their thumbnails mustn't
    // be written next to them.
    let thumb = match item.kind {
        Kind::Added => thumbs.get(&item.path),
        Kind::Current | Kind::Next => thumbs.preview(&item.path),
    };
    match thumb {
        Thumbnail::Ready(texture) => {
            let size = texture.resolution_vec2();
            let scale = (area.width() / size.x).min(area.height() / size.y);
            let fitted = Rect::from_center_size(area.center(), size * scale);
            let uv = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
            // The next image is dimmed: it isn't up yet.
            let tint = if item.kind == Kind::Next {
                Color32::from_gray(90)
            } else {
                Color32::WHITE
            };
            ui.painter().image(texture.id(), fitted, uv, tint);
        }
        Thumbnail::Loading => egui::Spinner::new().paint_at(ui, area.shrink(THUMB_SIDE / 4.0)),
        Thumbnail::Failed(_) => {
            let font = super::fonts::scaled(ui, 18.0);
            let color = ui.visuals().warn_fg_color;
            ui.painter()
                .text(area.center(), egui::Align2::CENTER_CENTER, "⚠", font, color);
        }
    }
    let visuals = ui.visuals();
    let stroke = if item.selected {
        Stroke::new(2.0, visuals.selection.stroke.color)
    } else if item.kind == Kind::Current {
        // Where the queue stands, while looking at an earlier image.
        Stroke::new(1.0, visuals.weak_text_color())
    } else {
        Stroke::NONE
    };
    if stroke != Stroke::NONE {
        ui.painter()
            .rect_stroke(cell.shrink(1.0), 3.0, stroke, StrokeKind::Inside);
    }
}
