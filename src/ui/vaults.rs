// Tagallery: an image gallery that sorts pictures by tags.
// Copyright (C) 2026 Julio Biason
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Vaults: the libraries listed in the configuration file. [`Root`] shows
//! the vault selection screen when there is none yet (first run) or several
//! to choose from, then hands over to [`App`]. It also switches libraries
//! when "Add vault…" is used in the sidebar.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;

use eframe::egui::{self, RichText};
use tagallery::library::Library;
use tagallery::vaults::{self, Vaults};

use super::{App, fonts};

pub struct Root {
    ctx: egui::Context,
    vaults: Vaults,
    app: Option<App>,
    /// Pending native folder dialog for a new vault.
    picker: Option<Receiver<Option<PathBuf>>>,
    /// Shown on the selection screen.
    error: Option<String>,
}

impl Root {
    /// `opened` is the library to show right away (from `--db-path` or the
    /// only vault); without it, the selection screen comes first.
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        vaults: Vaults,
        opened: Option<(Library, PathBuf)>,
    ) -> anyhow::Result<Self> {
        let ctx = cc.egui_ctx.clone();
        fonts::install_system_fonts(&ctx);
        // Solid scroll bars take their own space next to the content,
        // instead of floating over its right edge (counts at the end of
        // rows, say), a couple of pixels away from it. For every scroll
        // area, egui's own (dropdowns) included.
        ctx.all_styles_mut(|style| {
            style.spacing.scroll = egui::style::ScrollStyle {
                bar_inner_margin: 2.0,
                ..egui::style::ScrollStyle::solid()
            };
        });
        let mut root = Self {
            ctx,
            vaults,
            app: None,
            picker: None,
            error: None,
        };
        if let Some((library, db_path)) = opened {
            root.start(db_path, library)?;
        }
        Ok(root)
    }

    fn start(&mut self, db_path: PathBuf, library: Library) -> anyhow::Result<()> {
        self.app = Some(App::new(&self.ctx, db_path, library)?);
        Ok(())
    }

    /// Opens a vault, replacing the current library only if that works.
    fn open(&mut self, vault: &Path) -> Result<(), String> {
        if !vault.exists() {
            return Err(format!("{} doesn't exist anymore.", vault.display()));
        }
        let db_path = vaults::db_file(vault);
        let library = Library::open(&db_path)
            .map_err(|e| format!("Can't open {}: {e}", db_path.display()))?;
        self.start(db_path, library).map_err(|e| e.to_string())
    }

    /// In the status bar when a library is open, else on this screen.
    fn show_error(&mut self, error: String) {
        match &mut self.app {
            Some(app) => app.status = Some(format!("Error: {error}")),
            None => self.error = Some(error),
        }
    }

    /// Asks for a vault folder without blocking the UI.
    fn pick_vault(&mut self) {
        if self.picker.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let ctx = self.ctx.clone();
        thread::spawn(move || {
            let picked = rfd::FileDialog::new()
                .set_title("Choose the vault folder")
                .pick_folder();
            let _ = tx.send(picked);
            ctx.request_repaint();
        });
        self.picker = Some(rx);
        if let Some(app) = &mut self.app {
            app.status = Some("Choosing a vault folder…".into());
        }
    }

    /// Registers and opens the folder picked for a new vault.
    fn poll_picker(&mut self) {
        let Some(rx) = &self.picker else { return };
        let picked = match rx.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                self.picker = None;
                self.show_error("the folder dialog failed to open.".into());
                return;
            }
            Ok(picked) => picked,
        };
        self.picker = None;
        if let Some(app) = &mut self.app {
            app.status = None;
        }
        let Some(folder) = picked else { return };
        let added = self
            .vaults
            .add(&folder)
            .and_then(|vault| self.vaults.save().map(|()| vault));
        let result = added
            .map_err(|e| e.to_string())
            .and_then(|vault| self.open(&vault));
        if let Err(e) = result {
            self.show_error(e);
        }
    }

    fn selection_ui(&mut self, ui: &mut egui::Ui) {
        let mut open = None;
        let mut delete = None;
        let mut add = false;
        let list = self.vaults.list();
        egui::CentralPanel::default().show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.set_max_width(560.0);
                ui.add_space(48.0);
                ui.heading("Tagallery");
                ui.add_space(8.0);
                if list.is_empty() {
                    ui.label("Choose the folder for your library (a vault). Its images go in it or in folders below it, and the database, tagallery.db, is kept there.");
                } else {
                    ui.label("Choose a vault to open.");
                }
                ui.add_space(12.0);
                let last = list.len() == 1;
                egui::ScrollArea::vertical().max_height(ui.available_height() - 80.0).show(ui, |ui| {
                    for vault in list {
                        egui::Frame::group(ui.style()).show(ui, |ui| {
                            // Name and path: two lines of text.
                            let height = 2.0 * ui.text_style_height(&egui::TextStyle::Body) + ui.spacing().item_spacing.y;
                            let size = egui::vec2(ui.available_width(), height);
                            let row = egui::Layout::right_to_left(egui::Align::Center);
                            ui.allocate_ui_with_layout(size, row, |ui| {
                                let remove = ui
                                    .add_enabled(!last, egui::Button::new("Delete"))
                                    .on_hover_text("Remove from the list (its files are kept)")
                                    .on_disabled_hover_text("At least one vault must remain");
                                if remove.clicked() {
                                    delete = Some(vault.clone());
                                }
                                if ui.button("Open").clicked() {
                                    open = Some(vault.clone());
                                }
                                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                                    let name = vault.file_name().unwrap_or(vault.as_os_str()).to_string_lossy();
                                    ui.add(egui::Label::new(RichText::new(name).strong()).truncate());
                                    let path = vault.display().to_string();
                                    ui.add(egui::Label::new(RichText::new(path).weak()).truncate());
                                });
                            });
                        });
                    }
                });
                ui.add_space(8.0);
                let label = if list.is_empty() { "Choose folder…" } else { "Add vault…" };
                if ui.add_enabled(self.picker.is_none(), egui::Button::new(label)).clicked() {
                    add = true;
                }
                if let Some(error) = &self.error {
                    ui.add_space(8.0);
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
            });
        });

        if add {
            self.error = None;
            self.pick_vault();
        }
        if let Some(vault) = open {
            self.error = None;
            if let Err(e) = self.open(&vault) {
                self.error = Some(e);
            }
        }
        if let Some(vault) = delete {
            let removed = self.vaults.remove(&vault).and_then(|()| self.vaults.save());
            self.error = removed.err().map(|e| e.to_string());
        }
    }
}

impl eframe::App for Root {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        if let Some(app) = &mut self.app {
            eframe::App::raw_input_hook(app, ctx, raw_input);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.poll_picker();
        match &mut self.app {
            Some(app) => {
                eframe::App::ui(app, ui, frame);
                if std::mem::take(&mut app.add_vault) {
                    self.pick_vault();
                }
            }
            None => self.selection_ui(ui),
        }
    }
}
