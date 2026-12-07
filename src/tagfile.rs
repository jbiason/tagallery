// Tagallery: an image gallery that sorts pictures by tags.
// Copyright (C) 2026 Julio Biason
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Tag sidecar files: `/dir/photo.jpg` → `/dir/.photo.jpg.tag`, one tag per line.
//! They let tags travel with the images, independently of the database.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::Result;

/// `/dir/photo.jpg` → `/dir/.photo.jpg.tag` (the full name, so `photo.jpg`
/// and `photo.png` don't share a tag file).
pub fn tag_file_path(image: &Path) -> PathBuf {
    let name = image.file_name().unwrap_or_default().to_string_lossy();
    image.with_file_name(format!(".{name}.tag"))
}

/// Reads the tags stored next to `image`. Returns `None` if there is no tag
/// file. Blank lines and surrounding whitespace are ignored; duplicates
/// (case-insensitive) are dropped.
pub fn read(image: &Path) -> Result<Option<Vec<String>>> {
    match fs::read_to_string(tag_file_path(image)) {
        Ok(content) => Ok(Some(parse(&content))),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Writes `tags` next to `image`, one per line.
pub fn write<S: AsRef<str>>(image: &Path, tags: &[S]) -> Result<()> {
    let mut content = String::new();
    for tag in tags {
        content.push_str(tag.as_ref());
        content.push('\n');
    }
    let path = tag_file_path(image);
    let tmp = path.with_extension("tag.tmp");
    fs::write(&tmp, content)?;
    fs::rename(&tmp, &path).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })?;
    Ok(())
}

fn parse(content: &str) -> Vec<String> {
    let mut tags: Vec<String> = Vec::new();
    for line in content.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if !tags.iter().any(|t| t.eq_ignore_ascii_case(line)) {
            tags.push(line.to_owned());
        }
    }
    tags
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_uses_full_file_name() {
        assert_eq!(
            tag_file_path(Path::new("/a/photo.final.jpg")),
            Path::new("/a/.photo.final.jpg.tag")
        );
    }

    #[test]
    fn roundtrip_and_missing() {
        let dir = tempfile::tempdir().unwrap();
        let img = dir.path().join("cat.png");
        assert_eq!(read(&img).unwrap(), None);
        write(&img, &["cat", "cute"]).unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join(".cat.png.tag")).unwrap(),
            "cat\ncute\n"
        );
        assert_eq!(read(&img).unwrap().unwrap(), ["cat", "cute"]);
    }

    #[test]
    fn parsing_is_lenient() {
        assert_eq!(parse("  cat \r\n\n\nCat\ndog"), ["cat", "dog"]);
    }
}
