// Tagallery: an image gallery that sorts pictures by tags.
// Copyright (C) 2026 Julio Biason
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Full view: the opened image fitted to the window (aspect ratio kept,
//! small images scaled up), animated GIF/WebP played back. The previous and
//! next images are prefetched so arrow-key navigation is instant; anything
//! else is dropped to bound memory.
//!
//! It can also copy an image to the clipboard: the original file is decoded
//! again at full size in the background (the displayed textures may be
//! downscaled, and only live on the GPU), first frame only for animations.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use eframe::egui::{self, Align2, Color32, ColorImage, Rect, TextureHandle, TextureOptions, Vec2};
use tagallery::picture;

use super::thumbnails::{Thumbnail, ThumbnailCache};
use tagallery::workers::Loader;

/// Upper bound for the decoded size, even if the GPU allows more.
const MAX_SIDE: usize = 8192;

/// How long the clipboard notice stays up.
const NOTICE_SECONDS: f64 = 2.0;

/// (path, max side)
type Job = (PathBuf, u32);
type Decoded = Result<Vec<(ColorImage, Duration)>, String>;

/// Where a copy to the clipboard stands, shown over the image.
enum Copying {
    Running(PathBuf),
    /// Finished at the given time; `Err` holds the failure.
    Done(f64, Result<(), String>),
}

struct Loaded {
    frames: Vec<TextureHandle>,
    /// How long each frame is shown (see [`picture::frame_at`]).
    delays: Vec<Duration>,
}

enum Slot {
    Loading,
    Ready(Loaded),
    Failed(String),
}

pub struct Viewer {
    slots: HashMap<PathBuf, Slot>,
    loader: Loader<Job, Decoded>,
    current: Option<PathBuf>,
    /// When the current image was first shown, for animation timing.
    started: f64,
    copier: Loader<PathBuf, Result<ColorImage, String>>,
    copying: Option<Copying>,
}

impl Viewer {
    pub fn new(ctx: &egui::Context) -> Self {
        let loader = Loader::new(
            super::repaint(ctx),
            "viewer",
            2,
            |(path, max_side): &Job| decode(path, *max_side),
        );
        let copier = Loader::new(super::repaint(ctx), "clipboard", 1, |path: &PathBuf| {
            decode_still(path)
        });
        Self {
            slots: HashMap::new(),
            loader,
            current: None,
            started: 0.0,
            copier,
            copying: None,
        }
    }

    /// Copies `path`, at full size, to the clipboard. Runs in the
    /// background; progress and the result are shown over the image.
    pub fn copy_to_clipboard(&mut self, path: &Path) {
        if matches!(&self.copying, Some(Copying::Running(p)) if p == path) {
            return;
        }
        self.copier.retain_queued(|_| false);
        self.copier.request(path.to_path_buf());
        self.copying = Some(Copying::Running(path.to_path_buf()));
    }

    /// Sets the image being viewed; prefetches `neighbours`. When the
    /// image changes, everything else is dropped; while it stays, new
    /// neighbours are only added (e.g. a second image shown next to it).
    pub fn focus(&mut self, ctx: &egui::Context, current: &Path, neighbours: &[&Path]) {
        let missing = |p: &&Path| !self.slots.contains_key(*p);
        if self.current.as_deref() == Some(current) && !neighbours.iter().any(missing) {
            return;
        }
        if self.current.as_deref() != Some(current) {
            self.current = Some(current.to_path_buf());
            self.started = ctx.input(|i| i.time);
            let wanted = |p: &Path| p == current || neighbours.contains(&p);
            self.slots.retain(|p, _| wanted(p));
            self.loader.retain_queued(|(p, _)| wanted(p));
        }

        let max_side = ctx.input(|i| i.max_texture_side).min(MAX_SIDE) as u32;
        // Requested last = served first (the loader is LIFO).
        for path in neighbours.iter().copied().chain([current]) {
            self.slots.entry(path.to_path_buf()).or_insert_with(|| {
                self.loader.request((path.to_path_buf(), max_side));
                Slot::Loading
            });
        }
    }

    /// Frees everything (when going back to the grid).
    pub fn clear(&mut self) {
        if self.current.is_none() && self.slots.is_empty() {
            return;
        }
        self.slots.clear();
        self.loader.retain_queued(|_| false);
        self.current = None;
    }

    /// Uploads finished decodes. Call once per frame.
    pub fn begin_frame(&mut self, ctx: &egui::Context) {
        let copied: Vec<_> = self.copier.results().collect();
        for (path, result) in copied {
            // Only the latest request counts.
            if !matches!(&self.copying, Some(Copying::Running(p)) if *p == path) {
                continue;
            }
            let now = ctx.input(|i| i.time);
            self.copying = Some(Copying::Done(
                now,
                result.map(|image| ctx.copy_image(image)),
            ));
        }

        let results: Vec<_> = self.loader.results().collect();
        for ((path, _), result) in results {
            // Ignore results for images no longer wanted.
            let Some(slot @ Slot::Loading) = self.slots.get_mut(&path) else {
                continue;
            };
            *slot = match result {
                Ok(decoded) => {
                    let delays = decoded.iter().map(|(_, delay)| *delay).collect();
                    let frames = decoded
                        .into_iter()
                        .enumerate()
                        .map(|(i, (img, _))| {
                            let name = format!("full:{}#{i}", path.display());
                            ctx.load_texture(name, img, TextureOptions::LINEAR)
                        })
                        .collect();
                    Slot::Ready(Loaded { frames, delays })
                }
                Err(e) => Slot::Failed(e),
            };
        }
    }

    /// Draws `path` filling `ui`'s whole area. Returns where the image
    /// (or its placeholder thumbnail) ended up, if anything was drawn.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        path: &Path,
        thumbs: &mut ThumbnailCache,
    ) -> Option<Rect> {
        self.paint(ui, ui.max_rect(), path, thumbs, true)
    }

    /// Draws `path` fitted into `rect` on a black background. While it
    /// decodes, its thumbnail is shown; `persist_thumb` says whether that
    /// thumbnail may be written as a `.tmb_` file (false for images not in
    /// the library yet). Returns the area the image covers, if any.
    pub fn paint(
        &mut self,
        ui: &mut egui::Ui,
        rect: Rect,
        path: &Path,
        thumbs: &mut ThumbnailCache,
        persist_thumb: bool,
    ) -> Option<Rect> {
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, Color32::BLACK);

        let shown = match self.slots.get(path) {
            Some(Slot::Ready(loaded)) => {
                let elapsed = ui.input(|i| i.time) - self.started;
                let (texture, wait) = current_frame(loaded, elapsed);
                if let Some(wait) = wait {
                    ui.ctx().request_repaint_after(wait);
                }
                Some(paint_fitted(&painter, rect, texture))
            }
            Some(Slot::Failed(err)) => {
                painter.text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    format!("⚠ {err}"),
                    super::fonts::scaled(ui, 18.0),
                    ui.visuals().warn_fg_color,
                );
                None
            }
            Some(Slot::Loading) | None => {
                // Upscaled thumbnail as a placeholder while decoding.
                let thumb = if persist_thumb {
                    thumbs.get(path)
                } else {
                    thumbs.preview(path)
                };
                let shown = match thumb {
                    Thumbnail::Ready(texture) => Some(paint_fitted(&painter, rect, texture)),
                    _ => None,
                };
                let corner = Rect::from_min_size(
                    rect.right_top() + Vec2::new(-40.0, 16.0),
                    Vec2::splat(24.0),
                );
                // Painted, not laid out: `ui.put` would move the layout cursor.
                egui::Spinner::new().paint_at(ui, corner);
                shown
            }
        };
        self.paint_notice(ui, rect);
        shown
    }

    /// "Copying…" / "Copied" / error, in the top-left corner of `rect`.
    fn paint_notice(&mut self, ui: &egui::Ui, rect: Rect) {
        let now = ui.input(|i| i.time);
        let (text, color) = match &self.copying {
            None => return,
            Some(Copying::Running(_)) => ("Copying to clipboard…".to_owned(), Color32::WHITE),
            Some(Copying::Done(at, _)) if now - at > NOTICE_SECONDS => {
                self.copying = None;
                return;
            }
            Some(Copying::Done(at, result)) => {
                ui.ctx()
                    .request_repaint_after_secs((NOTICE_SECONDS - (now - at)) as f32 + 0.05);
                match result {
                    Ok(()) => ("✔ Copied to clipboard".to_owned(), Color32::WHITE),
                    Err(e) => (format!("⚠ Couldn't copy: {e}"), ui.visuals().warn_fg_color),
                }
            }
        };
        let painter = ui.painter_at(rect);
        let galley = painter.layout_no_wrap(text, super::fonts::scaled(ui, 15.0), color);
        let pos = rect.left_top() + Vec2::splat(16.0);
        let background = Rect::from_min_size(pos, galley.size()).expand2(Vec2::new(10.0, 6.0));
        painter.rect_filled(background, 6.0, Color32::from_black_alpha(190));
        painter.galley(pos, galley, color);
    }
}

