// Tagallery: an image gallery that sorts pictures by tags.
// Copyright (C) 2026 Julio Biason
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Background work for front ends: a small pool of workers ([`Loader`])
//! and the [`Notify`] callback they use to wake the interface when a result
//! is ready, so it can pick it up (e.g. on its next frame).

use std::sync::mpsc::{self, Receiver, TryIter};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

/// Called from a background thread when something is ready for the
/// interface (egui: `request_repaint`; a GTK front end would wake its main
/// loop).
pub type Notify = Arc<dyn Fn() + Send + Sync>;

/// A [`Notify`] that does nothing, for callers that poll anyway (and tests).
pub fn no_notify() -> Notify {
    Arc::new(|| {})
}

struct Queue<J> {
    stack: Vec<J>,
    shutdown: bool,
}

struct Shared<J> {
    queue: Mutex<Queue<J>>,
    wakeup: Condvar,
}

/// A pool of worker threads. Jobs are served newest-first (LIFO), so
/// whatever the user is looking at *now* is loaded before stale requests.
pub struct Loader<J, R> {
    shared: Arc<Shared<J>>,
    results: Receiver<(J, R)>,
}

impl<J: Clone + Send + 'static, R: Send + 'static> Loader<J, R> {
    /// Starts `workers` threads (at least one) named after `name`, each
    /// running `work` on jobs and calling `notify` after each result.
    pub fn new(
        notify: Notify,
        name: &str,
        workers: usize,
        work: impl Fn(&J) -> R + Send + Sync + 'static,
    ) -> Self {
        let shared = Arc::new(Shared {
            queue: Mutex::new(Queue {
                stack: Vec::new(),
                shutdown: false,
            }),
            wakeup: Condvar::new(),
        });
        let (tx, results) = mpsc::channel();
        let work = Arc::new(work);
        for n in 0..workers.max(1) {
            let (shared, tx, notify, work) =
                (shared.clone(), tx.clone(), notify.clone(), work.clone());
            thread::Builder::new()
                .name(format!("{name}-{n}"))
                .spawn(move || {
                    while let Some(job) = next_job(&shared) {
                        let result = work(&job);
                        if tx.send((job, result)).is_err() {
                            return;
                        }
                        notify();
                    }
                })
                .expect("spawning loader thread");
        }
        Self { shared, results }
    }

    /// Queues a job; it runs before any queued earlier.
    pub fn request(&self, job: J) {
        self.shared.queue.lock().unwrap().stack.push(job);
        self.shared.wakeup.notify_one();
    }

    /// Drops queued (not yet started) jobs for which `keep` is false.
    pub fn retain_queued(&self, keep: impl Fn(&J) -> bool) {
        self.shared.queue.lock().unwrap().stack.retain(keep);
    }

    /// Finished jobs with their results, without waiting.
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn runs_jobs_and_notifies() {
        let count = Arc::new(Mutex::new(0));
        let notified = count.clone();
        let loader = Loader::new(
            Arc::new(move || *notified.lock().unwrap() += 1),
            "test",
            2,
            |n: &u32| n * 2,
        );
        for n in 1..=3 {
            loader.request(n);
        }
        let mut got = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while got.len() < 3 && Instant::now() < deadline {
            got.extend(loader.results());
            thread::sleep(Duration::from_millis(5));
        }
        got.sort();
        assert_eq!(got, [(1, 2), (2, 4), (3, 6)]);
        assert_eq!(*count.lock().unwrap(), 3);
    }
}
