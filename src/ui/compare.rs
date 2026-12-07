// Tagallery: an image gallery that sorts pictures by tags.
// Copyright (C) 2026 Julio Biason
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Side-by-side comparison of an image being added with a similar one
//! already in the library, opened from the add dialog's similar-images
//! list. It can keep the library's image (the incoming one goes to the
//! trash) or replace it with the incoming one, which takes its tags.

use std::path::Path;

use eframe::egui::{self, Id, Key, Modifiers, RichText};
use tagallery::db::{Database, ImageId, SimilarImage};
use tagallery::similar::{self, Fingerprint};

use super::thumbnails::ThumbnailCache;
use super::viewer::Viewer;

/// Share of the window the dialog covers.
const WINDOW_SHARE: f32 = 0.95;

pub enum Outcome {
    Pending,
    /// Back to the add dialog.
    Close,
    /// Keep the library's image, delete the incoming one.
    KeepExisting,
    /// Delete the library's image, add the incoming one with its tags.
    Replace(ImageId),
}

/// One side of the comparison.
struct Side<'a> {
    heading: &'a str,
    path: &'a Path,
    print: Option<&'a Fingerprint>,
    /// Size relative to the other side ("larger", …), once known.
    note: Option<&'static str>,
    bytes: Option<u64>,
    tags: Result<&'a [String], &'a str>,
}

pub struct CompareDialog {
    existing: SimilarImage,
    /// The existing image's tags (or why they couldn't be read).
    tags: Result<Vec<String>, String>,
    existing_bytes: Option<u64>,
    incoming_bytes: Option<u64>,
}

impl CompareDialog {
    pub fn new(db: &Database, existing: SimilarImage, incoming: &Path) -> Self {
        let tags = db
            .tags_of(existing.image.id)
            .map(|tags| tags.into_iter().map(|t| t.name).collect())
            .map_err(|e| e.to_string());
        let bytes = |p: &Path| std::fs::metadata(p).ok().map(|m| m.len());
        Self {
            existing_bytes: bytes(&existing.image.path),
            incoming_bytes: bytes(incoming),
            existing,
            tags,
        }
    }

    pub fn existing_path(&self) -> &Path {
        &self.existing.image.path
    }

    /// K keeps the library's image, R replaces it. Read before any modal is
    /// shown, so the letters never reach the tag input behind this dialog.
    /// (Esc, for Close, is handled by the tag dialog.)
    pub fn shortcut(&self, ctx: &egui::Context) -> Option<Outcome> {
        ctx.input_mut(|i| {
            if i.consume_key(Modifiers::NONE, Key::K) {
                Some(Outcome::KeepExisting)
            } else if i.consume_key(Modifiers::NONE, Key::R) {
                Some(Outcome::Replace(self.existing.image.id))
            } else {
                None
            }
        })
    }

