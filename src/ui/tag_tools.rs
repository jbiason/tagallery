//! Tag maintenance dialogs: rename a tag, and move all images from one tag
//! to another ("remove the old tag, add the new one").
//!
//! The tag dropdown has a search box: type to narrow the list, ↑/↓ to move,
//! Enter to pick, Esc to close. The "To" field of a move suggests existing
//! tags the same way: ↑/↓ highlight one, Enter or Tab takes it.

use eframe::egui::{self, Id, Key, Modifiers, PopupCloseBehavior};
use tagallery::db::{Database, TagCount, TagId};

pub enum ToolKind {
    Rename,
    Move,
}

pub enum Outcome {
    Pending,
    Cancel,
    Rename { tag: TagId, new_name: String },
    Move { from: TagId, to: String },
}

pub struct ToolDialog {
    kind: ToolKind,
    /// Snapshot of all tags when the dialog opened.
    tags: Vec<TagCount>,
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
    /// Highlighted suggestion for the "To" field.
    target_highlight: Option<usize>,
}

impl ToolDialog {
    pub fn new(kind: ToolKind, db: &Database, selected: Option<TagId>) -> tagallery::Result<Self> {
        let tags = db.all_tags()?;
        let text = match kind {
            // Start from the current name: renames are usually small edits.
            ToolKind::Rename => selected
                .and_then(|id| tags.iter().find(|t| t.tag.id == id))
                .map(|t| t.tag.name.clone())
                .unwrap_or_default(),
            ToolKind::Move => String::new(),
        };
        Ok(Self {
            kind,
            tags,
            selected,
            text,
            focus_requested: false,
            search: String::new(),
            search_highlight: 0,
            combo_was_open: false,
            shown: false,
            target_highlight: None,
        })
    }

    pub fn show(&mut self, ctx: &egui::Context) -> Outcome {
        let mut outcome = Outcome::Pending;
        let title = match self.kind {
            ToolKind::Rename => "Rename tag",
            ToolKind::Move => "Move images to another tag",
        };
        let modal = egui::Modal::new(Id::unique("tag-tool-dialog")).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.heading(title);
            ui.add_space(8.0);

            egui::Grid::new("tag-tool-grid").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                ui.label(match self.kind {
                    ToolKind::Rename => "Tag",
                    ToolKind::Move => "From",
                });
                self.tag_combo(ui);
                ui.end_row();

                ui.label(match self.kind {
                    ToolKind::Rename => "New name",
                    ToolKind::Move => "To",
                });
                let field_id = ui.make_persistent_id("tag-tool-field");
                if matches!(self.kind, ToolKind::Move) {
                    self.target_keys(ui, field_id);
                }
                let field = ui.add(
                    egui::TextEdit::singleline(&mut self.text)
                        .hint_text(match self.kind {
                            ToolKind::Rename => "New name",
                            ToolKind::Move => "Existing or new tag",
                        })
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
                if field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && self.validate().is_ok() {
                    outcome = self.confirm();
                }
                ui.end_row();
            });

            if matches!(self.kind, ToolKind::Move) {
                self.target_suggestions(ui);
            }

            ui.add_space(6.0);
            let verdict = self.validate();
            match &verdict {
                Ok(msg) => ui.label(msg),
                Err(msg) => ui.colored_label(ui.visuals().warn_fg_color, msg),
            };

            ui.separator();
            ui.horizontal(|ui| {
                let label = match self.kind {
                    ToolKind::Rename => "Rename",
                    ToolKind::Move => "Move",
                };
                if ui.add_enabled(verdict.is_ok(), egui::Button::new(label)).clicked() {
                    outcome = self.confirm();
                }
                if ui.button("Cancel").clicked() {
                    outcome = Outcome::Cancel;
                }
            });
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

        let current = self.selected_tag().map_or("Choose a tag…".to_owned(), |t| t.tag.name.clone());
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
                        picked = matches.get(self.search_highlight).map(|&n| self.tags[n].tag.id);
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

