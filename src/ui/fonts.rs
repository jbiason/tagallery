// Tagallery: an image gallery that sorts pictures by tags.
// Copyright (C) 2026 Julio Biason
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Use the desktop's fonts and font sizes instead of egui's bundled ones.
//!
//! On GNOME (and desktops sharing its settings) the interface and monospace
//! fonts come from `gsettings`; on KDE Plasma from `kdeglobals`. Elsewhere,
//! or when those can't be read, fontconfig's (or, without fontconfig,
//! fontdb's) default sans-serif and monospace fonts are used at egui's sizes.

use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;

use eframe::egui::{self, FontData, FontDefinitions, FontFamily, FontId, TextStyle};

type Blob = Arc<dyn AsRef<[u8]> + Send + Sync>;

/// egui's default body text size, which the fixed sizes used around the UI
/// are expressed against (see [`scaled`]).
const DEFAULT_BODY: f32 = 13.0;
/// Pixels per point at the standard 96 DPI.
const PX_PER_PT: f32 = 96.0 / 72.0;

/// A font as the desktop describes it.
#[derive(Debug, Clone, PartialEq)]
struct DesktopFont {
    family: String,
    /// fontconfig properties, such as `weight=bold` or `slant=italic`.
    properties: Vec<&'static str>,
    /// Size in egui points (logical pixels).
    size: f32,
}

/// Installs the desktop's fonts and scales egui's text styles to its size.
pub fn install_system_fonts(ctx: &egui::Context) {
    let (sans, mono) = desktop_fonts();

    let mut fallback_db = None;
    let mut fonts = FontDefinitions::default();
    let wanted = [
        (
            sans.as_ref(),
            "sans-serif",
            fontdb::Family::SansSerif,
            FontFamily::Proportional,
            "system-sans",
        ),
        (
            mono.as_ref(),
            "monospace",
            fontdb::Family::Monospace,
            FontFamily::Monospace,
            "system-mono",
        ),
    ];
    for (desktop, generic, db_family, egui_family, name) in wanted {
        let data = desktop
            .and_then(|font| fontconfig_face(&font.pattern()))
            .or_else(|| fontconfig_face(generic))
            .or_else(|| {
                let db = fallback_db.get_or_insert_with(|| {
                    let mut db = fontdb::Database::new();
                    db.load_system_fonts();
                    db
                });
                fontdb_face(db, db_family)
            });
        let Some(data) = data else { continue };
        fonts.font_data.insert(name.to_owned(), Arc::new(data));
        fonts
            .families
            .entry(egui_family)
            .or_default()
            .insert(0, name.to_owned());
    }
    ctx.set_fonts(fonts);

    let body = sans.as_ref().map(|f| f.size);
    let mono = mono.as_ref().map(|f| f.size);
    if body.is_some() || mono.is_some() {
        ctx.all_styles_mut(|style| apply_sizes(&mut style.text_styles, body, mono));
    }
}

/// A proportional font of `size` as it would be at egui's default body size,
/// scaled to the body size actually in use. For text drawn directly with
/// the painter, so it follows the desktop's font size too.
pub fn scaled(ui: &egui::Ui, size: f32) -> FontId {
    let body = TextStyle::Body.resolve(ui.style()).size;
    FontId::proportional(size * body / DEFAULT_BODY)
}

/// Scales egui's default text styles so Body is `body` (Small, Button and
/// Heading keep their proportions to it) and Monospace is `mono`.
fn apply_sizes(
    styles: &mut std::collections::BTreeMap<TextStyle, FontId>,
    body: Option<f32>,
    mono: Option<f32>,
) {
    let defaults = egui::style::default_text_styles();
    let scale = body.map_or(1.0, |b| b / DEFAULT_BODY);
    for (style, font) in styles.iter_mut() {
        let Some(default) = defaults.get(style) else {
            continue;
        };
        font.size = match style {
            TextStyle::Monospace => mono.unwrap_or(default.size * scale),
            _ => default.size * scale,
        };
    }
}

impl DesktopFont {
    /// A fontconfig pattern, e.g. `Noto Sans:weight=bold`.
    fn pattern(&self) -> String {
        let mut pattern = String::new();
        for c in self.family.chars() {
            if matches!(c, '-' | ':' | ',' | '\\') {
                pattern.push('\\');
            }
            pattern.push(c);
        }
        for property in &self.properties {
            pattern.push(':');
            pattern.push_str(property);
        }
        pattern
    }
}

// ------------------------------------------------------------ desktops

/// The desktop's interface and monospace fonts, if it's one we know.
fn desktop_fonts() -> (Option<DesktopFont>, Option<DesktopFont>) {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .to_lowercase();
    let is = |name: &str| desktop.split(':').any(|d| d == name);
    if is("kde") {
        kde_fonts()
    } else if is("gnome") || is("unity") || is("budgie") || is("pantheon") {
        gnome_fonts()
    } else {
        (None, None)
    }
}