    /// `incoming_print`: the incoming image's fingerprint, once known.
    /// `incoming_tags`: the tags chosen for it so far in the add dialog.
    /// Esc is handled by the caller (see [`super::tag_dialog`]).
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        incoming: &Path,
        incoming_print: Option<&Fingerprint>,
        incoming_tags: &[String],
        viewer: &mut Viewer,
        thumbs: &mut ThumbnailCache,
    ) -> Outcome {
        let mut outcome = Outcome::Pending;
        let window = ctx.content_rect().size() * WINDOW_SHARE;
        let existing_print = &self.existing.fingerprint;
        let left = Side {
            heading: "In the library",
            path: &self.existing.image.path,
            print: Some(existing_print),
            note: incoming_print.map(|p| similar::size_comparison(p, existing_print)),
            bytes: self.existing_bytes,
            tags: self.tags.as_deref().map_err(String::as_str),
        };
        let right = Side {
            heading: "Being added",
            path: incoming,
            print: incoming_print,
            note: incoming_print.map(|p| similar::size_comparison(existing_print, p)),
            bytes: self.incoming_bytes,
            tags: Ok(incoming_tags),
        };

        egui::Modal::new(Id::unique("compare-dialog")).show(ctx, |ui| {
            ui.set_width(window.x);
            ui.set_height(window.y);
            ui.horizontal(|ui| {
                ui.heading("Compare");
                ui.weak(format!("({})", similar::closeness(self.existing.distance)));
            });
            ui.columns(2, |columns| {
                side_info(&mut columns[0], &left);
                side_info(&mut columns[1], &right);
            });

            ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                ui.weak("Moving to the trash can be undone from the desktop's trash");
                // Each side's button centred under its image, Close in the
                // middle, between the two.
                let gap = ui.spacing().item_spacing.x;
                let height = ui.spacing().interact_size.y;
                let (row, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), height), egui::Sense::hover());
                let half = (row.width() - gap) / 2.0;
                let left_half = egui::Rect::from_min_size(row.min, egui::vec2(half, height));
                let right_half = left_half.translate(egui::vec2(half + gap, 0.0));
                let centred = |ui: &mut egui::Ui, rect: egui::Rect, add: &mut dyn FnMut(&mut egui::Ui)| {
                    let builder = egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::top_down(egui::Align::Center));
                    ui.scope_builder(builder, |ui| add(ui));
                };
                centred(ui, left_half, &mut |ui| {
                    let keep = ui
                        .add(egui::Button::new("Keep this and delete incoming").shortcut_text("K"))
                        .on_hover_text("Move the image being added to the trash, and go on to the next one");
                    if keep.clicked() {
                        outcome = Outcome::KeepExisting;
                    }
                });
                centred(ui, right_half, &mut |ui| {
                    let replace = ui.add(egui::Button::new("Replace with incoming").shortcut_text("R")).on_hover_text(
                        "Move the library's image to the trash, and add this one with the library image's tags",
                    );
                    if replace.clicked() {
                        outcome = Outcome::Replace(self.existing.image.id);
                    }
                });
                centred(ui, row, &mut |ui| {
                    if ui.add(egui::Button::new("Close").shortcut_text("Esc")).on_hover_text("Back to adding, nothing changes").clicked() {
                        outcome = Outcome::Close;
                    }
                });
                ui.separator();

                ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                    let gap = ui.spacing().item_spacing.x;
                    let size = ui.available_size();
                    let (area, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                    let half = egui::vec2((area.width() - gap) / 2.0, area.height());
                    let left_rect = egui::Rect::from_min_size(area.min, half);
                    let right_rect = egui::Rect::from_min_size(area.min + egui::vec2(half.x + gap, 0.0), half);
                    viewer.paint(ui, left_rect, left.path, thumbs, true);
                    viewer.paint(ui, right_rect, right.path, thumbs, false);
                });
            });
        });
        outcome
    }
}

/// Heading, name, size and tags of one side.
fn side_info(ui: &mut egui::Ui, side: &Side) {
    ui.label(RichText::new(side.heading).strong());
    let name = side.path.file_name().unwrap_or_default().to_string_lossy();
    ui.add(egui::Label::new(name).truncate())
        .on_hover_text(side.path.display().to_string());
    let mut details = Vec::new();
    if let Some(print) = side.print {
        let mut dims = format!("{} × {}", print.width, print.height);
        if let Some(note) = side.note {
            dims.push_str(&format!(" ({note})"));
        }
        details.push(dims);
    }
    if let Some(bytes) = side.bytes {
        details.push(human_size(bytes));
    }
    ui.label(if details.is_empty() {
        "…".to_owned()
    } else {
        details.join(" · ")
    });
    match side.tags {
        Ok([]) => ui.weak("No tags."),
        Ok(tags) => ui.add(egui::Label::new(RichText::new(tags.join(", ")).weak()).wrap()),
        Err(e) => ui.colored_label(
            ui.visuals().error_fg_color,
            format!("Couldn't read the tags: {e}"),
        ),
    };
}

/// "1.4 MB", "820 KB", "512 bytes".
fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} bytes");
    }
    let mut size = bytes as f64 / 1024.0;
    let mut unit = 0;
    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    if size < 10.0 {
        format!("{size:.1} {}", UNITS[unit])
    } else {
        format!("{size:.0} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::human_size;

    #[test]
    fn sizes_read_naturally() {
        assert_eq!(human_size(512), "512 bytes");
        assert_eq!(human_size(1536), "1.5 KB");
        assert_eq!(human_size(820 * 1024), "820 KB");
        assert_eq!(human_size(3 * 1024 * 1024 + 300 * 1024), "3.3 MB");
    }
}
