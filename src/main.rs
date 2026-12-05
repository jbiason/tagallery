mod ui;

use std::io::IsTerminal;
use std::path::PathBuf;

use anyhow::{Context, anyhow};
use clap::{Parser, Subcommand};
use tagallery::library::{Library, ScanCandidate};

const DEFAULT_DB_NAME: &str = "tagallery.db";

/// Tag-based image gallery.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// Library database file. A directory means `<dir>/tagallery.db`.
    #[arg(long, env = "TAGALLERY_DB", default_value = DEFAULT_DB_NAME, global = true)]
    db_path: PathBuf,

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

    let db_path = if cli.db_path.is_dir() { cli.db_path.join(DEFAULT_DB_NAME) } else { cli.db_path };
    let db_path = std::path::absolute(&db_path)?;
    let mut library =
        Library::open(&db_path).with_context(|| format!("opening {}", db_path.display()))?;

    let mut to_add = Vec::new();
    if let Some(Command::Scan { directory, recursive, no_gui }) = cli.command {
        let candidates = library
            .scan(&directory, recursive)
            .with_context(|| format!("scanning {}", directory.display()))?;
        if no_gui {
            add_pretagged(&mut library, candidates);
            return Ok(());
        }
        to_add = candidates;
    }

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
        Box::new(move |cc| Ok(Box::new(ui::App::new(cc, db_path, library, to_add)?))),
    )
    .map_err(|e| anyhow!("{e}"))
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