fn gnome_fonts() -> (Option<DesktopFont>, Option<DesktopFont>) {
    let scaling = gsetting("text-scaling-factor")
        .and_then(|s| s.parse::<f32>().ok())
        .filter(|s| *s > 0.0);
    let font = |key| {
        let mut font = parse_pango(&gsetting(key)?)?;
        font.size *= scaling.unwrap_or(1.0);
        Some(font)
    };
    (font("font-name"), font("monospace-font-name"))
}

/// Reads a key of `org.gnome.desktop.interface`, without GVariant quotes.
fn gsetting(key: &str) -> Option<String> {
    let output = Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", key])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let value = String::from_utf8(output.stdout).ok()?;
    Some(value.trim().trim_matches('\'').to_owned())
}

fn kde_fonts() -> (Option<DesktopFont>, Option<DesktopFont>) {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".config")));
    let Some(config) = config else {
        return (None, None);
    };
    let read = |file: &str| std::fs::read_to_string(config.join(file)).unwrap_or_default();

    let globals = read("kdeglobals");
    let dpi = ini_value(&read("kcmfonts"), "General", "forceFontDPI")
        .and_then(|v| v.parse::<f32>().ok())
        .filter(|dpi| *dpi > 0.0);
    // Plasma's defaults, used when the user never changed them.
    let font = |key, default| {
        let value = ini_value(&globals, "General", key).unwrap_or(default);
        parse_qt_font(value, dpi)
    };
    (font("font", "Noto Sans,10"), font("fixed", "Hack,10"))
}

/// The value of `key` in `[section]` of an INI-style file.
fn ini_value<'a>(text: &'a str, section: &str, key: &str) -> Option<&'a str> {
    let mut in_section = false;
    for line in text.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            in_section = name == section;
        } else if in_section
            && let Some((k, v)) = line.split_once('=')
            && k.trim() == key
        {
            return Some(v.trim());
        }
    }
    None
}

// ------------------------------------------------------------- parsing

/// Parses a Pango font description such as `Cantarell Bold Italic 11` or
/// `Adwaita Sans 14px`: family, optional style words, size in points (or
/// pixels with `px`).
fn parse_pango(description: &str) -> Option<DesktopFont> {
    let mut words: Vec<&str> = description.split_whitespace().collect();
    let last = words.pop()?;
    let size = match last.strip_suffix("px") {
        Some(px) => px.parse::<f32>().ok()?,
        None => last.parse::<f32>().ok()? * PX_PER_PT,
    };
    let mut properties = Vec::new();
    while let Some(word) = words.last() {
        match pango_style(word) {
            Some(Some(property)) => properties.push(property),
            Some(None) => {}
            None => break,
        }
        words.pop();
    }
    if words.is_empty() || size <= 0.0 {
        return None;
    }
    properties.reverse();
    Some(DesktopFont {
        family: words.join(" "),
        properties,
        size,
    })
}

/// `None` if `word` isn't a Pango style word; `Some(None)` for style words
/// with no fontconfig equivalent we use (widths, "Normal").
fn pango_style(word: &str) -> Option<Option<&'static str>> {
    let property = match word.to_lowercase().as_str() {
        "thin" | "hairline" => "weight=thin",
        "ultra-light" | "extra-light" => "weight=extralight",
        "light" => "weight=light",
        "semi-light" | "demi-light" => "weight=demilight",
        "book" => "weight=book",
        "medium" => "weight=medium",
        "semi-bold" | "demi-bold" => "weight=demibold",
        "bold" => "weight=bold",
        "ultra-bold" | "extra-bold" => "weight=extrabold",
        "heavy" | "black" | "ultra-heavy" | "ultra-black" => "weight=black",
        "italic" => "slant=italic",
        "oblique" => "slant=oblique",
        "normal" | "roman" | "regular" | "small-caps" | "ultra-condensed" | "extra-condensed"
        | "condensed" | "semi-condensed" | "semi-expanded" | "expanded" | "extra-expanded"
        | "ultra-expanded" => {
            return Some(None);
        }
        _ => return None,
    };
    Some(Some(property))
}

/// Parses a Qt font string as stored in `kdeglobals`:
/// `family,pointSize,pixelSize,styleHint,weight,italic,...`. Only the
/// family and point (or pixel) size are required. `dpi` overrides the
/// standard 96 for point sizes.
fn parse_qt_font(value: &str, dpi: Option<f32>) -> Option<DesktopFont> {
    let fields: Vec<&str> = value.split(',').map(str::trim).collect();
    let family = fields.first().filter(|f| !f.is_empty())?.to_string();
    let number = |n: usize| fields.get(n).and_then(|f| f.parse::<f32>().ok());
    let size = match (number(1), number(2)) {
        (Some(pt), _) if pt > 0.0 => pt * dpi.map_or(PX_PER_PT, |dpi| dpi / 72.0),
        (_, Some(px)) if px > 0.0 => px,
        _ => return None,
    };
    let mut properties = Vec::new();
    if let Some(weight) = number(4) {
        // Qt 5 weights run 0–99 (50 normal, 75 bold); Qt 6 uses 100–900.
        let weight = if weight < 100.0 {
            qt5_weight(weight)
        } else {
            weight
        };
        properties.extend(match weight as u32 {
            0..=149 => Some("weight=thin"),
            150..=249 => Some("weight=extralight"),
            250..=349 => Some("weight=light"),
            350..=449 => None,
            450..=549 => Some("weight=medium"),
            550..=649 => Some("weight=demibold"),
            650..=749 => Some("weight=bold"),
            750..=849 => Some("weight=extrabold"),
            _ => Some("weight=black"),
        });
    }
    if number(5).is_some_and(|italic| italic != 0.0) {
        properties.push("slant=italic");
    }
    Some(DesktopFont {
        family,
        properties,
        size,
    })
}

