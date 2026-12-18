// Tagallery: an image gallery that sorts pictures by tags.
// Copyright (C) 2026 Julio Biason
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The "Change tag" dialog: gives a tag a new name or, when that name is
//! already a tag, moves the tag's images to it and deletes the old one.
//!
//! The tag dropdown has a search box: type to narrow the list, ↑/↓ to move,
//! Enter to pick, Esc to close. The new name field suggests existing tags
//! the same way: ↑/↓ highlight one, Enter or Tab takes it.

use eframe::egui::{self, Id, Key, Modifiers, PopupCloseBehavior, RichText};
use tagallery::categories::Categories;
use tagallery::db::{Database, TagCount, TagId};
use tagallery::tag_change::{self, Plan, TagChange};
use tagallery::tag_editor::matching as filter_tags;

pub enum Outcome {
    Pending,
    Cancel,
    Change(TagChange),
}

pub struct ToolDialog {
    /// Snapshot of all tags when the dialog opened.
    tags: Vec<TagCount>,
    /// For showing the tags (they don't change while the dialog is open).
    categories: Categories,
    selected: Option<TagId>,
    text: String,
    focus_requested: bool,
    /// The dropdown's search text and highlighted match.
    search: String,
    search_highlight: usize,
    /// Whether the dropdown was open at the start of the last frame (to
    /// spot it opening).
    combo_was_open: bool,
    /// Whether the dialog has been shown yet (it opens the dropdown when
    /// no tag is chosen).
    shown: bool,
    /// Highlighted suggestion for the "Change to" field.
    target_highlight: Option<usize>,
    /// Put the cursor back in the text field on the next frame (after a
    /// failed rename or move).
    refocus: bool,
    /// "Delete tag…" was clicked for this tag: asking to confirm.
    confirm_delete: Option<TagId>,
}

impl ToolDialog {
    pub fn new(
        db: &Database,
        categories: &Categories,
        selected: Option<TagId>,
    ) -> tagallery::Result<Self> {
        let tags = db.all_tags()?;
        // Start from the current name: renames are usually small edits.
        let text = selected
            .and_then(|id| tags.iter().find(|t| t.tag.id == id))
            .map(|t| t.tag.name.clone())
            .unwrap_or_default();
        Ok(Self {
            tags,
            categories: categories.clone(),
            selected,
            text,
            focus_requested: false,
            search: String::new(),
            search_highlight: 0,
            combo_was_open: false,
            shown: false,
            target_highlight: None,
            refocus: false,
            confirm_delete: None,
        })
    }

    /// The rename or move failed: back to the text field to fix it.
    pub fn refocus(&mut self) {
        self.refocus = true;
    }

    pub fn show(&mut self, ctx: &egui::Context) -> Outcome {
        let mut outcome = Outcome::Pending;
        let modal = egui::Modal::new(Id::unique("tag-tool-dialog")).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.heading("Change tag");
            ui.add_space(8.0);

            egui::Grid::new("tag-tool-grid")
                .num_columns(2)
                .spacing([12.0, 8.0])
                .show(ui, |ui| {
                    ui.label("Tag");
                    self.tag_combo(ui);
                    ui.end_row();

                    ui.label("Change to");
                    let field_id = ui.make_persistent_id("tag-tool-field");
                    self.target_keys(ui, field_id);
                    let field = ui.add(
                        egui::TextEdit::singleline(&mut self.text)
                            .hint_text("New name or existing tag")
                            .id(field_id)
                            .desired_width(240.0),
                    );
                    if field.changed() {
                        self.target_highlight = None;
                    }
                    if !self.focus_requested && self.selected.is_some() {
                        field.request_focus();
                        self.focus_requested = true;
                    }
                    if std::mem::take(&mut self.refocus) {
                        field.request_focus();
                    }
                    // Enter takes the focus away from the field; if the name
                    // isn't acceptable, it goes back so it can be fixed.
                    if field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        if let Ok(plan) = self.plan() {
                            outcome = Outcome::Change(plan.change);
                        } else {
                            field.request_focus();
                        }
                    }
                    ui.end_row();
                });

