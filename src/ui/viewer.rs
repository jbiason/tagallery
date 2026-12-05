//! Full view: the opened image fitted to the window (aspect ratio kept,
//! small images scaled up), animated GIF/WebP played back. The previous and
//! next images are prefetched so arrow-key navigation is instant; anything
//! else is dropped to bound memory.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use eframe::egui::{self, Align2, Color32, ColorImage, FontId, Rect, TextureHandle, TextureOptions, Vec2};
use tagallery::picture;

use super::loader::Loader;
use super::thumbnails::{Thumbnail, ThumbnailCache};

/// Upper bound for the decoded size, even if the GPU allows more.
const MAX_SIDE: usize = 8192;

/// (path, max side)
type Job = (PathBuf, u32);
type Decoded = Result<Vec<(ColorImage, Duration)>, String>;

struct Loaded {
    frames: Vec<(TextureHandle, Duration)>,
    total: Duration,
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
}

impl Viewer {
    pub fn new(ctx: &egui::Context) -> Self {
        let loader = Loader::new(ctx, "viewer", 2, |(path, max_side): &Job| decode(path, *max_side));
        Self { slots: HashMap::new(), loader, current: None, started: 0.0 }
    }

    /// Sets the image being viewed; prefetches `neighbours` and drops the rest.
    pub fn focus(&mut self, ctx: &egui::Context, current: &Path, neighbours: &[&Path]) {
        if self.current.as_deref() == Some(current) {
            return;
        }
        self.current = Some(current.to_path_buf());
        self.started = ctx.input(|i| i.time);

        let wanted = |p: &Path| p == current || neighbours.contains(&p);
        self.slots.retain(|p, _| wanted(p));
        self.loader.retain_queued(|(p, _)| wanted(p));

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
        let results: Vec<_> = self.loader.results().collect();
        for ((path, _), result) in results {
            // Ignore results for images no longer wanted.
            let Some(slot @ Slot::Loading) = self.slots.get_mut(&path) else { continue };
            *slot = match result {
                Ok(frames) => {
                    let total = frames.iter().map(|(_, d)| *d).sum();
                    let frames = frames
                        .into_iter()
                        .enumerate()
                        .map(|(i, (img, delay))| {
                            let name = format!("full:{}#{i}", path.display());
                            (ctx.load_texture(name, img, TextureOptions::LINEAR), delay)
                        })
                        .collect();
                    Slot::Ready(Loaded { frames, total })
                }
                Err(e) => Slot::Failed(e),
            };
        }
    }

    /// Draws `path` filling `ui`'s whole area. Returns where the image
    /// (or its placeholder thumbnail) ended up, if anything was drawn.
    pub fn show(&mut self, ui: &mut egui::Ui, path: &Path, thumbs: &mut ThumbnailCache) -> Option<Rect> {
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

        match self.slots.get(path) {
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
                    FontId::proportional(18.0),
                    ui.visuals().warn_fg_color,
                );
                None
            }
            Some(Slot::Loading) | None => {
                // Upscaled thumbnail as a placeholder while decoding.
                let thumb = if persist_thumb { thumbs.get(path) } else { thumbs.preview(path) };
                let shown = match thumb {
                    Thumbnail::Ready(texture) => Some(paint_fitted(&painter, rect, texture)),
                    _ => None,
                };
                let corner = Rect::from_min_size(rect.right_top() + Vec2::new(-40.0, 16.0), Vec2::splat(24.0));
                // Painted, not laid out: `ui.put` would move the layout cursor.
                egui::Spinner::new().paint_at(ui, corner);
                shown
            }
        }
    }
}

/// The frame to show after `elapsed` seconds, and how long until the next
/// one (`None` for still images).
fn current_frame(loaded: &Loaded, elapsed: f64) -> (&TextureHandle, Option<Duration>) {
    if loaded.frames.len() == 1 || loaded.total.is_zero() {
        return (&loaded.frames[0].0, None);
    }
    let mut t = Duration::from_secs_f64(elapsed.max(0.0) % loaded.total.as_secs_f64());
    for (texture, delay) in &loaded.frames {
        if t < *delay {
            return (texture, Some(*delay - t));
        }
        t -= *delay;
    }
    let (texture, delay) = loaded.frames.last().expect("non-empty");
    (texture, Some(*delay))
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
            (ColorImage::from_rgba_unmultiplied(size, f.image.as_raw()), f.delay)
        })
        .collect())
}
