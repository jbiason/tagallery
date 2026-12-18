// Tagallery: an image gallery that sorts pictures by tags.
// Copyright (C) 2026 Julio Biason
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Right-hand filter sidebar: active filter tags, a search box, and the list
//! of related tags (every tag when no filter is active) to narrow it down.
//!
//! Keys: Ctrl+F focuses the search box; Enter adds the first match of what
//! is typed; Esc clears the search. Tab moves between the grid and the
//! sidebar; there, Up and Down go through the filter tags, the search box
//! and the tag list, and Enter removes a filter tag or adds a listed one. A,
//! D, C and G trigger the buttons at the bottom while no text field has focus.

use std::path::Path;

use eframe::egui::{self, Id, Key, Modifiers, RichText};
use tagallery::categories::Categories;
use tagallery::db::{Tag, TagId};
use tagallery::gallery::Gallery;

pub enum Action {
    Add(Tag),
    Remove(TagId),
    Clear,
    /// Open the change tag dialog, optionally with a tag preselected.
    Rename(Option<TagId>),
    AddImages,
    AddFolder,
    AddVault,
    /// Open the categories window.
    Categories,
}

/// An item in the sidebar's lists that has the keyboard. The search box
/// isn't one: it uses egui's own focus.
#[derive(Clone, Copy, PartialEq)]
enum Spot {
    /// A tag in the filter.
    Chip(usize),
    /// A tag in the list below the search box.
    Tag(usize),
}

#[derive(Default)]
pub struct Sidebar {
    query: String,
    spot: Option<Spot>,
    /// Tab presses taken out of the input (see `take_keys`).
    tabs: usize,
    /// Up/Down presses taken the same way: -1 per Up, +1 per Down.
    steps: i32,
    /// Esc was pressed in the search box. Seen by `take_keys`: by the time
    /// the box is drawn, egui has already taken its focus away.
    search_escaped: bool,
}

fn search_id() -> Id {
    Id::unique("sidebar-search")
}

impl Sidebar {
    /// Whether an item in the lists has the keyboard, so the grid must leave
    /// the arrows and Enter alone.
    pub fn in_lists(&self) -> bool {
        self.spot.is_some()
    }

    /// Takes Tab, and Up/Down while the sidebar has the keyboard, out of the
    /// input before egui uses them to move its own focus around. Only for
    /// while the grid is shown with no dialog open.
    pub fn take_keys(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        let in_search = ctx.memory(|m| m.has_focus(search_id()));
        let ours = self.spot.is_some() || in_search;
        raw.events.retain(|event| {
            let egui::Event::Key {
                key,
                pressed,
                modifiers,
                ..
            } = event
            else {
                return true;
            };
            let plain = modifiers.is_none() || (*key == Key::Tab && modifiers.shift_only());
            let step = match key {
                Key::Escape => {
                    self.search_escaped |= in_search && *pressed;
                    return true;
                }
                Key::Tab if plain => {
                    self.tabs += usize::from(*pressed);
                    return false;
                }
                Key::ArrowUp => -1,
                Key::ArrowDown => 1,
                _ => return true,
            };
            if !(plain && ours) {
                return true;
            }
            if *pressed {
                self.steps += step;
            }
            false
        });
    }

    /// Applies the keys `take_keys` collected, and keeps the highlighted
    /// item within lists that may have changed. Returns whether it moved.
    fn navigate(&mut self, ui: &egui::Ui, chips: usize, tags: usize) -> bool {
        let search_id = search_id();
        // A click anywhere hands control back to the mouse.
        if ui.input(|i| i.pointer.any_click()) {
            self.spot = None;
        }
        self.spot = match self.spot {
            Some(Spot::Chip(i)) if chips > 0 => Some(Spot::Chip(i.min(chips - 1))),
            Some(Spot::Tag(i)) if tags > 0 => Some(Spot::Tag(i.min(tags - 1))),
            Some(_) => {
                ui.memory_mut(|m| m.request_focus(search_id));
                None
            }
            None => None,
        };
        let searching = ui.memory(|m| m.has_focus(search_id));

        if std::mem::take(&mut self.tabs) % 2 == 1 {
            if self.spot.is_some() || searching {
                self.spot = None;
                ui.memory_mut(|m| m.surrender_focus(search_id));
            } else {
                ui.memory_mut(|m| m.request_focus(search_id));
            }
            return false;
        }

        let steps = std::mem::take(&mut self.steps);
        if steps == 0 || !(self.spot.is_some() || searching) {
            return false;
        }
        // One line: filter tags, the search box, then the listed tags.
        let position = match self.spot {
            Some(Spot::Chip(i)) => i,
            Some(Spot::Tag(i)) => chips + 1 + i,
            None => chips,
        };
        let last = (chips + tags) as i64;
        let target = (position as i64 + i64::from(steps)).clamp(0, last) as usize;
        self.spot = if target < chips {
            Some(Spot::Chip(target))
        } else if target == chips {
            None
        } else {
            Some(Spot::Tag(target - chips - 1))
        };
        ui.memory_mut(|m| match self.spot {
            Some(_) => m.surrender_focus(search_id),
            None => m.request_focus(search_id),
        });
        true
    }

