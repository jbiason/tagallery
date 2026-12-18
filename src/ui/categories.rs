// Tagallery: an image gallery that sorts pictures by tags.
// Copyright (C) 2026 Julio Biason
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The "Categories" window: categories (name, colour) on the left; on the
//! right, every tag with the category it's in, to change one at a time or,
//! with the checkboxes, several at once. Changes are saved as they're made.

use std::collections::{BTreeSet, HashMap};

use eframe::egui::{self, Id, Key, RichText};
use tagallery::categories::{Categories, Rgb};
use tagallery::db::{CategoryId, TagCount};
use tagallery::library::Library;
use tagallery::tag_editor::matching;

use super::tag_look;

/// Colours offered to new categories, the first one not taken.
const PALETTE: [Rgb; 10] = [
    [0x4c, 0xaf, 0x50], // green
    [0x21, 0x96, 0xf3], // blue
    [0xff, 0x98, 0x00], // orange
    [0x9c, 0x27, 0xb0], // purple
    [0xe9, 0x1e, 0x63], // pink
    [0x00, 0xbc, 0xd4], // cyan
    [0xff, 0xeb, 0x3b], // yellow
    [0x79, 0x55, 0x48], // brown
    [0xf4, 0x43, 0x36], // red
    [0x60, 0x7d, 0x8b], // grey blue
];

/// Width of the categories column.
const LEFT_WIDTH: f32 = 360.0;
/// Width of the name fields in the categories column.
const NAME_WIDTH: f32 = 130.0;
/// Width of the category dropdowns in the tag list.
const COMBO_WIDTH: f32 = 140.0;

pub enum Outcome {
    Pending,
    Close,
    /// Something to save; then call [`CategoryDialog::reload`].
    Change(Change),
}

pub enum Change {
    Add(String, Option<Rgb>),
    Rename(CategoryId, String),
    Color(CategoryId, Option<Rgb>),
    Delete(CategoryId),
    /// Put these tags (by name) in the category, or in none.
    Assign(Vec<String>, Option<CategoryId>),
}

impl Change {
    pub fn apply(&self, library: &mut Library) -> tagallery::Result<()> {
        match self {
            Change::Add(name, color) => library.add_category(name, *color).map(|_| ()),
            Change::Rename(id, name) => library.rename_category(*id, name),
            Change::Color(id, color) => library.set_category_color(*id, *color),
            Change::Delete(id) => library.delete_category(*id),
            Change::Assign(tags, category) => {
                let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
                library.set_tag_category(&tags, *category)
            }
        }
    }
}

/// Which tags the list shows.
#[derive(Clone, Copy, PartialEq)]
enum Show {
    All,
    Uncategorized,
    In(CategoryId),
}

pub struct CategoryDialog {
    /// Every tag, alphabetically (reloaded after each change).
    tags: Vec<TagCount>,
    /// The name fields, as being typed.
    names: HashMap<CategoryId, String>,
    /// Colours being picked, saved once the mouse button is let go.
    colors: HashMap<CategoryId, Rgb>,
    new_name: String,
    search: String,
    show: Show,
    /// Checked tags, by name.
    checked: BTreeSet<String>,
    /// Where "Move checked" puts them (`None`: no category).
    target: Option<CategoryId>,
    /// The category whose 🗑 was clicked, waiting for "Delete".
    confirm_delete: Option<CategoryId>,
}

impl CategoryDialog {
    pub fn new(library: &Library) -> tagallery::Result<Self> {
        let mut dialog = Self {
            tags: Vec::new(),
            names: HashMap::new(),
            colors: HashMap::new(),
            new_name: String::new(),
            search: String::new(),
            show: Show::All,
            checked: BTreeSet::new(),
            target: None,
            confirm_delete: None,
        };
        dialog.reload(library, false)?;
        Ok(dialog)
    }