                egui::ScrollArea::vertical().max_height(300.0).auto_shrink([false, true]).show(ui, |ui| {
                    if matches.is_empty() {
                        ui.weak("No matching tags.");
                    }
                    for (n, &index) in matches.iter().enumerate() {
                        let tc = &self.tags[index];
                        let highlighted = n == self.search_highlight;
                        let item = ui.selectable_label(highlighted, format!("{}  ({})", tc.tag.name, tc.count));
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
            if let ToolKind::Rename = self.kind
                && let Some(t) = self.selected_tag()
            {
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
    /// "To" text, excluding an exact match.
    fn target_matches(&self) -> Vec<&TagCount> {
        let typed = self.text.trim().to_lowercase();
        if typed.is_empty() {
            return Vec::new();
        }
        self.tags
            .iter()
            .filter(|t| Some(t.tag.id) != self.selected)
            .filter(|t| t.tag.name.to_lowercase().starts_with(&typed) && t.tag.name.to_lowercase() != typed)
            .take(8)
            .collect()
    }

    /// ↑/↓/Enter/Tab for the "To" suggestions, taken before the field sees
    /// them. Enter without a highlight is left alone (it confirms).
    fn target_keys(&mut self, ui: &egui::Ui, field_id: Id) {
        if !ui.memory(|m| m.has_focus(field_id)) {
            return;
        }
        let count = self.target_matches().len();
        let mut take = false;
        ui.input_mut(|i| {
            if count > 0 && i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                self.target_highlight = Some(self.target_highlight.map_or(0, |h| (h + 1).min(count - 1)));
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                self.target_highlight = self.target_highlight.and_then(|h| h.checked_sub(1));
            }
            if self.target_highlight.is_some()
                && (i.consume_key(Modifiers::NONE, Key::Enter) || i.consume_key(Modifiers::NONE, Key::Tab))
            {
                take = true;
            }
        });
        if take
            && let Some(name) = self.target_highlight.and_then(|h| self.target_matches().get(h).map(|t| t.tag.name.clone()))
        {
            self.text = name;
            self.target_highlight = None;
            // Put the cursor after the completed name.
            if let Some(mut state) = egui::text_edit::TextEditState::load(ui.ctx(), field_id) {
                let end = egui::text::CCursor::new(self.text.chars().count());
                state.cursor.set_char_range(Some(egui::text::CCursorRange::one(end)));
                state.store(ui.ctx(), field_id);
            }
        }
    }

    /// Existing tags matching the "To" text, clickable to fill it in.
    fn target_suggestions(&mut self, ui: &mut egui::Ui) {
        let mut pick = None;
        ui.horizontal_wrapped(|ui| {
            for (n, tc) in self.target_matches().into_iter().enumerate() {
                if ui.selectable_label(self.target_highlight == Some(n), &tc.tag.name).clicked() {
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
        self.selected.and_then(|id| self.tags.iter().find(|t| t.tag.id == id))
    }

    fn existing(&self, name: &str) -> Option<&TagCount> {
        // Matches the database's case-insensitive tag names.
        self.tags.iter().find(|t| t.tag.name.eq_ignore_ascii_case(name))
    }

    /// Ok(explanation of what will happen) or Err(why it can't be done).
    fn validate(&self) -> Result<String, String> {
        let Some(tag) = self.selected_tag() else { return Err("Choose a tag.".into()) };
        let name = self.text.trim();
        if name.is_empty() {
            return Err("Enter a name.".into());
        }
        let images = |n: u64| format!("{n} image{}", if n == 1 { "" } else { "s" });
        match self.kind {
            ToolKind::Rename => match self.existing(name) {
                Some(other) if other.tag.id != tag.tag.id => Err(format!(
                    "A tag named “{}” already exists. Use “Move images…” to merge them.",
                    other.tag.name
                )),
                _ if name == tag.tag.name => Err("That's the current name.".into()),
                _ => Ok(format!("“{}” will be renamed on {}.", tag.tag.name, images(tag.count))),
            },
            ToolKind::Move => match self.existing(name) {
                Some(other) if other.tag.id == tag.tag.id => Err("Choose a different tag to move to.".into()),
                Some(other) => Ok(format!(
                    "{} will move from “{}” to the existing “{}”; “{}” will be deleted.",
                    images(tag.count),
                    tag.tag.name,
                    other.tag.name,
                    tag.tag.name
                )),
                None => Ok(format!(
                    "{} will move from “{}” to a new tag “{name}”; “{}” will be deleted.",
                    images(tag.count),
                    tag.tag.name,
                    tag.tag.name
                )),
            },
        }
    }

    fn confirm(&self) -> Outcome {
        let Some(tag) = self.selected else { return Outcome::Pending };
        let text = self.text.trim().to_owned();
        match self.kind {
            ToolKind::Rename => Outcome::Rename { tag, new_name: text },
            ToolKind::Move => Outcome::Move { from: tag, to: text },
        }
    }
}

/// Indices of the tags matching `search` (case-insensitive): names starting
/// with it first, then names containing it elsewhere, each group in the
/// original order. An empty search matches everything.
fn filter_tags(tags: &[TagCount], search: &str) -> Vec<usize> {
    let search = search.trim().to_lowercase();
    let names: Vec<String> = tags.iter().map(|t| t.tag.name.to_lowercase()).collect();
    let prefix = (0..tags.len()).filter(|&n| names[n].starts_with(&search));
    let inside = (0..tags.len()).filter(|&n| !names[n].starts_with(&search) && names[n].contains(&search));
    prefix.chain(inside).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tagallery::db::Tag;

    fn tags(names: &[&str]) -> Vec<TagCount> {
        names
            .iter()
            .enumerate()
            .map(|(n, name)| TagCount { tag: Tag { id: TagId(n as i64), name: (*name).into() }, count: 1 })
            .collect()
    }

    #[test]
    fn filter_puts_prefix_matches_first() {
        let t = tags(&["seaside", "beach", "Sea", "sunset", "overseas"]);
        assert_eq!(filter_tags(&t, "sea"), [0, 2, 4]);
        assert_eq!(filter_tags(&t, " SEA "), [0, 2, 4]);
    }

    #[test]
    fn empty_filter_keeps_everything() {
        let t = tags(&["b", "a"]);
        assert_eq!(filter_tags(&t, ""), [0, 1]);
        assert!(filter_tags(&t, "zzz").is_empty());
    }
}
