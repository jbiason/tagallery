// Tagallery: an image gallery that sorts pictures by tags.
// Copyright (C) 2026 Julio Biason
// SPDX-License-Identifier: AGPL-3.0-or-later

//! How tags are drawn: "category: tag", in the category's colour (see
//! `tagallery::categories`).

use eframe::egui::{Color32, RichText};
use tagallery::categories::{Rgb, Shown};

pub fn color32([r, g, b]: Rgb) -> Color32 {
    Color32::from_rgb(r, g, b)
}

/// A tag's label, in its category's colour (if any).
pub fn text(shown: Shown) -> RichText {
    with_color(RichText::new(shown.label), shown.color)
}

/// `text` in `color`, when there is one.
pub fn with_color(text: RichText, color: Option<Rgb>) -> RichText {
    match color {
        Some(color) => text.color(color32(color)),
        None => text,
    }
}