    /// Picks up a change. After a failed one (`failed`), the name fields
    /// keep what was typed, ready to fix.
    pub fn reload(&mut self, library: &Library, failed: bool) -> tagallery::Result<()> {
        self.tags = library.db().all_tags()?;
        let categories = library.categories().list();
        if !failed {
            self.names.clear();
        }
        self.names
            .retain(|id, _| categories.iter().any(|c| c.id == *id));
        for category in categories {
            self.names
                .entry(category.id)
                .or_insert_with(|| category.name.clone());
        }
        self.colors.clear();
        let exists = |id: &CategoryId| categories.iter().any(|c| c.id == *id);
        if let Show::In(id) = self.show
            && !exists(&id)
        {
            self.show = Show::All;
        }
        if self.target.is_some_and(|id| !exists(&id)) {
            self.target = None;
        }
        let names: BTreeSet<_> = self.tags.iter().map(|t| t.tag.name.clone()).collect();
        self.checked.retain(|name| names.contains(name));
        Ok(())
    }

    pub fn show(&mut self, ctx: &egui::Context, library: &Library) -> Outcome {
        let categories = library.categories();
        let mut outcome = Outcome::Pending;
        let screen = ctx.content_rect();
        let size = egui::vec2(
            (screen.width() * 0.85).min(1100.0),
            (screen.height() * 0.85).min(800.0),
        );
        let modal = egui::Modal::new(Id::unique("categories-dialog")).show(ctx, |ui| {
            ui.set_width(size.x);
            ui.set_height(size.y);
            ui.horizontal(|ui| {
                ui.heading("Categories");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Close").clicked() {
                        outcome = Outcome::Close;
                    }
                });
            });
            ui.separator();
            let height = ui.available_height();
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(LEFT_WIDTH);
                    ui.set_height(height);
                    if let Some(change) = self.categories_column(ui, categories) {
                        outcome = Outcome::Change(change);
                    }
                });
                ui.separator();
                ui.vertical(|ui| {
                    ui.set_height(height);
                    if let Some(change) = self.tags_column(ui, categories) {
                        outcome = Outcome::Change(change);
                    }
                });
            });
        });
        if modal.should_close() && matches!(outcome, Outcome::Pending) {
            outcome = Outcome::Close;
        }
        outcome
    }

    /// How many (used) tags each category has.
    fn counts(&self, categories: &Categories) -> HashMap<CategoryId, usize> {
        let mut counts = HashMap::new();
        for tc in &self.tags {
            if let Some(category) = categories.of(&tc.tag.name) {
                *counts.entry(category.id).or_default() += 1;
            }
        }
        counts
    }

    fn categories_column(&mut self, ui: &mut egui::Ui, categories: &Categories) -> Option<Change> {
        let mut change = None;
        let counts = self.counts(categories);
        let pointer_down = ui.input(|i| i.pointer.any_down());

        // Pinned to the bottom, before the list takes the rest.
        egui::Panel::bottom("categories-new").show(ui, |ui| {
            ui.add_space(6.0);
            ui.label(RichText::new("New category").strong());
            ui.horizontal(|ui| {
                let field = ui.add(
                    egui::TextEdit::singleline(&mut self.new_name)
                        .hint_text("Name, e.g. source")
                        .desired_width(LEFT_WIDTH - 70.0),
                );
                let entered = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                let add =
                    ui.add_enabled(!self.new_name.trim().is_empty(), egui::Button::new("Add"));
                if (entered || add.clicked()) && !self.new_name.trim().is_empty() {
                    let color = next_color(categories);
                    change = Some(Change::Add(std::mem::take(&mut self.new_name), color));
                    if entered {
                        field.request_focus();
                    }
                }
            });
            ui.add_space(2.0);
        });

        egui::ScrollArea::vertical()
            .id_salt("categories-list")
            .auto_shrink(false)
            .show(ui, |ui| {
                if categories.list().is_empty() {
                    ui.weak("No categories yet. Add one below, or type “category: tag” when tagging an image.");
                }
                // A grid, so each part lines up in its own column: colour,
                // name, tag count (left-aligned), actions.
                egui::Grid::new("categories-grid")
                    .num_columns(4)
                    .spacing([8.0, 4.0])
                    .show(ui, |ui| {
                        for category in categories.list() {
                            let id = category.id;
                            // Colour: picked with the button, saved on release.
                            ui.horizontal(|ui| {
                                match self.colors.get(&id).copied().or(category.color) {
                                    Some(mut rgb) => {
                                        let picker =
                                            egui::color_picker::color_edit_button_srgb(ui, &mut rgb)
                                                .on_hover_text("Change the colour");
                                        if picker.changed() {
                                            self.colors.insert(id, rgb);
                                        }
                                        if ui.small_button("✕").on_hover_text("No colour").clicked()
                                        {
                                            change = Some(Change::Color(id, None));
                                        }
                                    }
                                    None => {
                                        if ui
                                            .small_button("🎨")
                                            .on_hover_text("Give it a colour")
                                            .clicked()
                                        {
                                            change =
                                                Some(Change::Color(id, next_color(categories)));
                                        }
                                    }
                                }
                            });
                            if let Some(&rgb) = self.colors.get(&id)
                                && !pointer_down
                                && Some(rgb) != category.color
                            {
                                change = Some(Change::Color(id, Some(rgb)));
                            }

                            let name = self.names.entry(id).or_insert_with(|| category.name.clone());
                            let field = ui.add(
                                egui::TextEdit::singleline(name)
                                    .desired_width(NAME_WIDTH)
                                    .text_color_opt(category.color.map(tag_look::color32)),
                            );
                            if field.lost_focus() && name.trim() != category.name {
                                change = Some(Change::Rename(id, name.clone()));
                            }

                            let count = counts.get(&id).copied().unwrap_or(0);
                            ui.weak(count.to_string()).on_hover_text(format!(
                                "{count} tag{} in use",
                                if count == 1 { "" } else { "s" }
                            ));

                            ui.horizontal(|ui| {
                                if ui
                                    .small_button("👁")
                                    .on_hover_text("List only its tags")
                                    .clicked()
                                {
                                    self.show = Show::In(id);
                                }
                                if self.confirm_delete == Some(id) {
                                    let delete = RichText::new("Delete")
                                        .color(ui.visuals().error_fg_color);
                                    if ui
                                        .small_button(delete)
                                        .on_hover_text("Its tags are left without a category")
                                        .clicked()
                                    {
                                        self.confirm_delete = None;
                                        change = Some(Change::Delete(id));
                                    }
                                    if ui.small_button("Keep").clicked() {
                                        self.confirm_delete = None;
                                    }
                                } else if ui
                                    .small_button("🗑")
                                    .on_hover_text("Delete this category (its tags are kept)")
                                    .clicked()
                                {
                                    self.confirm_delete = Some(id);
                                }
                            });
                            ui.end_row();
                        }
                    });
            });
        change
    }

    fn tags_column(&mut self, ui: &mut egui::Ui, categories: &Categories) -> Option<Change> {
        let mut change = None;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Tags").strong());
            ui.add(
                egui::TextEdit::singleline(&mut self.search)
                    .hint_text("Search tags…")
                    .desired_width(200.0),
            );
            let shown_text = match self.show {
                Show::All => "All tags".to_owned(),
                Show::Uncategorized => "Without a category".to_owned(),
                Show::In(id) => categories
                    .list()
                    .iter()
                    .find(|c| c.id == id)
                    .map_or_else(String::new, |c| format!("In “{}”", c.name)),
            };
            egui::ComboBox::from_id_salt("categories-show")
                .selected_text(shown_text)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.show, Show::All, "All tags");
                    ui.selectable_value(&mut self.show, Show::Uncategorized, "Without a category");
                    for category in categories.list() {
                        let text = tag_look::with_color(
                            RichText::new(format!("In “{}”", category.name)),
                            category.color,
                        );
                        ui.selectable_value(&mut self.show, Show::In(category.id), text);
                    }
                });
        });

        let visible: Vec<usize> = matching(&self.tags, &self.search)
            .into_iter()
            .filter(|&i| {
                let category = categories.of(&self.tags[i].tag.name).map(|c| c.id);
                match self.show {
                    Show::All => true,
                    Show::Uncategorized => category.is_none(),
                    Show::In(id) => category == Some(id),
                }
            })
            .collect();
        // Shown in name order, whatever the search ranks first.
        let mut visible = visible;
        visible.sort_unstable();

        // Moving several at once.
        ui.horizontal(|ui| {
            let all_checked = !visible.is_empty()
                && visible
                    .iter()
                    .all(|&i| self.checked.contains(&self.tags[i].tag.name));
            let mut toggle = all_checked;
            if ui
                .checkbox(&mut toggle, "")
                .on_hover_text("Check or uncheck all the tags listed")
                .changed()
            {
                for &i in &visible {
                    let name = &self.tags[i].tag.name;
                    if toggle {
                        self.checked.insert(name.clone());
                    } else {
                        self.checked.remove(name);
                    }
                }
            }
            ui.label(format!("{} checked", self.checked.len()));
            ui.add_enabled_ui(!self.checked.is_empty(), |ui| {
                ui.label("·  Put them in");
                category_combo(ui, "categories-target", &mut self.target, categories);
                if ui.button("Move").clicked() {
                    let tags = std::mem::take(&mut self.checked).into_iter().collect();
                    change = Some(Change::Assign(tags, self.target));
                }
            });
        });
        ui.separator();

        let row_height = ui
            .spacing()
            .interact_size
            .y
            .max(ui.text_style_height(&egui::TextStyle::Button))
            + ui.spacing().item_spacing.y;
        egui::ScrollArea::vertical()
            .id_salt("categories-tags")
            .auto_shrink(false)
            .show_rows(ui, row_height, visible.len(), |ui, rows| {
                if visible.is_empty() {
                    ui.weak("No matching tags.");
                }
                for &index in &visible[rows] {
                    let tc = &self.tags[index];
                    let name = &tc.tag.name;
                    ui.horizontal(|ui| {
                        let mut checked = self.checked.contains(name);
                        if ui.checkbox(&mut checked, "").changed() {
                            if checked {
                                self.checked.insert(name.clone());
                            } else {
                                self.checked.remove(name);
                            }
                        }
                        let mut category = categories.of(name).map(|c| c.id);
                        let before = category;
                        if category_combo(ui, ("categories-tag", name), &mut category, categories)
                            && category != before
                        {
                            change = Some(Change::Assign(vec![name.clone()], category));
                        }
                        ui.add(
                            egui::Label::new(tag_look::text(categories.show_tag(name))).truncate(),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.weak(tc.count.to_string());
                        });
                    });
                }
            });
        change
    }
}

