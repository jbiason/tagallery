//! Modal dialog asking for an image's tags, with auto-completion.
//! Used when adding images and (later) when editing an opened image.
//!
//! Keys while typing: ↑/↓ pick a suggestion, Enter adds it, Tab completes the
//! text, Backspace on empty input removes the last tag, Ctrl+Enter saves,
//! Esc cancels.

use std::path::Path;

use eframe::egui::{self, Id, Key, Modifiers, RichText, Vec2};
use tagallery::db::Database;
use tagallery::tag_editor::{Suggestion, TagEditor};

use super::thumbnails::{Thumbnail, ThumbnailCache};

const PREVIEW: f32 = 256.0;

pub enum Outcome {
    /// Still open.
    Pending,
    /// Confirmed with at least one tag.
    Save,
    /// Don't add this image, move on to the next one.
    Skip,
    /// Close the dialog (and stop any remaining queue).
    Cancel,
}

pub struct TagDialog {
    pub title: String,
    pub editor: TagEditor,
    /// Shows a "Skip" button (for queues of images to add).
    pub skippable: bool,
    focus_requested: bool,
}

impl TagDialog {
    pub fn new(title: String, editor: TagEditor, skippable: bool) -> Self {
        Self { title, editor, skippable, focus_requested: false }
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        image: &Path,
        db: &Database,
        thumbs: &mut ThumbnailCache,
    ) -> Outcome {
        let mut outcome = Outcome::Pending;
        let modal = egui::Modal::new(Id::unique("tag-dialog")).show(ctx, |ui| {
            ui.set_width(480.0);
            ui.heading(&self.title);
            ui.weak(image.display().to_string());
            ui.add_space(8.0);
            preview(ui, image, thumbs);
            ui.add_space(8.0);

            self.chips(ui);
            if let Some(o) = self.input(ui, db) {
                outcome = o;
            }
            self.suggestions(ui);

            ui.separator();
            ui.horizontal(|ui| {
                let can_save = !self.editor.tags().is_empty();
                let save = ui.add_enabled(can_save, egui::Button::new("Save"));
                if save.clicked() {
                    outcome = Outcome::Save;
                }
                if !can_save {
                    save.on_disabled_hover_text("Add at least one tag");
                }
                if self.skippable && ui.button("Skip").on_hover_text("Don't add this image").clicked() {
                    outcome = Outcome::Skip;
                }
                if ui.button("Cancel").clicked() {
                    outcome = Outcome::Cancel;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.weak("Ctrl+Enter to save");
                });
            });
        });
        if modal.should_close() && matches!(outcome, Outcome::Pending) {
            outcome = Outcome::Cancel;
        }
        // Ctrl+Enter with nothing chosen yet does nothing rather than saving
        // an untagged image.
        if matches!(outcome, Outcome::Save) && self.editor.tags().is_empty() {
            outcome = Outcome::Pending;
        }
        outcome
    }

    fn chips(&mut self, ui: &mut egui::Ui) {
        let mut remove = None;
        ui.horizontal_wrapped(|ui| {
            if self.editor.tags().is_empty() {
                ui.weak("No tags yet.");
            }
            for (i, tag) in self.editor.tags().iter().enumerate() {
                if ui.button(format!("{tag}  ✕")).on_hover_text("Remove").clicked() {
                    remove = Some(i);
                }
            }
        });
        if let Some(i) = remove {
            self.editor.remove(i);
        }
    }

    /// The text field. Navigation keys are consumed *before* the TextEdit
    /// sees them so it keeps focus and doesn't move the cursor.
    fn input(&mut self, ui: &mut egui::Ui, db: &Database) -> Option<Outcome> {
        let id = Id::unique("tag-dialog-input");
        let mut outcome = None;
        if ui.memory(|m| m.has_focus(id)) {
            ui.input_mut(|i| {
                if i.consume_key(Modifiers::COMMAND, Key::Enter) {
                    // Take whatever is highlighted along with the save.
                    self.editor.commit();
                    outcome = Some(Outcome::Save);
                }
                if i.consume_key(Modifiers::NONE, Key::Enter) {
                    self.editor.commit();
                }
                if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                    self.editor.highlight_next();
                }
                if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                    self.editor.highlight_previous();
                }
                if i.consume_key(Modifiers::NONE, Key::Tab) {
                    self.editor.complete();
                }
                if self.editor.input().is_empty() && i.consume_key(Modifiers::NONE, Key::Backspace) {
                    self.editor.remove_last();
                }
            });
        }
        let response = ui.add(
            egui::TextEdit::singleline(self.editor.input_mut())
                .id(id)
                .hint_text("Type a tag…")
                .desired_width(f32::INFINITY),
        );
        if !self.focus_requested {
            response.request_focus();
            self.focus_requested = true;
        }
        if let Err(e) = self.editor.refresh(db) {
            ui.colored_label(ui.visuals().error_fg_color, e.to_string());
        }
        outcome
    }

    fn suggestions(&mut self, ui: &mut egui::Ui) {
        let mut accept = None;
        let highlighted = self.editor.highlighted();
        for (i, suggestion) in self.editor.suggestions().iter().enumerate() {
            let text = match suggestion {
                Suggestion::Existing { name, count } => RichText::new(format!("{name}  ({count})")),
                Suggestion::Create(name) => RichText::new(format!("Create “{name}”")).italics(),
            };
            if ui.selectable_label(highlighted == Some(i), text).clicked() {
                accept = Some(i);
            }
        }
        if let Some(i) = accept {
            self.editor.accept(i);
            ui.memory_mut(|m| m.request_focus(Id::unique("tag-dialog-input")));
        }
    }
}

fn preview(ui: &mut egui::Ui, image: &Path, thumbs: &mut ThumbnailCache) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), PREVIEW), egui::Sense::hover());
    match thumbs.preview(image) {
        Thumbnail::Ready(texture) => {
            let size = texture.resolution_vec2();
            let scale = (PREVIEW / size.y).min(rect.width() / size.x);
            let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
            ui.painter().image(
                texture.id(),
                egui::Rect::from_center_size(rect.center(), size * scale),
                uv,
                egui::Color32::WHITE,
            );
        }
        Thumbnail::Loading => {
            ui.put(egui::Rect::from_center_size(rect.center(), Vec2::splat(24.0)), egui::Spinner::new());
        }
        Thumbnail::Failed(err) => {
            ui.put(rect, egui::Label::new(RichText::new(err).color(ui.visuals().warn_fg_color)));
        }
    }
}
