// Tagallery: an image gallery that sorts pictures by tags.
// Copyright (C) 2026 Julio Biason
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Image similarity: perceptual hashes ("difference hash", 64 bits each)
//! plus the image's dimensions, together a [`Fingerprint`]. Two pictures
//! whose hashes differ in few bits look alike: the same image resized,
//! re-encoded, slightly edited or cropped a little differently.
//!
//! Each hash covers the centre of the picture only (a square of
//! [`CENTER_SHARE`] of the shorter side), so copies cropped or framed
//! differently at the edges still match. Still images get one hash, from
//! their thumbnail (see [`crate::thumbs`]). Animations get one per frame for
//! up to [`MAX_HASHES`] frames spread across them, so copies starting at
//! different moments of the same clip match too; two images are as close as
//! their closest pair of hashes.

use std::path::Path;

use image::DynamicImage;
use image::imageops::FilterType;

use crate::{Result, picture, thumbs};

/// Hashes at most this many bits apart count as similar (of 64).
pub const MAX_DISTANCE: u32 = 10;
/// Most hashes kept for an animation.
pub const MAX_HASHES: usize = 8;
/// Side of the hashed centre square, as a share of the shorter side.
const CENTER_SHARE: f32 = 0.8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fingerprint {
    /// One hash for a still image, one per sampled frame for animations.
    /// Never empty.
    pub hashes: Vec<u64>,
    /// Size of the image as shown (EXIF orientation applied).
    pub width: u32,
    pub height: u32,
}

impl Fingerprint {
    /// Bits differing between the closest pair of hashes: 0 for
    /// identical-looking images.
    pub fn distance(&self, other: &Fingerprint) -> u32 {
        self.hashes
            .iter()
            .flat_map(|a| other.hashes.iter().map(move |b| (a ^ b).count_ones()))
            .min()
            .unwrap_or(u64::BITS)
    }

    /// The hashes as stored: 8 little-endian bytes each.
    pub fn hashes_to_bytes(&self) -> Vec<u8> {
        self.hashes.iter().flat_map(|h| h.to_le_bytes()).collect()
    }

    /// The reverse of [`Fingerprint::hashes_to_bytes`].
    pub fn hashes_from_bytes(bytes: &[u8]) -> Vec<u64> {
        bytes
            .as_chunks::<8>()
            .0
            .iter()
            .map(|c| u64::from_le_bytes(*c))
            .collect()
    }
}

/// The fingerprint of the image at `path`. Stills use the `.tmb_` thumbnail
/// if it's fresh, otherwise one generated in memory (nothing is written);
/// animations are decoded frame by frame.
pub fn fingerprint(path: &Path) -> Result<Fingerprint> {
    build(path, || Ok(hash(&thumbs::load_or_generate(path)?)))
}

/// Like [`fingerprint`], with `path`'s thumbnail already at hand (as made
/// by [`thumbs::generate`]), so a still image isn't decoded again.
pub fn fingerprint_with_thumbnail(path: &Path, thumbnail: &DynamicImage) -> Result<Fingerprint> {
    build(path, || Ok(hash(thumbnail)))
}

/// Animations get one hash per sampled frame; anything else the hash of
/// its thumbnail, from `still`.
fn build(path: &Path, still: impl FnOnce() -> Result<u64>) -> Result<Fingerprint> {
    let (width, height) = picture::dimensions(path)?;
    let mut hashes = animation_hashes(path)?;
    if hashes.len() < 2 {
        hashes = vec![still()?];
    }
    Ok(Fingerprint {
        hashes,
        width,
        height,
    })
}

/// Plain-words closeness for a [`Fingerprint::distance`].
pub fn closeness(distance: u32) -> &'static str {
    match distance {
        0 => "identical",
        1..=4 => "nearly identical",
        _ => "similar",
    }
}

