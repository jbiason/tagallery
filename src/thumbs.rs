// Tagallery: an image gallery that sorts pictures by tags.
// Copyright (C) 2026 Julio Biason
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Thumbnails, stored as `.tmb_{filename}` next to the original image and
//! encoded in the original's format when possible (JPEG stays JPEG, PNG keeps
//! transparency, …). Pure functions over paths so any UI can call them from
//! whatever background mechanism it prefers.

use std::fs;
use std::path::{Path, PathBuf};

use image::{DynamicImage, ImageFormat};

use crate::Result;

/// Longest side of a generated thumbnail, in pixels.
pub const THUMBNAIL_SIZE: u32 = 256;

/// `/dir/photo.jpg` → `/dir/.tmb_photo.jpg`
pub fn thumbnail_path(image: &Path) -> PathBuf {
    let name = image.file_name().unwrap_or_default().to_string_lossy();
    image.with_file_name(format!(".tmb_{name}"))
}

/// Returns the thumbnail for `image`, creating (or refreshing, if the
/// original is newer) its `.tmb_` file first.
///
/// If the thumbnail file can't be written (e.g. read-only directory) the
/// freshly generated thumbnail is still returned; the write error is reported
/// through `on_write_error`.
pub fn load_or_create(
    image: &Path,
    on_write_error: impl FnOnce(crate::Error),
) -> Result<DynamicImage> {
    let thumb_path = thumbnail_path(image);
    if is_fresh(&thumb_path, image) {
        // A corrupt thumbnail falls through to regeneration.
        if let Ok(thumb) = decode(&thumb_path) {
            return Ok(thumb);
        }
    }
    let thumb = generate(image)?;
    if let Err(e) = write(&thumb, &thumb_path, image) {
        on_write_error(e);
    }
    Ok(thumb)
}

/// Like [`load_or_create`] but never writes: uses the `.tmb_` file if it is
/// fresh, otherwise generates a thumbnail in memory only. For previewing
/// images that aren't in the library (yet).
pub fn load_or_generate(image: &Path) -> Result<DynamicImage> {
    let thumb_path = thumbnail_path(image);
    if is_fresh(&thumb_path, image)
        && let Ok(thumb) = decode(&thumb_path)
    {
        return Ok(thumb);
    }
    generate(image)
}

/// Creates/refreshes the `.tmb_` file for `image`.
pub fn create(image: &Path) -> Result<()> {
    let thumb_path = thumbnail_path(image);
    if !is_fresh(&thumb_path, image) {
        write(&generate(image)?, &thumb_path, image)?;
    }
    Ok(())
}

/// Writes `thumb` (as made by [`generate`]) as `image`'s `.tmb_` file.
pub fn save(thumb: &DynamicImage, image: &Path) -> Result<()> {
    write(thumb, &thumbnail_path(image), image)
}

/// Decodes `image` and scales it so its longest side is at most
/// [`THUMBNAIL_SIZE`] (smaller images are left as they are).
pub fn generate(image: &Path) -> Result<DynamicImage> {
    Ok(shrink(decode(image)?))
}

/// Scales `img` so its longest side is at most [`THUMBNAIL_SIZE`].
pub fn shrink(img: DynamicImage) -> DynamicImage {
    if img.width().max(img.height()) > THUMBNAIL_SIZE {
        img.thumbnail(THUMBNAIL_SIZE, THUMBNAIL_SIZE)
    } else {
        img
    }
}

fn decode(path: &Path) -> Result<DynamicImage> {
    // Format is guessed from content (files are often misnamed) and EXIF
    // orientation applied, so phone photos aren't sideways.
    crate::picture::decode_oriented(path)
}

fn write(thumb: &DynamicImage, thumb_path: &Path, original: &Path) -> Result<()> {
    let format = ImageFormat::from_path(original)
        .ok()
        .filter(ImageFormat::writing_enabled)
        .unwrap_or(ImageFormat::Png);
    // JPEG has no alpha channel.
    let thumb = match format {
        ImageFormat::Jpeg => &DynamicImage::ImageRgb8(thumb.to_rgb8()),
        _ => thumb,
    };
    // Write to a temporary name first so a crash never leaves a truncated
    // thumbnail behind.
    let tmp = thumb_path.with_extension("tmp");
    let result = thumb
        .save_with_format(&tmp, format)
        .map_err(Into::into)
        .and_then(|()| {
            fs::rename(&tmp, thumb_path)?;
            Ok(())
        });
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// True if the thumbnail exists and isn't older than the original.
fn is_fresh(thumb: &Path, original: &Path) -> bool {
    let modified = |p: &Path| fs::metadata(p).and_then(|m| m.modified()).ok();
    match (modified(thumb), modified(original)) {
        (Some(t), Some(o)) => t >= o,
        (Some(_), None) => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumbnail_path_is_hidden_sibling() {
        assert_eq!(
            thumbnail_path(Path::new("/a/b/cat.jpg")),
            Path::new("/a/b/.tmb_cat.jpg")
        );
    }

    #[test]
    fn creates_bounded_thumbnail_in_original_format() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wide.jpg");
        image::RgbImage::new(1000, 500).save(&path).unwrap();

        let thumb = load_or_create(&path, |e| panic!("{e}")).unwrap();
        assert_eq!(
            (thumb.width(), thumb.height()),
            (THUMBNAIL_SIZE, THUMBNAIL_SIZE / 2)
        );

        let file = fs::read(thumbnail_path(&path)).unwrap();
        assert_eq!(image::guess_format(&file).unwrap(), ImageFormat::Jpeg);
        assert!(!dir.path().join(".tmb_wide.tmp").exists());
    }

    #[test]
    fn keeps_transparency_for_png() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("alpha.png");
        image::RgbaImage::new(600, 600).save(&path).unwrap();
        create(&path).unwrap();
        let thumb = image::open(thumbnail_path(&path)).unwrap();
        assert!(thumb.color().has_alpha());
    }

    #[test]
    fn reuses_fresh_thumbnail() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.png");
        image::RgbaImage::new(400, 400).save(&path).unwrap();
        // A fake, newer "thumbnail" of a different size proves it is reused.
        image::RgbaImage::new(7, 7)
            .save(thumbnail_path(&path))
            .unwrap();
        let thumb = load_or_create(&path, |e| panic!("{e}")).unwrap();
        assert_eq!(thumb.width(), 7);
    }

    #[test]
    fn preview_does_not_write() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.png");
        image::RgbaImage::new(400, 400).save(&path).unwrap();
        assert_eq!(load_or_generate(&path).unwrap().width(), THUMBNAIL_SIZE);
        assert!(!thumbnail_path(&path).exists());
    }

    #[test]
    fn missing_file_is_an_error() {
        assert!(load_or_create(Path::new("/nonexistent/x.png"), |_| {}).is_err());
    }
}
