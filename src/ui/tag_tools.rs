//! Tag maintenance dialogs: rename a tag, and move all images from one tag
//! to another ("remove the old tag, add the new one").

use eframe::egui::{self, Id, Key};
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
        Ok(Self { kind, tags, selected, text, focus_requested: false })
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
                let field = ui.add(
                    egui::TextEdit::singleline(&mut self.text)
                        .hint_text(match self.kind {
                            ToolKind::Rename => "New name",
                            ToolKind::Move => "Existing or new tag",
                        })
                        .desired_width(240.0),
                );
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

    fn tag_combo(&mut self, ui: &mut egui::Ui) {
        let current = self.selected_tag().map_or("Choose a tag…".to_owned(), |t| t.tag.name.clone());
        let before = self.selected;
        egui::ComboBox::from_id_salt("tag-tool-combo")
            .selected_text(current)
            .width(240.0)
            .height(320.0)
            .show_ui(ui, |ui| {
                for tc in &self.tags {
                    let text = format!("{}  ({})", tc.tag.name, tc.count);
                    ui.selectable_value(&mut self.selected, Some(tc.tag.id), text);
                }
            });
        if self.selected != before {
            if let ToolKind::Rename = self.kind
                && let Some(t) = self.selected_tag()
            {
                self.text = t.tag.name.clone();
            }
            self.focus_requested = false;
        }
    }

    /// Existing tags matching the "To" text, clickable to fill it in.
    fn target_suggestions(&mut self, ui: &mut egui::Ui) {
        let typed = self.text.trim().to_lowercase();
        if typed.is_empty() {
            return;
        }
        let mut pick = None;
        ui.horizontal_wrapped(|ui| {
            let matches = self
                .tags
                .iter()
                .filter(|t| Some(t.tag.id) != self.selected)
                .filter(|t| t.tag.name.to_lowercase().starts_with(&typed) && t.tag.name.to_lowercase() != typed)
                .take(8);
            for tc in matches {
                if ui.small_button(&tc.tag.name).clicked() {
                    pick = Some(tc.tag.name.clone());
                }
            }
        });
        if let Some(name) = pick {
            self.text = name;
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
