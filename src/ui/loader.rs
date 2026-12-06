// Tagallery: an image gallery that sorts pictures by tags.
// Copyright (C) 2026 Julio Biason
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A small pool of background workers. Jobs are served newest-first (LIFO),
//! so whatever the user is looking at *now* is loaded before stale requests.
//! Workers wake the UI with `request_repaint` when a result is ready.

use std::sync::mpsc::{self, Receiver, TryIter};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use eframe::egui;

struct Queue<J> {
    stack: Vec<J>,
    shutdown: bool,
}

struct Shared<J> {
    queue: Mutex<Queue<J>>,
    wakeup: Condvar,
}

pub struct Loader<J, R> {
    shared: Arc<Shared<J>>,
    results: Receiver<(J, R)>,
}

impl<J: Clone + Send + 'static, R: Send + 'static> Loader<J, R> {
    pub fn new(
        ctx: &egui::Context,
        name: &str,
        workers: usize,
        work: impl Fn(&J) -> R + Send + Sync + 'static,
    ) -> Self {
        let shared = Arc::new(Shared {
            queue: Mutex::new(Queue { stack: Vec::new(), shutdown: false }),
            wakeup: Condvar::new(),
        });
        let (tx, results) = mpsc::channel();
        let work = Arc::new(work);
        for n in 0..workers.max(1) {
            let (shared, tx, ctx, work) = (shared.clone(), tx.clone(), ctx.clone(), work.clone());
            thread::Builder::new()
                .name(format!("{name}-{n}"))
                .spawn(move || {
                    while let Some(job) = next_job(&shared) {
                        let result = work(&job);
                        if tx.send((job, result)).is_err() {
                            return;
                        }
                        ctx.request_repaint();
                    }
                })
                .expect("spawning loader thread");
        }
        Self { shared, results }
    }

    pub fn request(&self, job: J) {
        self.shared.queue.lock().unwrap().stack.push(job);
        self.shared.wakeup.notify_one();
    }

    /// Drops queued (not yet started) jobs for which `keep` is false.
    pub fn retain_queued(&self, keep: impl Fn(&J) -> bool) {
        self.shared.queue.lock().unwrap().stack.retain(keep);
    }

    pub fn results(&self) -> TryIter<'_, (J, R)> {
        self.results.try_iter()
    }
}

impl<J, R> Drop for Loader<J, R> {
    fn drop(&mut self) {
        self.shared.queue.lock().unwrap().shutdown = true;
        self.shared.wakeup.notify_all();
    }
}

fn next_job<J>(shared: &Shared<J>) -> Option<J> {
    let mut q = shared.queue.lock().unwrap();
    loop {
        if q.shutdown {
            return None;
        }
        if let Some(job) = q.stack.pop() {
            return Some(job);
        }
        q = shared.wakeup.wait(q).unwrap();
    }
}
