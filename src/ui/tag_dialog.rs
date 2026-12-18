// Tagallery: an image gallery that sorts pictures by tags.
// Copyright (C) 2026 Julio Biason
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Modal dialog asking for an image's tags, with auto-completion.
//! Used when adding images and when editing an opened image. It covers most
//! of the window: a large preview on the left, tags on the right.
//!
//! The suggestion list shows every tag while nothing is typed and the tags
//! containing the text otherwise (see [`TagEditor`]).
//!
//! Keys while typing: ↑/↓ pick a suggestion, Enter adds it, Tab completes the
//! text, Backspace on empty input removes the last tag, Ctrl+Enter saves (so
//! does Enter on empty input with nothing picked: type a tag, Enter, Enter),
//! Esc cancels. Ctrl+C copies the image to the clipboard (unless text is
//! selected in the input, which it then copies as usual). When deleting is
//! allowed, Delete on empty input deletes the image.
//!
//! In the similar-images list, 🔍 opens a [`CompareDialog`] on top.
//!
//! When adding, a strip of the queue's images runs along the bottom (see
//! [`queue_strip`]).

use std::path::Path;

use eframe::egui::{self, Id, Key, Modifiers, RichText};
use tagallery::categories::Categories;
use tagallery::db::{Database, ImageId};
use tagallery::tag_editor::{Suggestion, TagEditor};

use super::compare::{self, CompareDialog};
use super::queue_strip;
use super::similar::{Fingerprinter, SimilarSearch};
use super::tag_look;
use super::thumbnails::ThumbnailCache;
use super::viewer::Viewer;

/// Share of the window the dialog covers.
const WINDOW_SHARE: f32 = 0.9;
/// Width of the tag column next to the preview.
const SIDE_WIDTH: f32 = 360.0;
/// Space taken by the separator above the queue strip.
const SEPARATOR_SPACING: f32 = 6.0;

pub enum Outcome {
    /// Still open.
    Pending,
    /// Confirmed with at least one tag.
    Save,
    /// Don't add this image, move on to the next one.
    Skip,
    /// Close the dialog (and stop any remaining queue).
    Cancel,
    /// Delete the image file.
    Delete,
    /// Delete this library image and add the image in its place, with its
    /// tags.
    Replace(ImageId),
    /// This item of the queue strip was clicked.
    Pick(usize),
}

/// What the dialog reads from and draws with.
pub struct Env<'a> {
    pub db: &'a Database,
    pub categories: &'a Categories,
    pub viewer: &'a mut Viewer,
    pub thumbs: &'a mut ThumbnailCache,
    pub fingerprints: &'a mut Fingerprinter,
    /// Similarity fingerprints are still being computed for the library.
    pub indexing: bool,
}

/// What the similar-images section needs.
struct Similar<'a> {
    fingerprints: &'a mut Fingerprinter,
    thumbs: &'a mut ThumbnailCache,
    indexing: bool,
}

fn input_id() -> Id {
    Id::unique("tag-dialog-input")
}

/// Takes a Ctrl+C meant for the image: any copy, except one made while the
/// tag input holds a text selection (that one is left for the input).
fn take_image_copy(ctx: &egui::Context) -> bool {
    let id = input_id();
    let text_selected = ctx.memory(|m| m.has_focus(id))
        && egui::text_edit::TextEditState::load(ctx, id)
            .and_then(|state| state.cursor.char_range())
            .is_some_and(|range| !range.is_empty());
    if text_selected {
        return false;
    }
    ctx.input_mut(|i| {
        let copy = i.events.iter().any(|e| matches!(e, egui::Event::Copy));
        i.events.retain(|e| !matches!(e, egui::Event::Copy));
        copy
    })
}

pub struct TagDialog {
    pub title: String,
    pub editor: TagEditor,
    /// Shows a "Skip" button (for queues of images to add).
    pub skippable: bool,
    /// Shows a "Delete" button and takes the Delete key.
    pub deletable: bool,
    /// Lists similar images already in the library.
    pub similar: Option<SimilarSearch>,
    /// Revisiting an image added earlier in the queue: Cancel (and Esc)
    /// only go back to the image being added.
    pub revisiting: bool,
    /// Comparing the image with one of the similar ones.
    compare: Option<CompareDialog>,
    focus_requested: bool,
    /// Height of the similar-images section last frame, to make room for it
    /// at the bottom of the column.
    similar_height: f32,
    /// The highlight moved by key this frame (scroll it into view).
    highlight_moved: bool,
    /// The queue strip was scrolled to this dialog's image.
    strip_revealed: bool,
}