/// How `other` compares in size (pixels) to `this`: "larger", "smaller" or
/// "same size".
pub fn size_comparison(this: &Fingerprint, other: &Fingerprint) -> &'static str {
    let pixels = |p: &Fingerprint| u64::from(p.width) * u64::from(p.height);
    match pixels(other).cmp(&pixels(this)) {
        std::cmp::Ordering::Greater => "larger",
        std::cmp::Ordering::Less => "smaller",
        std::cmp::Ordering::Equal => "same size",
    }
}

/// One hash per frame for up to [`MAX_HASHES`] frames, evenly spread (empty
/// for still images). Blank frames are left out: every black frame hashes
/// the same, so any two animations with one (a fade from or to black)
/// would look identical.
fn animation_hashes(path: &Path) -> Result<Vec<u64>> {
    let Some(frames) = picture::frames(path)? else {
        return Ok(Vec::new());
    };
    // Every frame is decoded anyway (each builds on the previous one), and
    // a hash is cheap next to that; only the hashes are kept.
    let mut all = Vec::new();
    for frame in frames {
        let frame = thumbs::shrink(DynamicImage::ImageRgba8(frame?.into_buffer()));
        if !thumbs::is_blank(&frame) {
            all.push(hash(&frame));
        }
    }
    if all.len() <= MAX_HASHES {
        return Ok(all);
    }
    Ok((0..MAX_HASHES)
        .map(|i| all[i * all.len() / MAX_HASHES])
        .collect())
}

/// The difference hash of the centre square of `image` (see
/// [`CENTER_SHARE`]).
pub fn hash(image: &DynamicImage) -> u64 {
    let side = ((image.width().min(image.height()) as f32 * CENTER_SHARE) as u32).max(1);
    let x = (image.width() - side.min(image.width())) / 2;
    let y = (image.height() - side.min(image.height())) / 2;
    dhash(&image.crop_imm(x, y, side, side))
}

