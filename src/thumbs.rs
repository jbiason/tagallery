// Tagallery: an image gallery that sorts pictures by tags.
// Copyright (C) 2026 Julio Biason
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Thumbnails, stored as `.tmb_{filename}` next to the original image and
//! encoded in the original's format when possible (JPEG stays JPEG, PNG keeps
//! transparency, …). Pure functions over paths so any UI can call them from
//! whatever background mechanism it prefers.
//!
//! An animation's thumbnail is its first frame that isn't blank: many open
//! on a black frame or fade in from black, and their first frame would make
//! the thumbnail a black box.

use std::fs;
use std::path::{Path, PathBuf};

use image::{DynamicImage, Frames, ImageFormat};

use crate::{Result, picture};

/// Longest side of a generated thumbnail, in pixels.
pub const THUMBNAIL_SIZE: u32 = 256;

/// Frames with less [`detail`] than this look like a flat colour (a black
/// frame, the start of a fade-in).
const BLANK_DETAIL: f64 = 8.0;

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
/// [`THUMBNAIL_SIZE`] (smaller images are left as they are). Animations
/// give their first frame that isn't blank.
pub fn generate(image: &Path) -> Result<DynamicImage> {
    if let Some(frames) = picture::frames(image)?
        && let Some(thumb) = animation_thumbnail(frames)
    {
        return Ok(thumb);
    }
    Ok(shrink(decode(image)?))
}

/// The first frame that isn't blank, shrunk; if all are, the one with the
/// most detail. Frames are decoded only up to the one picked. `None` if not
/// even the first frame decodes.
fn animation_thumbnail(frames: Frames) -> Option<DynamicImage> {
    let mut best: Option<(f64, DynamicImage)> = None;
    // A broken frame ends the animation: what came before is still usable.
    for frame in frames.map_while(std::result::Result::ok) {
        let thumb = shrink(DynamicImage::ImageRgba8(frame.into_buffer()));
        let detail = detail(&thumb);
        if detail >= BLANK_DETAIL {
            return Some(thumb);
        }
        if best.as_ref().is_none_or(|(most, _)| detail > *most) {
            best = Some((detail, thumb));
        }
    }
    best.map(|(_, thumb)| thumb)
}

/// How much `image` varies: the standard deviation of its brightness
/// (0 for a flat colour, up to 127.5). Meant for thumbnail-sized images.
pub fn detail(image: &DynamicImage) -> f64 {
    let luma = image.to_luma8();
    let n = luma.len().max(1) as f64;
    let mean = luma.iter().map(|&v| f64::from(v)).sum::<f64>() / n;
    let variance = luma
        .iter()
        .map(|&v| (f64::from(v) - mean).powi(2))
        .sum::<f64>()
        / n;
    variance.sqrt()
}

/// True if `image` looks like a flat colour; see [`detail`].
pub fn is_blank(image: &DynamicImage) -> bool {
    detail(image) < BLANK_DETAIL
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
    fn animation_thumbnail_skips_blank_frames() {
        use image::codecs::gif::GifEncoder;
        use image::{Delay, Frame, Rgba, RgbaImage};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fade.gif");
        let shade = |v: u8| {
            RgbaImage::from_fn(300, 100, move |x, _| {
                let v = if x < 150 { v } else { v / 4 };
                Rgba([v, v, v, 255])
            })
        };
        let mut encoder = GifEncoder::new(fs::File::create(&path).unwrap());
        for v in [0, 2, 200, 255] {
            let frame = Frame::from_parts(shade(v), 0, 0, Delay::from_numer_denom_ms(100, 1));
            encoder.encode_frame(frame).unwrap();
        }
        drop(encoder);

        let thumb = generate(&path).unwrap().to_luma8();
        assert_eq!((thumb.width(), thumb.height()), (THUMBNAIL_SIZE, 85));
        // The third frame, not the black first one.
        let left = thumb.get_pixel(10, 40)[0];
        assert!((190..=210).contains(&left), "{left}");
    }

    #[test]
    fn all_blank_animation_still_has_a_thumbnail() {
        use image::codecs::gif::GifEncoder;
        use image::{Delay, Frame, Rgba, RgbaImage};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("black.gif");
        let mut encoder = GifEncoder::new(fs::File::create(&path).unwrap());
        for _ in 0..2 {
            let black = RgbaImage::from_pixel(40, 30, Rgba([0, 0, 0, 255]));
            let frame = Frame::from_parts(black, 0, 0, Delay::from_numer_denom_ms(100, 1));
            encoder.encode_frame(frame).unwrap();
        }
        drop(encoder);
        assert_eq!(generate(&path).unwrap().width(), 40);
    }

    #[test]
    fn missing_file_is_an_error() {
        assert!(load_or_create(Path::new("/nonexistent/x.png"), |_| {}).is_err());
    }
}