impl TagDialog {
    pub fn new(title: String, editor: TagEditor, skippable: bool) -> Self {
        Self {
            title,
            editor,
            skippable,
            deletable: false,
            similar: None,
            revisiting: false,
            compare: None,
            focus_requested: false,
            similar_height: 0.0,
            highlight_moved: false,
            strip_revealed: false,
        }
    }

    /// Whether the side-by-side comparison is open on top.
    pub fn comparing(&self) -> bool {
        self.compare.is_some()
    }

    /// Scroll the queue strip to this dialog's image again (when coming
    /// back to it).
    pub fn reveal_strip(&mut self) {
        self.strip_revealed = false;
    }

    /// `in_library`: whether `image` is already in the library (its
    /// thumbnail may then be written to disk while previewing).
    /// `next`: the image likely to be shown next, to prefetch.
    /// `strip`: the queue strip's items, when adding.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        image: &Path,
        in_library: bool,
        next: Option<&Path>,
        strip: Option<&[queue_strip::Item]>,
        env: Env,
    ) -> Outcome {
        let Env {
            db,
            categories,
            viewer,
            thumbs,
            fingerprints,
            indexing,
        } = env;
        let mut outcome = Outcome::Pending;
        let mut copy = take_image_copy(ctx);
        let compared = self
            .compare
            .as_ref()
            .map(|c| c.existing_path().to_path_buf());
        let neighbours: Vec<&Path> = next.into_iter().chain(compared.as_deref()).collect();
        viewer.focus(ctx, image, &neighbours);
        // In the input, Delete deletes text as usual while there is some.
        let typing = ctx.memory(|m| m.has_focus(input_id())) && !self.editor.input().is_empty();
        if self.deletable
            && !typing
            && self.compare.is_none()
            && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Delete))
        {
            outcome = Outcome::Delete;
        }
        // Ctrl+Enter saves wherever the focus is (say, after a chip was
        // clicked away), taking whatever is highlighted along with it. Taken
        // before the dialog is drawn so a focused button doesn't see the
        // Enter as a click.
        if self.compare.is_none()
            && ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter))
        {
            self.editor.commit();
            outcome = Outcome::Save;
        }
        // Esc closes the comparison first. Handled here, before any modal
        // is shown, so this dialog doesn't take it as its own.
        if self.compare.is_some() && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
        {
            self.close_compare();
        }
        let mut compared = self
            .compare
            .as_ref()
            .and_then(|dialog| dialog.shortcut(ctx));

        let window = ctx.content_rect().size() * WINDOW_SHARE;
        let modal = egui::Modal::new(Id::unique("tag-dialog")).show(ctx, |ui| {
            ui.set_width(window.x);
            ui.set_height(window.y);
            // The strip, with a separator above it, comes off the height.
            let spacing = ui.spacing().item_spacing.y;
            let strip_height = match strip {
                // Its scroll bar, when there are many images, goes below it.
                Some(_) => {
                    queue_strip::HEIGHT
                        + ui.spacing().scroll.allocated_width()
                        + SEPARATOR_SPACING
                        + 2.0 * spacing
                }
                None => 0.0,
            };
            let height = (window.y - strip_height).max(100.0);
            ui.horizontal_top(|ui| {
                let preview_width =
                    (window.x - SIDE_WIDTH - ui.spacing().item_spacing.x).max(100.0);
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(preview_width, height), egui::Sense::hover());
                viewer.paint(ui, rect, image, thumbs, in_library);

                ui.vertical(|ui| {
                    ui.set_width(SIDE_WIDTH);
                    ui.set_height(height);
                    let similar = Similar {
                        fingerprints: &mut *fingerprints,
                        thumbs: &mut *thumbs,
                        indexing,
                    };
                    if let Some(o) = self.side(ui, image, db, categories, similar, &mut copy) {
                        outcome = o;
                    }
                });
            });
            if let Some(items) = strip {
                ui.add(egui::Separator::default().spacing(SEPARATOR_SPACING));
                let reveal = !self.strip_revealed;
                self.strip_revealed = true;
                if let Some(index) = queue_strip::show(ui, items, thumbs, reveal) {
                    outcome = Outcome::Pick(index);
                }
            }
        });
        if let Some(dialog) = &mut self.compare {
            let print = self.similar.as_ref().and_then(SimilarSearch::print);
            let shown = dialog.show(ctx, image, print, self.editor.tags(), viewer, thumbs);
            match compared.take().unwrap_or(shown) {
                compare::Outcome::Pending => {}
                compare::Outcome::Close => self.close_compare(),
                compare::Outcome::KeepExisting => outcome = Outcome::Delete,
                compare::Outcome::Replace(id) => outcome = Outcome::Replace(id),
            }
        }
        if copy {
            viewer.copy_to_clipboard(image);
        }
        if self.compare.is_none() && modal.should_close() && matches!(outcome, Outcome::Pending) {
            outcome = Outcome::Cancel;
        }
        // Ctrl+Enter with nothing chosen yet does nothing rather than saving
        // an untagged image.
        if matches!(outcome, Outcome::Save) && self.editor.tags().is_empty() {
            outcome = Outcome::Pending;
        }
        outcome
    }

    /// Title, similar images, tags, input, suggestions and buttons (pinned
    /// to the bottom).
    fn side(
        &mut self,
        ui: &mut egui::Ui,
        image: &Path,
        db: &Database,
        categories: &Categories,
        similar: Similar,
        copy: &mut bool,
    ) -> Option<Outcome> {
        let Similar {
            fingerprints,
            thumbs,
            indexing,
        } = similar;
        let mut outcome = None;
        ui.heading(&self.title);
        let name = image.file_name().unwrap_or_default().to_string_lossy();
        ui.add(egui::Label::new(RichText::new(name).strong()).truncate())
            .on_hover_text(image.display().to_string());
        if let Some((w, h)) = self.similar.as_ref().and_then(SimilarSearch::dimensions) {
            ui.weak(format!("{w} × {h}"));
        }
        ui.add_space(8.0);
        if let Some(search) = &mut self.similar {
            super::similar::update(search, ui.ctx(), db, fingerprints, indexing);
        }

        self.chips(ui, categories);
        ui.add_space(4.0);
        if self.input(ui, db) {
            outcome = Some(Outcome::Save);
        }

        ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
            let mut hint = vec![
                "Enter (with nothing typed) or Ctrl+Enter to save",
                "Ctrl+C to copy the image",
            ];
            if self.deletable {
                hint.push("Del (with no text typed) to delete it");
            }
            // Adding a queue: the current image can be skipped, earlier
            // ones revisited.
            if self.skippable || self.revisiting {
                hint.push("Alt+← / Alt+→ to move through the queue");
            }
            hint.push(if self.revisiting {
                "Esc to go back"
            } else {
                "Esc to cancel"
            });
            ui.weak(hint.join(" · "));
            ui.horizontal(|ui| {
                let can_save = !self.editor.tags().is_empty();
                let save = ui.add_enabled(can_save, egui::Button::new("Save"));
                if save.clicked() {
                    outcome = Some(Outcome::Save);
                }
                if !can_save {
                    save.on_disabled_hover_text("Add at least one tag");
                }
                if self.skippable
                    && ui
                        .button("Skip")
                        .on_hover_text("Don't add this image")
                        .clicked()
                {
                    outcome = Some(Outcome::Skip);
                }
                let cancel = if self.revisiting {
                    ui.button("Back")
                        .on_hover_text("Back to the image being added, without saving")
                } else {
                    ui.button("Cancel")
                };
                if cancel.clicked() {
                    outcome = Some(Outcome::Cancel);
                }
                if ui
                    .button("Copy image")
                    .on_hover_text("Copy the image to the clipboard (Ctrl+C)")
                    .clicked()
                {
                    *copy = true;
                }
                if self.deletable
                    && ui
                        .button("Delete")
                        .on_hover_text("Move the image file to the trash (Del)")
                        .clicked()
                {
                    outcome = Some(Outcome::Delete);
                }
            });
            ui.separator();

            // Similar images, just above the buttons. In this bottom-up
            // layout the section's top has to be known before drawing it, so
            // it's placed by last frame's height. When the height changed
            // (the section just appeared, or a row grew), that pass is
            // discarded and redrawn. The section is drawn in a free-standing
            // child, clipped to its place, so a wrong guess can't spill over
            // and stretch the dialog; only the measured height is claimed.
            if let Some(search) = &self.similar
                && super::similar::has_compact_ui(search, indexing)
            {
                let free = ui.available_rect_before_wrap();
                let place = egui::Rect::from_min_max(
                    egui::pos2(
                        free.left(),
                        (free.bottom() - self.similar_height).max(free.top()),
                    ),
                    free.right_bottom(),
                );
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(place)
                        .layout(egui::Layout::top_down(egui::Align::LEFT)),
                );
                child.set_clip_rect(place.intersect(ui.clip_rect()));
                let clicked = super::similar::compact_ui(search, &mut child, thumbs, indexing);
                let height = child.min_rect().height();
                ui.allocate_exact_size(
                    egui::vec2(free.width(), height.min(free.height())),
                    egui::Sense::hover(),
                );
                if (height - self.similar_height).abs() > 0.5 {
                    self.similar_height = height;
                    ui.ctx().request_discard("similar images section resized");
                }
                if let Some(existing) = clicked {
                    self.compare = Some(CompareDialog::new(db, existing, image));
                    // Typing shouldn't reach the tag input behind the comparison.
                    ui.memory_mut(|m| m.surrender_focus(input_id()));
                }
                ui.separator();
            }

            // The rest of the column, top-down, for the suggestion list.
            ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| self.suggestions(ui, categories));
            });
        });
        outcome
    }

    fn close_compare(&mut self) {
        self.compare = None;
        self.focus_requested = false; // back to the tag input
    }

    fn chips(&mut self, ui: &mut egui::Ui, categories: &Categories) {
        let mut remove = None;
        ui.horizontal_wrapped(|ui| {
            if self.editor.tags().is_empty() {
                ui.weak("No tags yet.");
            }
            for (i, tag) in self.editor.tags().iter().enumerate() {
                let shown = categories.show(tag);
                let label = format!("{}  ✕", shown.label);
                if ui
                    .button(tag_look::with_color(RichText::new(label), shown.color))
                    .on_hover_text("Remove")
                    .clicked()
                {
                    remove = Some(i);
                }
            }
        });
        if let Some(i) = remove {
            self.editor.remove(i);
        }
    }

    /// The text field. Navigation keys are consumed *before* the TextEdit
    /// sees them so it keeps focus and doesn't move the cursor. Returns
    /// whether Enter asked to save.
    fn input(&mut self, ui: &mut egui::Ui, db: &Database) -> bool {
        let id = input_id();
        let mut save = false;
        if ui.memory(|m| m.has_focus(id)) {
            ui.input_mut(|i| {
                if i.consume_key(Modifiers::NONE, Key::Enter) {
                    // Nothing typed or picked to add: Enter saves instead,
                    // so a tag's Enter followed by another one saves.
                    if self.editor.input().trim().is_empty() && self.editor.highlighted().is_none()
                    {
                        save = true;
                    } else {
                        self.editor.commit();
                    }
                }
                if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                    self.editor.highlight_next();
                    self.highlight_moved = true;
                }
                if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                    self.editor.highlight_previous();
                    self.highlight_moved = true;
                }
                if i.consume_key(Modifiers::NONE, Key::Tab) {
                    self.editor.complete();
                }
                if self.editor.input().is_empty() && i.consume_key(Modifiers::NONE, Key::Backspace)
                {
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
        save
    }

    fn suggestions(&mut self, ui: &mut egui::Ui, categories: &Categories) {
        let mut accept = None;
        let highlighted = self.editor.highlighted();
        for (i, suggestion) in self.editor.suggestions().iter().enumerate() {
            let text = match suggestion {
                Suggestion::Existing { name, count } => {
                    let shown = categories.show_tag(name);
                    let text = RichText::new(format!("{}  ({count})", shown.label));
                    tag_look::with_color(text, shown.color)
                }
                Suggestion::Create(entry) => {
                    let shown = categories.show(entry);
                    let text = RichText::new(format!("Create “{}”", shown.label)).italics();
                    tag_look::with_color(text, shown.color)
                }
            };
            let item = ui.selectable_label(highlighted == Some(i), text);
            if highlighted == Some(i) && self.highlight_moved {
                item.scroll_to_me(None);
            }
            if item.clicked() {
                accept = Some(i);
            }
        }
        self.highlight_moved = false;
        if let Some(i) = accept {
            self.editor.accept(i);
            ui.memory_mut(|m| m.request_focus(Id::unique("tag-dialog-input")));
        }
    }
}