/// Difference hash: the image shrunk to 9×8 grey pixels, one bit per pair of
/// horizontal neighbours (set when the left one is brighter).
fn dhash(image: &DynamicImage) -> u64 {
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

#[cfg(test)]
mod tests {
    use image::{Rgb, RgbImage};

    use super::*;

    #[test]
    fn a_given_thumbnail_gives_the_same_fingerprint() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("still.png");
        RgbImage::from_fn(640, 480, |x, y| Rgb([(x % 256) as u8, (y % 256) as u8, 90]))
            .save(&path)
            .unwrap();
        let thumbnail = thumbs::generate(&path).unwrap();
        assert_eq!(
            fingerprint_with_thumbnail(&path, &thumbnail).unwrap(),
            fingerprint(&path).unwrap()
        );
    }

    /// A horizontal gradient with a dark square, at any size.
    fn picture(width: u32, height: u32) -> RgbImage {
        RgbImage::from_fn(width, height, |x, y| {
            let shade = (x * 255 / width) as u8;
            if x < width / 3 && y < height / 2 {
                Rgb([10, 10, 10])
            } else {
                Rgb([shade, shade / 2, 255 - shade])
            }
        })
    }

    fn still(hash: u64) -> Fingerprint {
        Fingerprint {
            hashes: vec![hash],
            width: 1,
            height: 1,
        }
    }

    #[test]
    fn resized_and_cropped_copies_are_close_and_different_pictures_are_not() {
        let original = picture(800, 600);
        let big = still(hash(&DynamicImage::ImageRgb8(original.clone())));
        let small = still(hash(&DynamicImage::ImageRgb8(picture(200, 150))));
        // A wider frame of the same picture: 40 more pixels on the left.
        let mut wider = RgbImage::from_pixel(840, 600, Rgb([30, 30, 30]));
        image::imageops::replace(&mut wider, &original, 40, 0);
        let wider = still(hash(&DynamicImage::ImageRgb8(wider)));
        let mirrored = still(hash(&DynamicImage::ImageRgb8(
            image::imageops::flip_horizontal(&original),
        )));
        assert!(big.distance(&small) <= 2);
        assert!(
            big.distance(&wider) <= MAX_DISTANCE,
            "{}",
            big.distance(&wider)
        );
        assert!(big.distance(&mirrored) > MAX_DISTANCE);
    }

    #[test]
    fn closest_pair_of_hashes_counts() {
        let a = Fingerprint {
            hashes: vec![u64::MAX, 0b1],
            width: 1,
            height: 1,
        };
        let b = Fingerprint {
            hashes: vec![0, 0xff00],
            width: 1,
            height: 1,
        };
        assert_eq!(a.distance(&b), 1);
        assert_eq!(
            Fingerprint::hashes_from_bytes(&a.hashes_to_bytes()),
            a.hashes
        );
    }

    #[test]
    fn animations_starting_at_different_frames_match() {
        use image::codecs::gif::GifEncoder;
        use image::{Delay, Frame, Rgba, RgbaImage};
        let dir = tempfile::tempdir().unwrap();
        let scenes: Vec<RgbaImage> = (0..4u32)
            .map(|n| {
                RgbaImage::from_fn(120, 90, |x, y| {
                    let v = ((x * (n + 1) * 7 + y * (4 - n) * 5) % 256) as u8;
                    Rgba([v, v, v, 255])
                })
            })
            .collect();
        let write = |name: &str, order: &[usize]| {
            let path = dir.path().join(name);
            let mut encoder = GifEncoder::new(std::fs::File::create(&path).unwrap());
            for &i in order {
                let frame =
                    Frame::from_parts(scenes[i].clone(), 0, 0, Delay::from_numer_denom_ms(100, 1));
                encoder.encode_frame(frame).unwrap();
            }
            drop(encoder);
            fingerprint(&path).unwrap()
        };
        let a = write("a.gif", &[0, 1, 2]);
        let b = write("b.gif", &[2, 3]);
        assert_eq!(a.hashes.len(), 3);
        assert_ne!(a.hashes[0], b.hashes[0]);
        assert_eq!(a.distance(&b), 0);
    }

    #[test]
    fn animations_sharing_only_a_black_frame_dont_match() {
        use image::codecs::gif::GifEncoder;
        use image::{Delay, Frame, Rgba, RgbaImage};
        let dir = tempfile::tempdir().unwrap();
        let black = RgbaImage::from_pixel(120, 90, Rgba([0, 0, 0, 255]));
        let stripes = |n: u32| {
            RgbaImage::from_fn(120, 90, move |x, y| {
                let v = if (x / n + y / (n + 3)).is_multiple_of(2) {
                    30
                } else {
                    220
                };
                Rgba([v, v, v, 255])
            })
        };
        let write = |name: &str, frames: &[&RgbaImage]| {
            let path = dir.path().join(name);
            let mut encoder = GifEncoder::new(std::fs::File::create(&path).unwrap());
            for &f in frames {
                let frame = Frame::from_parts(f.clone(), 0, 0, Delay::from_numer_denom_ms(100, 1));
                encoder.encode_frame(frame).unwrap();
            }
            drop(encoder);
            fingerprint(&path).unwrap()
        };
        let (s1, s2, s3, s4) = (stripes(3), stripes(11), stripes(5), stripes(17));
        let a = write("a.gif", &[&black, &s1, &s2]);
        let b = write("b.gif", &[&black, &s3, &s4]);
        assert_eq!(a.hashes.len(), 2, "the black frame isn't hashed");
        assert!(a.distance(&b) > MAX_DISTANCE);
    }

    #[test]
    fn fingerprint_reports_dimensions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p.jpg");
        picture(640, 480).save(&path).unwrap();
        let print = fingerprint(&path).unwrap();
        assert_eq!((print.width, print.height), (640, 480));
        assert_eq!(print.hashes.len(), 1);
        assert!(!thumbs::thumbnail_path(&path).exists(), "nothing written");
    }
}