/// Maps a Qt 5 weight (0–99) to the CSS-like 100–900 scale.
fn qt5_weight(weight: f32) -> f32 {
    match weight as u32 {
        0..=12 => 100.0,
        13..=18 => 200.0,
        19..=31 => 300.0,
        32..=56 => 400.0,
        57..=62 => 500.0,
        63..=68 => 600.0,
        69..=78 => 700.0,
        79..=84 => 800.0,
        _ => 900.0,
    }
}

// --------------------------------------------------------------- files

/// Asks fontconfig which font file it would really use for `pattern`.
/// fontdb can't answer this: it reads the fontconfig aliases but ignores
/// which of the preferred fonts are installed, so it often names a missing
/// font.
fn fontconfig_face(pattern: &str) -> Option<FontData> {
    let output = Command::new("fc-match")
        .args(["-f", "%{file}\n%{index}\n", pattern])
        .output()
        .ok()?;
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
    let query = fontdb::Query {
        families: &[family],
        ..Default::default()
    };
    let (source, index) = db.face_source(db.query(&query)?)?;
    let bytes: Blob = match source {
        fontdb::Source::Binary(bytes) => bytes,
        fontdb::Source::File(path) | fontdb::Source::SharedFile(path, _) => {
            Arc::new(std::fs::read(path).ok()?)
        }
    };
    Some(FontData::from_blob(bytes, index))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn font(family: &str, properties: &[&'static str], size: f32) -> DesktopFont {
        DesktopFont {
            family: family.into(),
            properties: properties.to_vec(),
            size,
        }
    }

    #[test]
    fn pango_descriptions() {
        assert_eq!(
            parse_pango("Adwaita Sans 11"),
            Some(font("Adwaita Sans", &[], 11.0 * PX_PER_PT))
        );
        assert_eq!(
            parse_pango("Cantarell Bold Italic 12"),
            Some(font("Cantarell", &["weight=bold", "slant=italic"], 16.0))
        );
        assert_eq!(
            parse_pango("DejaVu Sans Condensed 15px"),
            Some(font("DejaVu Sans", &[], 15.0))
        );
        assert_eq!(parse_pango("Adwaita Sans"), None);
        assert_eq!(parse_pango("Bold 11"), None);
        assert_eq!(parse_pango(""), None);
    }

    #[test]
    fn qt_font_strings() {
        // Qt 6, as written by Plasma 6.
        assert_eq!(
            parse_qt_font("Noto Sans,10,-1,5,400,0,0,0,0,0,0,0,0,0,0,1", None),
            Some(font("Noto Sans", &[], 10.0 * PX_PER_PT))
        );
        // Qt 5: 75 is bold; italic set.
        assert_eq!(
            parse_qt_font("Hack,9,-1,5,75,1,0,0,0,0", None),
            Some(font("Hack", &["weight=bold", "slant=italic"], 12.0))
        );
        // Pixel size only, and a forced DPI for point sizes.
        assert_eq!(
            parse_qt_font("Inter,-1,14,5,400", None),
            Some(font("Inter", &[], 14.0))
        );
        assert_eq!(
            parse_qt_font("Inter,9", Some(144.0)),
            Some(font("Inter", &[], 18.0))
        );
        assert_eq!(parse_qt_font("Inter", None), None);
    }

    #[test]
    fn ini_lookup() {
        let text = "[General]\nfont=A,10\n\n[WM]\nfont=B,9\n";
        assert_eq!(ini_value(text, "General", "font"), Some("A,10"));
        assert_eq!(ini_value(text, "WM", "font"), Some("B,9"));
        assert_eq!(ini_value(text, "General", "fixed"), None);
    }

    #[test]
    fn patterns_escape_special_characters() {
        assert_eq!(
            font("Foo-Bar", &["weight=bold"], 1.0).pattern(),
            "Foo\\-Bar:weight=bold"
        );
    }

    #[test]
    fn sizes_scale_from_egui_defaults() {
        let mut styles = egui::style::default_text_styles();
        apply_sizes(&mut styles, Some(DEFAULT_BODY * 2.0), Some(20.0));
        assert_eq!(styles[&TextStyle::Body].size, DEFAULT_BODY * 2.0);
        assert_eq!(styles[&TextStyle::Heading].size, 36.0);
        assert_eq!(styles[&TextStyle::Monospace].size, 20.0);
    }
}
