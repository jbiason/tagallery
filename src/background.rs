// Tagallery: an image gallery that sorts pictures by tags.
// Copyright (C) 2026 Julio Biason
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Long-running library work on threads of its own, each with its own
//! database connection, so an interface stays responsive: indexing images
//! for similarity search ([`Indexer`]) and looking through a folder for new
//! images ([`FolderScan`]). Both are polled; `notify` wakes the interface
//! when there is something to pick up.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;

use crate::library::{Library, ScanCandidate};
use crate::workers::Notify;

/// How far the [`Indexer`] got.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IndexProgress {
    /// Images looked at so far, including the ones that failed.
    pub done: usize,
    /// Images that needed indexing when it started.
    pub total: usize,
    /// Images that couldn't be read.
    pub failed: usize,
}

/// Computes the fingerprints missing from a library (images added by older
/// versions) in the background.
pub struct Indexer {
    progress: Receiver<IndexProgress>,
    last: IndexProgress,
}

impl Indexer {
    /// How many images are indexed between progress reports.
    const REPORT_EVERY: usize = 20;

    /// Starts indexing the library at `db_path`.
    pub fn start(db_path: &Path, notify: Notify) -> Self {
        let (tx, progress) = mpsc::channel();
        let db_path = db_path.to_path_buf();
        let _ = thread::Builder::new()
            .name("indexer".into())
            .spawn(move || {
                let Ok(mut library) = Library::open(&db_path) else {
                    return;
                };
                let Ok(todo) = library.db().images_without_fingerprint() else {
                    return;
                };
                let total = todo.len();
                let mut failed = 0;
                for (n, image) in todo.iter().enumerate() {
                    if library.index(image).is_err() {
                        failed += 1;
                    }
                    let done = n + 1;
                    if done % Self::REPORT_EVERY == 0 || done == total {
                        if tx
                            .send(IndexProgress {
                                done,
                                total,
                                failed,
                            })
                            .is_err()
                        {
                            return; // nobody is listening anymore
                        }
                        notify();
                    }
                }
                notify(); // finished, even with nothing to do
            });
        Self {
            progress,
            last: IndexProgress::default(),
        }
    }

    /// The latest progress picked up by [`Indexer::poll`].
    pub fn progress(&self) -> IndexProgress {
        self.last
    }

    /// Picks up progress. Returns the final progress once indexing is over
    /// (then the indexer can be dropped); `None` while it's running.
    pub fn poll(&mut self) -> Option<IndexProgress> {
        loop {
            match self.progress.try_recv() {
                Ok(progress) => self.last = progress,
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => return Some(self.last),
            }
        }
    }
}

/// What a [`FolderScan`] found.
pub struct ScanOutcome {
    /// Images not in the library yet, or why the scan failed.
    pub found: Result<Vec<ScanCandidate>, String>,
    /// Problems with single files or folders, which were skipped.
    pub warnings: Vec<String>,
}

/// [`Library::scan`] on a thread of its own, so a big folder doesn't block
/// the interface.
pub struct FolderScan {
    folder: PathBuf,
    result: Receiver<ScanOutcome>,
}

impl FolderScan {
    /// Starts looking through `folder` (and its subfolders, if `recursive`)
    /// for images not yet in the library at `db_path`.
    pub fn start(db_path: &Path, folder: PathBuf, recursive: bool, notify: Notify) -> Self {
        let (tx, result) = mpsc::channel();
        let db_path = db_path.to_path_buf();
        let dir = folder.clone();
        thread::spawn(move || {
            let outcome = match Library::open(&db_path) {
                Ok(mut library) => {
                    let found = library.scan(&dir, recursive).map_err(|e| e.to_string());
                    ScanOutcome {
                        found,
                        warnings: library.take_warnings(),
                    }
                }
                Err(e) => ScanOutcome {
                    found: Err(e.to_string()),
                    warnings: Vec::new(),
                },
            };
            let _ = tx.send(outcome);
            notify();
        });
        Self { folder, result }
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// The outcome once the scan is over; `None` while it's running.
    pub fn poll(&self) -> Option<ScanOutcome> {
        match self.result.try_recv() {
            Ok(outcome) => Some(outcome),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(ScanOutcome {
                found: Err("the scan stopped unexpectedly".into()),
                warnings: Vec::new(),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::workers::no_notify;

    fn wait<T>(mut poll: impl FnMut() -> Option<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(value) = poll() {
                return value;
            }
            assert!(Instant::now() < deadline, "timed out");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn scans_a_folder_and_indexes_old_images() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let db_path = root.join("tagallery.db");
        let known = root.join("known.png");
        image::RgbImage::new(40, 30).save(&known).unwrap();
        image::RgbImage::new(30, 40)
            .save(root.join("new.png"))
            .unwrap();
        {
            // An image without a fingerprint, as an older version left it.
            let mut db = crate::db::Database::open(&db_path).unwrap();
            db.add_image(&known, &["x"]).unwrap();
        }

        let scan = FolderScan::start(&db_path, root.clone(), false, no_notify());
        assert_eq!(scan.folder(), root);
        let outcome = wait(|| scan.poll());
        let found = outcome.found.unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, root.join("new.png"));

        let mut indexer = Indexer::start(&db_path, no_notify());
        let done = wait(|| indexer.poll());
        assert_eq!(
            done,
            IndexProgress {
                done: 1,
                total: 1,
                failed: 0
            }
        );
        let db = crate::db::Database::open(&db_path).unwrap();
        assert!(db.images_without_fingerprint().unwrap().is_empty());
    }
}
