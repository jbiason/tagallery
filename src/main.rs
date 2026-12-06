// Tagallery: an image gallery that sorts pictures by tags.
// Copyright (C) 2026 Julio Biason
// SPDX-License-Identifier: AGPL-3.0-or-later

mod ui;

use std::io::IsTerminal;
use std::path::PathBuf;

use anyhow::{Context, anyhow};
use clap::{Parser, Subcommand};
use tagallery::library::{Library, ScanCandidate};
use tagallery::vaults::{self, Vaults};

/// Tag-based image gallery.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// Library database file. A directory means `<dir>/tagallery.db`.
    /// Without it, the library is one of the vaults listed in
    /// `~/.config/tagallery/tagallery.toml` (asked for when there are
    /// several, or on the first run).
    #[arg(long, env = "TAGALLERY_DB", global = true)]
    db_path: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Find images in a directory that aren't in the library yet and ask for
    /// their tags (pre-filled from each image's `.tag` file, if any).
    Scan {
        directory: PathBuf,
        /// Also scan subdirectories.
        #[arg(short, long)]
        recursive: bool,
        /// Don't open the gallery: add only the images whose `.tag` file
        /// lists tags, and report the rest.
        #[arg(long)]
        no_gui: bool,
    },
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    let config = vaults::default_file()?;
    let known = Vaults::load(&config)?;
    let first_run = known.is_none();
    let vaults = known.unwrap_or_else(|| Vaults::new(&config));

    // An explicit --db-path wins; otherwise a lone vault opens directly.
    let db_path = match &cli.db_path {
        Some(path) => Some(path.clone()),
        None if vaults.list().len() == 1 => Some(vaults.list()[0].clone()),
        None => None,
    };
    let db_path = db_path.map(|p| std::path::absolute(vaults::db_file(&p))).transpose()?;

    let mut scan = None;
    if let Some(Command::Scan { directory, recursive, no_gui }) = cli.command {
        let directory = std::path::absolute(&directory)?;
        if no_gui {
            let Some(db_path) = db_path else {
                let why = if first_run { "no vault has been set up yet" } else { "there are several vaults" };
                return Err(anyhow!("{why}; choose the library with --db-path"));
            };
            let mut library = open_library(&db_path)?;
            let candidates = library
                .scan(&directory, recursive)
                .with_context(|| format!("scanning {}", directory.display()))?;
            add_pretagged(&mut library, candidates);
            return Ok(());
        }
        scan = Some((directory, recursive));
    }

    let opened = match db_path {
        Some(path) => Some((open_library(&path)?, path)),
        None => None,
    };

    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title(ui::APP_TITLE)
            .with_inner_size([1200.0, 800.0])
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
        Box::new(move |cc| Ok(Box::new(ui::Root::new(cc, vaults, opened, scan)?))),
    )
    .map_err(|e| anyhow!("{e}"))
}

fn open_library(db_path: &std::path::Path) -> anyhow::Result<Library> {
    Library::open(db_path).with_context(|| format!("opening {}", db_path.display()))
}

/// Headless import: tags must come from `.tag` files since nobody can be
/// asked; images without tags are skipped and listed.
fn add_pretagged(library: &mut Library, candidates: Vec<ScanCandidate>) {
    let (tagged, untagged): (Vec<_>, Vec<_>) =
        candidates.into_iter().partition(|c| c.tags.as_ref().is_some_and(|t| !t.is_empty()));
    let total = tagged.len();
    let mut added = 0;
    let show_progress = std::io::stderr().is_terminal();
    for (n, candidate) in tagged.into_iter().enumerate() {
        if show_progress {
            eprint!("\rAdding {}/{total}…", n + 1);
        }
        let tags = candidate.tags.unwrap_or_default();
        let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
        match library.add_image(&candidate.path, &tags) {
            Ok(_) => added += 1,
            Err(e) => eprintln!("\r{}: {e}", candidate.path.display()),
        }
    }
    eprintln!("\rAdded {added} image(s).");
    for warning in library.take_warnings() {
        eprintln!("warning: {warning}");
    }
    if !untagged.is_empty() {
        eprintln!("Skipped {} image(s) without tags (run without --no-gui to tag them):", untagged.len());
        for c in untagged {
            eprintln!("  {}", c.path.display());
        }
    }
}
