// Tagallery: an image gallery that sorts pictures by tags.
// Copyright (C) 2026 Julio Biason
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Full-size image loading for the viewer: still images become a single
//! frame, animated GIF/WebP a list of frames with their delays. EXIF
//! orientation is applied and images are scaled down to fit `max_side`
//! (e.g. the GPU's texture size limit).

use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::time::Duration;

use image::codecs::gif::GifDecoder;
use image::codecs::webp::WebPDecoder;
use image::imageops::FilterType;
use image::{AnimationDecoder, DynamicImage, Frames, ImageDecoder, ImageFormat, RgbaImage};

use crate::Result;

/// Browsers treat tiny GIF delays as this, since many files rely on it.
const MIN_FRAME_DELAY: Duration = Duration::from_millis(20);
const DEFAULT_FRAME_DELAY: Duration = Duration::from_millis(100);

pub struct Frame {
    pub image: RgbaImage,
    pub delay: Duration,
}

pub struct Picture {
    /// One frame for still images.
    pub frames: Vec<Frame>,
}

impl Picture {
    pub fn is_animated(&self) -> bool {
        self.frames.len() > 1
    }
}

pub fn load(path: &Path, max_side: u32) -> Result<Picture> {
    let reader = image::ImageReader::open(path)?.with_guessed_format()?;
    let frames = match reader.format() {
        Some(ImageFormat::Gif) => animation(GifDecoder::new(BufReader::new(File::open(path)?))?)?,
        Some(ImageFormat::WebP) => {
            let decoder = WebPDecoder::new(BufReader::new(File::open(path)?))?;
            if decoder.has_animation() { animation(decoder)? } else { Vec::new() }
        }
        _ => Vec::new(),
    };
    let frames = if frames.len() > 1 {
        frames
    } else {
        vec![Frame { image: decode_oriented(path)?.into_rgba8(), delay: Duration::ZERO }]
    };
    Ok(Picture { frames: frames.into_iter().map(|f| fit(f, max_side)).collect() })
}

/// The frames of a GIF or animated WebP, decoded one at a time as they're
/// read; `None` for other images.
pub fn frames(path: &Path) -> Result<Option<Frames<'static>>> {
    let reader = image::ImageReader::open(path)?.with_guessed_format()?;
    Ok(match reader.format() {
        Some(ImageFormat::Gif) => Some(GifDecoder::new(BufReader::new(File::open(path)?))?.into_frames()),
        Some(ImageFormat::WebP) => {
            let decoder = WebPDecoder::new(BufReader::new(File::open(path)?))?;
            decoder.has_animation().then(|| decoder.into_frames())
        }
        _ => None,
    })
}

/// Decodes a still image with its EXIF orientation applied.
pub fn decode_oriented(path: &Path) -> Result<DynamicImage> {
    let mut decoder = image::ImageReader::open(path)?.with_guessed_format()?.into_decoder()?;
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    Ok(image)
}

fn animation<'a>(decoder: impl AnimationDecoder<'a>) -> Result<Vec<Frame>> {
    Ok(decoder
        .into_frames()
        .collect_frames()?
        .into_iter()
        .map(|f| {
            let (num, den) = f.delay().numer_denom_ms();
            let delay = Duration::from_secs_f64(f64::from(num) / f64::from(den.max(1)) / 1000.0);
            let delay = if delay < MIN_FRAME_DELAY { DEFAULT_FRAME_DELAY } else { delay };
            Frame { image: f.into_buffer(), delay }
        })
        .collect())
}

fn fit(frame: Frame, max_side: u32) -> Frame {
    let (w, h) = frame.image.dimensions();
    if w.max(h) <= max_side {
        return frame;
    }
    let scale = f64::from(max_side) / f64::from(w.max(h));
    let (nw, nh) = (((f64::from(w) * scale) as u32).max(1), ((f64::from(h) * scale) as u32).max(1));
    Frame { image: image::imageops::resize(&frame.image, nw, nh, FilterType::CatmullRom), ..frame }
}

#[cfg(test)]
mod tests {
    use image::codecs::gif::GifEncoder;
    use image::{Delay, Rgba};

    use super::*;

    #[test]
    fn still_image_is_one_frame_and_fits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.png");
        RgbaImage::new(2000, 1000).save(&path).unwrap();
        let pic = load(&path, 500).unwrap();
        assert!(!pic.is_animated());
        assert_eq!(pic.frames[0].image.dimensions(), (500, 250));
    }

    #[test]
    fn gif_animation_keeps_frames_and_delays() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("anim.gif");
        {
            let mut enc = GifEncoder::new(File::create(&path).unwrap());
            for (color, ms) in [(255, 50), (0, 0)] {
                let img = RgbaImage::from_pixel(10, 10, Rgba([color, 0, 0, 255]));
                enc.encode_frame(image::Frame::from_parts(img, 0, 0, Delay::from_numer_denom_ms(ms, 1)))
                    .unwrap();
            }
        }
        let pic = load(&path, 4096).unwrap();
        assert!(pic.is_animated());
        let delays: Vec<_> = pic.frames.iter().map(|f| f.delay).collect();
        assert_eq!(delays, [Duration::from_millis(50), DEFAULT_FRAME_DELAY]);
    }

    #[test]
    fn single_frame_gif_is_still() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("still.gif");
        RgbaImage::new(8, 8).save(&path).unwrap();
        assert!(!load(&path, 4096).unwrap().is_animated());
    }
}
