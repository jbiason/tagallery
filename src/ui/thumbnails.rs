//! Background thumbnail loading and GPU texture cache.
//!
//! Workers pull jobs from a LIFO stack so the most recently requested
//! (i.e. currently visible) thumbnails are served first when scrolling fast.
//! Thumbnails come from the `.tmb_` files next to the images, which are
//! (re)created on demand.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use tagallery::thumbs;

/// Textures kept on the GPU before least-recently-shown ones are dropped
/// (~256 KiB each at 256×256 RGBA).
const MAX_TEXTURES: usize = 1500;

pub enum Thumbnail {
    Loading,
    Ready(TextureHandle),
    Failed(String),
}

struct Entry {
    thumb: Thumbnail,
    last_used: u64,
}

#[derive(Default)]
struct Queue {
    /// (image, whether to write its `.tmb_` file)
    stack: Vec<(PathBuf, bool)>,
    shutdown: bool,
}

struct Shared {
    queue: Mutex<Queue>,
    wakeup: Condvar,
}

type JobResult = (PathBuf, Result<ColorImage, String>);

pub struct ThumbnailCache {
    entries: HashMap<PathBuf, Entry>,
    frame: u64,
    shared: Arc<Shared>,
    results: Receiver<JobResult>,
}

impl ThumbnailCache {
    pub fn new(ctx: &egui::Context) -> Self {
        let shared = Arc::new(Shared { queue: Mutex::default(), wakeup: Condvar::new() });
        let (tx, results) = mpsc::channel();
        let workers = thread::available_parallelism().map_or(2, |n| n.get().clamp(1, 4));
        for n in 0..workers {
            let (shared, tx, ctx) = (shared.clone(), tx.clone(), ctx.clone());
            thread::Builder::new()
                .name(format!("thumbnailer-{n}"))
                .spawn(move || worker(&shared, &tx, &ctx))
                .expect("spawning thumbnail worker");
        }
        Self { entries: HashMap::new(), frame: 0, shared, results }
    }

    /// Call once per frame before drawing: uploads finished thumbnails and
    /// evicts textures that haven't been shown recently.
    pub fn begin_frame(&mut self, ctx: &egui::Context) {
        self.frame += 1;
        for (path, result) in self.results.try_iter() {
            let thumb = match result {
                Ok(img) => Thumbnail::Ready(ctx.load_texture(
                    format!("thumb:{}", path.display()),
                    img,
                    TextureOptions::LINEAR,
                )),
                Err(e) => Thumbnail::Failed(e),
            };
            self.entries.insert(path, Entry { thumb, last_used: self.frame });
        }
        if self.entries.len() > MAX_TEXTURES {
            self.evict(MAX_TEXTURES * 3 / 4);
        }
    }

    /// Returns the thumbnail of a library image, queueing it for loading
    /// (and creating its `.tmb_` file if missing) as needed.
    pub fn get(&mut self, path: &Path) -> &Thumbnail {
        self.request(path, true)
    }

    /// Like [`Self::get`] but never writes a `.tmb_` file; for previewing
    /// images that aren't in the library yet.
    pub fn preview(&mut self, path: &Path) -> &Thumbnail {
        self.request(path, false)
    }

    fn request(&mut self, path: &Path, persist: bool) -> &Thumbnail {
        let frame = self.frame;
        let entry = self.entries.entry(path.to_path_buf()).or_insert_with(|| {
            let mut q = self.shared.queue.lock().unwrap();
            q.stack.push((path.to_path_buf(), persist));
            self.shared.wakeup.notify_one();
            Entry { thumb: Thumbnail::Loading, last_used: frame }
        });
        entry.last_used = frame;
        &entry.thumb
    }

    fn evict(&mut self, keep: usize) {
        let mut used: Vec<_> = self
            .entries
            .iter()
            .filter(|(_, e)| !matches!(e.thumb, Thumbnail::Loading))
            .map(|(path, e)| (e.last_used, path.clone()))
            .collect();
        used.sort_unstable();
        let excess = self.entries.len().saturating_sub(keep).min(used.len());
        for (_, path) in &used[..excess] {
            self.entries.remove(path);
        }
    }
}

impl Drop for ThumbnailCache {
    fn drop(&mut self) {
        self.shared.queue.lock().unwrap().shutdown = true;
        self.shared.wakeup.notify_all();
    }
}

fn worker(shared: &Shared, tx: &Sender<JobResult>, ctx: &egui::Context) {
    loop {
        let (path, persist) = {
            let mut q = shared.queue.lock().unwrap();
            loop {
                if q.shutdown {
                    return;
                }
                if let Some(job) = q.stack.pop() {
                    break job;
                }
                q = shared.wakeup.wait(q).unwrap();
            }
        };
        let result = load(&path, persist).map_err(|e| e.to_string());
        if tx.send((path, result)).is_err() {
            return;
        }
        ctx.request_repaint();
    }
}

fn load(path: &Path, persist: bool) -> tagallery::Result<ColorImage> {
    let thumb = if persist {
        thumbs::load_or_create(path, |e| {
            // Not fatal: the thumbnail is still shown, just not cached on disk.
            eprintln!("{}: {e}", thumbs::thumbnail_path(path).display());
        })?
    } else {
        thumbs::load_or_generate(path)?
    };
    let rgba = thumb.into_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Ok(ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()))
}
