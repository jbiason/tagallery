//! Use the system's default fonts instead of egui's bundled ones.

use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;

use eframe::egui::{self, FontData, FontDefinitions, FontFamily};

type Blob = Arc<dyn AsRef<[u8]> + Send + Sync>;

/// Puts the system sans-serif and monospace fonts in front of egui's own
/// fonts. egui's fonts stay as fallbacks (for emoji and icons), and are used
/// alone if a system font can't be found or read.
pub fn install_system_fonts(ctx: &egui::Context) {
    let mut fallback_db = None;
    let mut fonts = FontDefinitions::default();
    let wanted = [
        ("sans-serif", fontdb::Family::SansSerif, FontFamily::Proportional, "system-sans"),
        ("monospace", fontdb::Family::Monospace, FontFamily::Monospace, "system-mono"),
    ];
    for (fc_name, db_family, egui_family, name) in wanted {
        let data = fontconfig_face(fc_name).or_else(|| {
            let db = fallback_db.get_or_insert_with(|| {
                let mut db = fontdb::Database::new();
                db.load_system_fonts();
                db
            });
            fontdb_face(db, db_family)
        });
        let Some(data) = data else { continue };
        fonts.font_data.insert(name.to_owned(), Arc::new(data));
        fonts.families.entry(egui_family).or_default().insert(0, name.to_owned());
    }
    ctx.set_fonts(fonts);
}

/// Asks fontconfig which font it would really use for `family`. fontdb can't
/// answer this: it reads the fontconfig aliases but ignores which of the
/// preferred fonts are installed, so it often names a missing font.
fn fontconfig_face(family: &str) -> Option<FontData> {
    let output = Command::new("fc-match").args(["-f", "%{file}\n%{index}\n", family]).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let mut lines = text.lines();
    let path = PathBuf::from(lines.next().filter(|p| !p.is_empty())?);
    let index = lines.next().and_then(|i| i.parse().ok()).unwrap_or(0);
    let bytes: Blob = Arc::new(std::fs::read(path).ok()?);
    Some(FontData::from_blob(bytes, index))
}

/// For systems without fontconfig (Windows, macOS).
fn fontdb_face(db: &fontdb::Database, family: fontdb::Family) -> Option<FontData> {
    let query = fontdb::Query { families: &[family], ..Default::default() };
    let (source, index) = db.face_source(db.query(&query)?)?;
    let bytes: Blob = match source {
        fontdb::Source::Binary(bytes) => bytes,
        fontdb::Source::File(path) | fontdb::Source::SharedFile(path, _) => {
            Arc::new(std::fs::read(path).ok()?)
        }
    };
    Some(FontData::from_blob(bytes, index))
}