/// A dropdown of the categories (and "No category"); returns whether one
/// was picked.
fn category_combo(
    ui: &mut egui::Ui,
    salt: impl std::hash::Hash + std::fmt::Debug,
    value: &mut Option<CategoryId>,
    categories: &Categories,
) -> bool {
    let current = value.and_then(|id| categories.list().iter().find(|c| c.id == id));
    let text = match current {
        Some(c) => tag_look::with_color(RichText::new(&c.name), c.color),
        None => RichText::new("—").weak(),
    };
    let mut picked = false;
    egui::ComboBox::from_id_salt(salt)
        .selected_text(text)
        .width(COMBO_WIDTH)
        .show_ui(ui, |ui| {
            picked |= ui
                .selectable_value(value, None, RichText::new("No category").italics())
                .clicked();
            for category in categories.list() {
                let text = tag_look::with_color(RichText::new(&category.name), category.color);
                picked |= ui
                    .selectable_value(value, Some(category.id), text)
                    .clicked();
            }
        });
    picked
}

/// The first palette colour no category has yet (cycling once all are).
fn next_color(categories: &Categories) -> Option<Rgb> {
    let used: Vec<_> = categories.list().iter().filter_map(|c| c.color).collect();
    PALETTE
        .iter()
        .find(|c| !used.contains(c))
        .or_else(|| PALETTE.get(categories.list().len() % PALETTE.len()))
        .copied()
}
