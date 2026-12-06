//! Right-hand filter sidebar: active filter tags, a search box, and the list
//! of related tags (every tag when no filter is active) to narrow it down.
//!
//! Keys: Ctrl+F focuses the search box; Enter adds the first match; Esc
//! clears the search. A, D, R and M trigger the buttons at the bottom while
//! no text field has focus.

use eframe::egui::{self, Id, Key, Modifiers, RichText};
use tagallery::db::{Tag, TagId};
use tagallery::gallery::Gallery;

pub enum Action {
    Add(Tag),
    Remove(TagId),
    Clear,
    /// Open the rename dialog, optionally with a tag preselected.
    Rename(Option<TagId>),
    MoveImages,
    AddImages,
    AddFolder,
    AddVault,
}

#[derive(Default)]
pub struct Sidebar {
    query: String,
}

impl Sidebar {
    /// Draws the sidebar contents; the caller applies the returned action.
    /// `shortcuts` is false while something else (e.g. a dialog) owns the
    /// keyboard.
    pub fn show(&mut self, ui: &mut egui::Ui, gallery: &Gallery, shortcuts: bool) -> Option<Action> {
        let mut action = None;

        // Kept small: adding a library is rare next to filtering.
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let button = ui.small_button("+ Add vault…");
                if button.on_hover_text("Register another library folder and open it").clicked() {
                    action = Some(Action::AddVault);
                }
            });
        });
        ui.horizontal(|ui| {
            ui.heading("Filter");
            if !gallery.filter().is_empty() {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Clear").clicked() {
                        action = Some(Action::Clear);
                    }
                });
            }
        });
        ui.horizontal_wrapped(|ui| {
            if gallery.filter().is_empty() {
                ui.weak("Showing all images.");
            }
            for tag in gallery.filter() {
                let chip = egui::Button::new(format!("{}  ✕", tag.name)).selected(true);
                if ui.add(chip).on_hover_text("Remove from filter").clicked() {
                    action = Some(Action::Remove(tag.id));
                }
            }
        });
        ui.add_space(6.0);

        let search_id = Id::unique("sidebar-search");
        if shortcuts && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F)) {
            ui.memory_mut(|m| m.request_focus(search_id));
        }
        if shortcuts && !ui.ctx().text_edit_focused() {
            action = action.or_else(|| button_shortcut(ui));
        }
        let matches = gallery.related_matching(&self.query);
        let search = ui.add(
            egui::TextEdit::singleline(&mut self.query)
                .id(search_id)
                .hint_text("Search tags (Ctrl+F)")
                .desired_width(f32::INFINITY),
        );
        if search.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            if let Some(first) = matches.first() {
                action = Some(Action::Add(first.tag.clone()));
            }
            search.request_focus();
        }
        if search.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
            self.query.clear();
        }
        ui.add_space(4.0);

        // Pinned to the bottom; must be added before the scroll area so the
        // list takes only the remaining space.
        egui::Panel::bottom("sidebar-actions").show(ui, |ui| {
            ui.add_space(4.0);
            // Full-width buttons, stacked, so they line up at any sidebar width.
            let wide = |ui: &mut egui::Ui, text: &str, key: &str| {
                let button = egui::Button::new(text).shortcut_text(key);
                ui.add(button.min_size(egui::vec2(ui.available_width(), 0.0)))
            };
            if wide(ui, "Add images…", "A").clicked() {
                action = Some(Action::AddImages);
            }
            if wide(ui, "Add folder…", "D").clicked() {
                action = Some(Action::AddFolder);
            }
            if wide(ui, "Rename tag…", "R").clicked() {
                action = Some(Action::Rename(None));
            }
            if wide(ui, "Move images…", "M").on_hover_text("Move all images from one tag to another").clicked() {
                action = Some(Action::MoveImages);
            }
            ui.add_space(2.0);
        });

        let heading = if gallery.filter().is_empty() { "All tags" } else { "Related tags" };
        ui.label(RichText::new(heading).strong());
        // A solid scroll bar takes its own space instead of floating over the
        // counts at the end of each row, a couple of pixels away from them.
        ui.spacing_mut().scroll = egui::style::ScrollStyle {
            bar_inner_margin: 2.0,
            ..egui::style::ScrollStyle::solid()
        };
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            if matches.is_empty() {
                ui.weak(if self.query.trim().is_empty() { "No more tags." } else { "No matching tags." });
            }
            for tc in &matches {
                let row = ui.horizontal(|ui| {
                    if ui.small_button("✏").on_hover_text("Rename").clicked() {
                        action = Some(Action::Rename(Some(tc.tag.id)));
                    }
                    let label = ui.add(egui::Button::selectable(false, &tc.tag.name).truncate());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.weak(tc.count.to_string());
                    });
                    label
                });
                let hover = format!("Add to filter ({} image{})", tc.count, if tc.count == 1 { "" } else { "s" });
                if row.inner.on_hover_text(hover).clicked() {
                    action = Some(Action::Add(tc.tag.clone()));
                }
            }
        });

        // Adding a tag usually means the search is done.
        if matches!(action, Some(Action::Add(_))) {
            self.query.clear();
        }
        action
    }
}

/// A, D, R and M: the same as the buttons at the bottom of the sidebar.
fn button_shortcut(ui: &egui::Ui) -> Option<Action> {
    ui.input_mut(|i| {
        let action = if i.consume_key(Modifiers::NONE, Key::A) {
            Action::AddImages
        } else if i.consume_key(Modifiers::NONE, Key::D) {
            Action::AddFolder
        } else if i.consume_key(Modifiers::NONE, Key::R) {
            Action::Rename(None)
        } else if i.consume_key(Modifiers::NONE, Key::M) {
            Action::MoveImages
        } else {
            return None;
        };
        // The key also arrives as a text event; drop it so the dialog's
        // freshly focused text box doesn't start with that letter.
        i.events.retain(|e| !matches!(e, egui::Event::Text(_)));
        Some(action)
    })
}