    /// Draws the sidebar contents; the caller applies the returned action.
    /// `shortcuts` is false while something else (e.g. a dialog) owns the
    /// keyboard.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        gallery: &Gallery,
        categories: &Categories,
        vault: &Path,
        shortcuts: bool,
    ) -> Option<Action> {
        let mut action = None;
        let matches = gallery.related_matching(&self.query);
        let moved = shortcuts && self.navigate(ui, gallery.filter().len(), matches.len());
        if shortcuts && let Some(spot) = self.spot {
            if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                self.spot = None;
            } else if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
                action = Some(match spot {
                    Spot::Chip(i) => Action::Remove(gallery.filter()[i].id),
                    Spot::Tag(i) => Action::Add(matches[i].tag.clone()),
                });
            }
        }

        // Kept small: adding a library is rare next to filtering.
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let button = ui.small_button("+ Add vault…");
                if button
                    .on_hover_text("Register another library folder and open it")
                    .clicked()
                {
                    action = Some(Action::AddVault);
                }
                // The open vault, named after its folder.
                let name = vault.file_name().map_or_else(
                    || vault.display().to_string(),
                    |n| n.to_string_lossy().into_owned(),
                );
                ui.add(egui::Label::new(RichText::new(name).strong()).truncate())
                    .on_hover_text(vault.display().to_string());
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
            for (index, tag) in gallery.filter().iter().enumerate() {
                let shown = categories.show_tag(&tag.name);
                let label = RichText::new(format!("{}  ✕", shown.label));
                let label = super::tag_look::with_color(label, shown.color);
                let mut chip = egui::Button::new(label).selected(true);
                if self.spot == Some(Spot::Chip(index)) {
                    chip = chip.stroke(egui::Stroke::new(2.0, ui.visuals().strong_text_color()));
                }
                if ui.add(chip).on_hover_text("Remove from filter").clicked() {
                    action = Some(Action::Remove(tag.id));
                }
            }
        });
        ui.add_space(6.0);

        let search_id = search_id();
        if shortcuts && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F)) {
            ui.memory_mut(|m| m.request_focus(search_id));
        }
        if shortcuts && !ui.ctx().text_edit_focused() {
            action = action.or_else(|| button_shortcut(ui));
        }
        let search = ui.add(
            egui::TextEdit::singleline(&mut self.query)
                .id(search_id)
                .hint_text("Search tags (Ctrl+F)")
                .desired_width(f32::INFINITY),
        );
        if search.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            // With nothing typed, everything matches: Enter then does
            // nothing rather than add whichever tag happens to be first.
            if !self.query.trim().is_empty()
                && let Some(first) = matches.first()
            {
                action = Some(Action::Add(first.tag.clone()));
            }
            search.request_focus();
        }
        // Esc clears the search box when typing in it, the filter otherwise
        // (a highlighted tag took it already, see above).
        if std::mem::take(&mut self.search_escaped) {
            ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
            self.query.clear();
        } else if shortcuts
            && !gallery.filter().is_empty()
            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
        {
            action = action.or(Some(Action::Clear));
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
            let change = wide(ui, "Change tag…", "C")
                .on_hover_text("Rename a tag, or move its images to another tag");
            if change.clicked() {
                action = Some(Action::Rename(None));
            }
            let categories = wide(ui, "Categories…", "G")
                .on_hover_text("Group tags in categories, and give them colours");
            if categories.clicked() {
                action = Some(Action::Categories);
            }
            ui.add_space(2.0);
        });

        let heading = if gallery.filter().is_empty() {
            "All tags"
        } else {
            "Related tags"
        };
        ui.label(RichText::new(heading).strong());
        // A solid scroll bar takes its own space instead of floating over the
        // counts at the end of each row, a couple of pixels away from them.
        ui.spacing_mut().scroll = egui::style::ScrollStyle {
            bar_inner_margin: 2.0,
            ..egui::style::ScrollStyle::solid()
        };
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                if matches.is_empty() {
                    ui.weak(if self.query.trim().is_empty() {
                        "No more tags."
                    } else {
                        "No matching tags."
                    });
                }
                for (index, tc) in matches.iter().enumerate() {
                    let highlighted = self.spot == Some(Spot::Tag(index));
                    let row = ui.horizontal(|ui| {
                        if ui
                            .small_button("✏")
                            .on_hover_text("Change this tag")
                            .clicked()
                        {
                            action = Some(Action::Rename(Some(tc.tag.id)));
                        }
                        let text = super::tag_look::text(categories.show_tag(&tc.tag.name));
                        let label = ui.add(egui::Button::selectable(highlighted, text).truncate());
                        if highlighted && moved {
                            label.scroll_to_me(None);
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.weak(tc.count.to_string());
                        });
                        label
                    });
                    let hover = format!(
                        "Add to filter ({} image{})",
                        tc.count,
                        if tc.count == 1 { "" } else { "s" }
                    );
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

/// A, D, C and G: the same as the buttons at the bottom of the sidebar.
fn button_shortcut(ui: &egui::Ui) -> Option<Action> {
    ui.input_mut(|i| {
        let action = if i.consume_key(Modifiers::NONE, Key::A) {
            Action::AddImages
        } else if i.consume_key(Modifiers::NONE, Key::D) {
            Action::AddFolder
        } else if i.consume_key(Modifiers::NONE, Key::C) {
            Action::Rename(None)
        } else if i.consume_key(Modifiers::NONE, Key::G) {
            Action::Categories
        } else {
            return None;
        };
        // The key also arrives as a text event; drop it so the dialog's
        // freshly focused text box doesn't start with that letter.
        i.events.retain(|e| !matches!(e, egui::Event::Text(_)));
        Some(action)
    })
}