/// The frame to show after `elapsed` seconds, and how long until the next
/// one (`None` for still images).
fn current_frame(loaded: &Loaded, elapsed: f64) -> (&TextureHandle, Option<Duration>) {
    let (n, wait) = picture::frame_at(&loaded.delays, elapsed);
    (&loaded.frames[n], wait)
}

fn paint_fitted(painter: &egui::Painter, area: Rect, texture: &TextureHandle) -> Rect {
    let size = texture.resolution_vec2();
    let scale = (area.width() / size.x).min(area.height() / size.y);
    let uv = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
    let rect = Rect::from_center_size(area.center(), size * scale);
    painter.image(texture.id(), rect, uv, Color32::WHITE);
    rect
}

fn decode(path: &Path, max_side: u32) -> Decoded {
    let picture = picture::load(path, max_side).map_err(|e| e.to_string())?;
    Ok(picture
        .frames
        .into_iter()
        .map(|f| {
            let size = [f.image.width() as usize, f.image.height() as usize];
            (
                ColorImage::from_rgba_unmultiplied(size, f.image.as_raw()),
                f.delay,
            )
        })
        .collect())
}

fn decode_still(path: &Path) -> Result<ColorImage, String> {
    let image = picture::decode_oriented(path)
        .map_err(|e| e.to_string())?
        .into_rgba8();
    let size = [image.width() as usize, image.height() as usize];
    Ok(ColorImage::from_rgba_unmultiplied(size, image.as_raw()))
}
