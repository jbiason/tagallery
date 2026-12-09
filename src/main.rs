// Tagallery: an image gallery that sorts pictures by tags.
// Copyright (C) 2026 Julio Biason
// SPDX-License-Identifier: AGPL-3.0-or-later

mod ui;

use std::path::PathBuf;

use anyhow::{Context, anyhow};
use clap::Parser;
use tagallery::library::Library;
use tagallery::vaults::{self, Vaults};

/// Tag-based image gallery.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// Library database file. A directory means `<dir>/tagallery.db`.
    /// Without it, the library is one of the vaults listed in
    /// `~/.config/tagallery/tagallery.toml` (asked for when there are
    /// several, or on the first run).
    #[arg(long, env = "TAGALLERY_DB")]
    db_path: Option<PathBuf>,
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    let config = vaults::default_file()?;
    let vaults = Vaults::load(&config)?.unwrap_or_else(|| Vaults::new(&config));

    // An explicit --db-path wins; otherwise a lone vault opens directly.
    let db_path = match &cli.db_path {
        Some(path) => Some(path.clone()),
        None if vaults.list().len() == 1 => Some(vaults.list()[0].clone()),
        None => None,
    };
    let db_path = db_path
        .map(|p| std::path::absolute(vaults::db_file(&p)))
        .transpose()?;

    let opened = match db_path {
        Some(path) => Some((open_library(&path)?, path)),
        None => None,
    };

    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title(ui::APP_TITLE)
            .with_inner_size([1200.0, 800.0])
            .with_maximized(true)
            .with_app_id("tagallery")
            .with_icon(
                eframe::icon_data::from_png_bytes(include_bytes!("../assets/tagallery.png"))
                    .expect("embedded icon is a valid PNG"),
            ),
        ..Default::default()
    };
    eframe::run_native(
        "tagallery",
        options,
        Box::new(move |cc| Ok(Box::new(ui::Root::new(cc, vaults, opened)?))),
    )
    .map_err(|e| anyhow!("{e}"))
}

fn open_library(db_path: &std::path::Path) -> anyhow::Result<Library> {
    Library::open(db_path).with_context(|| format!("opening {}", db_path.display()))
}