            ui.add_space(6.0);
            let verdict = self.plan();
            match &verdict {
                Ok(plan) => ui.label(&plan.description),
                Err(problem) => ui.colored_label(ui.visuals().warn_fg_color, problem),
            };
            self.target_suggestions(ui);

            ui.separator();
            let selected = self
                .selected_tag()
                .map(|t| (t.tag.id, t.tag.name.clone(), t.count));
            let confirming = selected
                .as_ref()
                .filter(|(id, ..)| self.confirm_delete == Some(*id));
            if let Some((id, name, count)) = confirming {
                let images = format!("{count} image{}", if *count == 1 { "" } else { "s" });
                ui.label(format!(
                    "Remove “{name}” from its {images}? The images stay; only the tag goes."
                ));
                ui.horizontal(|ui| {
                    let delete = RichText::new("Delete tag").color(ui.visuals().error_fg_color);
                    if ui.button(delete).clicked() {
                        outcome = Outcome::Change(TagChange::Delete {
                            tag: *id,
                            name: name.clone(),
                        });
                    }
                    if ui.button("Keep it").clicked() {
                        self.confirm_delete = None;
                    }
                });
            } else {
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(verdict.is_ok(), egui::Button::new("Change"))
                        .clicked()
                        && let Ok(plan) = &verdict
                    {
                        outcome = Outcome::Change(plan.change.clone());
                    }
                    if ui.button("Cancel").clicked() {
                        outcome = Outcome::Cancel;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let delete = ui
                            .add_enabled(selected.is_some(), egui::Button::new("Delete tag…"))
                            .on_hover_text("Take this tag off all its images (they stay)");
                        if delete.clicked() {
                            self.confirm_delete = selected.as_ref().map(|(id, ..)| *id);
                        }
                    });
                });
            }
        });
        if modal.should_close() && matches!(outcome, Outcome::Pending) {
            outcome = Outcome::Cancel;
        }
        outcome
    }

    /// The tag to work on: a dropdown with a search box on top.
    fn tag_combo(&mut self, ui: &mut egui::Ui) {
        const SALT: &str = "tag-tool-combo";
        let button_id = ui.make_persistent_id(SALT);
        // Same as ComboBox's (private) `widget_to_popup_id`.
        let popup_id = button_id.with("popup");
        if !self.shown {
            self.shown = true;
            if self.selected.is_none() {
                egui::Popup::open_id(ui.ctx(), popup_id);
            }
        }
        // Compared at the start of each frame: a click opens the popup in the
        // middle of one, and the search box gets focus on the next.
        let open = egui::Popup::is_id_open(ui.ctx(), popup_id);
        let just_opened = open && !self.combo_was_open;
        self.combo_was_open = open;
        if just_opened {
            self.search.clear();
            self.search_highlight = 0;
        }

        let current = self
            .selected_tag()
            .map_or("Choose a tag…".to_owned(), |t| t.tag.name.clone());
        let mut picked = None;
        egui::ComboBox::from_id_salt(SALT)
            .selected_text(current)
            .width(240.0)
            .height(360.0)
            // Clicking the search box mustn't close it.
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .show_ui(ui, |ui| {
                let matches = filter_tags(&self.tags, &self.search);
                let last = matches.len().saturating_sub(1);
                let mut moved = false;
                ui.input_mut(|i| {
                    if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                        self.search_highlight = (self.search_highlight + 1).min(last);
                        moved = true;
                    }
                    if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                        self.search_highlight = self.search_highlight.saturating_sub(1);
                        moved = true;
                    }
                    if i.consume_key(Modifiers::NONE, Key::Enter) {
                        picked = matches
                            .get(self.search_highlight)
                            .map(|&n| self.tags[n].tag.id);
                    }
                });

                let search = ui.add(
                    egui::TextEdit::singleline(&mut self.search)
                        .id(button_id.with("search"))
                        .hint_text("Search tags…")
                        .desired_width(f32::INFINITY),
                );
                if just_opened {
                    search.request_focus();
                }
                let matches = if search.changed() {
                    self.search_highlight = 0;
                    filter_tags(&self.tags, &self.search)
                } else {
                    matches
                };
                ui.separator();

                egui::ScrollArea::vertical()
                    .max_height(300.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        if matches.is_empty() {
                            ui.weak("No matching tags.");
                        }
                        for (n, &index) in matches.iter().enumerate() {
                            let tc = &self.tags[index];
                            let highlighted = n == self.search_highlight;
                            let shown = self.categories.show_tag(&tc.tag.name);
                            let text = RichText::new(format!("{}  ({})", shown.label, tc.count));
                            let text = super::tag_look::with_color(text, shown.color);
                            let item = ui.selectable_label(highlighted, text);
                            if highlighted && moved {
                                item.scroll_to_me(None);
                            }
                            if item.clicked() {
                                picked = Some(tc.tag.id);
                            }
                        }
                    });
                if picked.is_some() {
                    ui.close();
                }
            });
        if let Some(id) = picked
            && self.selected != Some(id)
        {
            self.selected = Some(id);
            if let Some(t) = self.selected_tag() {
                self.text = t.tag.name.clone();
            }
            self.target_highlight = None;
        }
        if picked.is_some() {
            // Go on to the name field.
            self.focus_requested = false;
        }
    }

    /// Existing tags (other than the one being moved) starting with the
    /// "Change to" text, excluding an exact match.
    fn target_matches(&self) -> Vec<&TagCount> {
        let typed = self.text.trim().to_lowercase();
        if typed.is_empty() {
            return Vec::new();
        }
        self.tags
            .iter()
            .filter(|t| Some(t.tag.id) != self.selected)
            .filter(|t| {
                t.tag.name.to_lowercase().starts_with(&typed) && t.tag.name.to_lowercase() != typed
            })
            .take(8)
            .collect()
    }

    /// ↑/↓/Enter/Tab for the "Change to" suggestions, taken before the field sees
    /// them. Enter without a highlight is left alone (it confirms).
    fn target_keys(&mut self, ui: &egui::Ui, field_id: Id) {
        if !ui.memory(|m| m.has_focus(field_id)) {
            return;
        }
        let count = self.target_matches().len();
        let mut take = false;
        ui.input_mut(|i| {
            if count > 0 && i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                self.target_highlight =
                    Some(self.target_highlight.map_or(0, |h| (h + 1).min(count - 1)));
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                self.target_highlight = self.target_highlight.and_then(|h| h.checked_sub(1));
            }
            if self.target_highlight.is_some()
                && (i.consume_key(Modifiers::NONE, Key::Enter)
                    || i.consume_key(Modifiers::NONE, Key::Tab))
            {
                take = true;
            }
        });
        if take
            && let Some(name) = self
                .target_highlight
                .and_then(|h| self.target_matches().get(h).map(|t| t.tag.name.clone()))
        {
            self.text = name;
            self.target_highlight = None;
            // Put the cursor after the completed name.
            if let Some(mut state) = egui::text_edit::TextEditState::load(ui.ctx(), field_id) {
                let end = egui::text::CCursor::new(self.text.chars().count());
                state
                    .cursor
                    .set_char_range(Some(egui::text::CCursorRange::one(end)));
                state.store(ui.ctx(), field_id);
            }
        }
    }

    /// Existing tags matching the "Change to" text, clickable to fill it in.
    fn target_suggestions(&mut self, ui: &mut egui::Ui) {
        let mut pick = None;
        ui.horizontal_wrapped(|ui| {
            for (n, tc) in self.target_matches().into_iter().enumerate() {
                if ui
                    .selectable_label(self.target_highlight == Some(n), &tc.tag.name)
                    .clicked()
                {
                    pick = Some(tc.tag.name.clone());
                }
            }
        });
        if let Some(name) = pick {
            self.text = name;
            self.target_highlight = None;
        }
    }

    fn selected_tag(&self) -> Option<&TagCount> {
        self.selected
            .and_then(|id| self.tags.iter().find(|t| t.tag.id == id))
    }

    /// What the dialog would do, or why it can't.
    fn plan(&self) -> Result<Plan, String> {
        tag_change::plan(&self.tags, self.selected, &self.text)
    }
}
