//! Image similarity: a perceptual hash ("difference hash", 64 bits) plus the
//! image's dimensions, together a [`Fingerprint`]. Two pictures whose hashes
//! differ in few bits look alike: the same image resized, re-encoded or
//! slightly edited.
//!
//! The hash is computed from the thumbnail (see [`crate::thumbs`]), which
//! is cheap to read and, at 9×8 pixels, loses nothing the hash would keep.

use std::path::Path;

use image::DynamicImage;
use image::imageops::FilterType;

use crate::{Result, thumbs};

/// Hashes at most this many bits apart count as similar (of 64).
pub const MAX_DISTANCE: u32 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fingerprint {
    pub hash: u64,
    /// Size of the image as shown (EXIF orientation applied).
    pub width: u32,
    pub height: u32,
}

/// The fingerprint of the image at `path`. Uses its `.tmb_` thumbnail if
/// it's fresh, otherwise generates one in memory (nothing is written).
pub fn fingerprint(path: &Path) -> Result<Fingerprint> {
    let (width, height) = dimensions(path)?;
    let hash = dhash(&thumbs::load_or_generate(path)?);
    Ok(Fingerprint { hash, width, height })
}

/// Number of differing bits: 0 for identical-looking images.
pub fn distance(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

/// Difference hash: the image shrunk to 9×8 grey pixels, one bit per pair of
/// horizontal neighbours (set when the left one is brighter).
pub fn dhash(image: &DynamicImage) -> u64 {
    let small = image.resize_exact(9, 8, FilterType::Triangle).into_luma8();
    let mut hash = 0u64;
    for y in 0..8 {
        for x in 0..8 {
            let left = small.get_pixel(x, y)[0];
            let right = small.get_pixel(x + 1, y)[0];
            hash = (hash << 1) | u64::from(left > right);
        }
    }
    hash
}

/// Width and height from the file's header, swapped for EXIF orientations
/// that rotate by 90°. The pixels aren't decoded.
fn dimensions(path: &Path) -> Result<(u32, u32)> {
    use image::ImageDecoder;
    let mut decoder = image::ImageReader::open(path)?.with_guessed_format()?.into_decoder()?;
    let (width, height) = decoder.dimensions();
    let rotated = matches!(
        decoder.orientation()?,
        image::metadata::Orientation::Rotate90
            | image::metadata::Orientation::Rotate270
            | image::metadata::Orientation::Rotate90FlipH
            | image::metadata::Orientation::Rotate270FlipH
    );
    Ok(if rotated { (height, width) } else { (width, height) })
}

#[cfg(test)]
mod tests {
    use image::{Rgb, RgbImage};

    use super::*;

    /// A horizontal gradient with a dark square, at any size.
    fn picture(width: u32, height: u32) -> RgbImage {
        RgbImage::from_fn(width, height, |x, y| {
            let shade = (x * 255 / width) as u8;
            if x < width / 3 && y < height / 2 { Rgb([10, 10, 10]) } else { Rgb([shade, shade / 2, 255 - shade]) }
        })
    }

    #[test]
    fn resized_copies_are_close_and_different_pictures_are_not() {
        let big = DynamicImage::ImageRgb8(picture(800, 600));
        let small = DynamicImage::ImageRgb8(picture(200, 150));
        let mirrored = DynamicImage::ImageRgb8(image::imageops::flip_horizontal(&picture(800, 600)));
        assert!(distance(dhash(&big), dhash(&small)) <= 2);
        assert!(distance(dhash(&big), dhash(&mirrored)) > MAX_DISTANCE);
    }

    #[test]
    fn fingerprint_reports_dimensions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p.jpg");
        picture(640, 480).save(&path).unwrap();
        let print = fingerprint(&path).unwrap();
        assert_eq!((print.width, print.height), (640, 480));
        assert!(!thumbs::thumbnail_path(&path).exists(), "nothing written");
    }
}
