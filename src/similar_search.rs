// Tagallery: an image gallery that sorts pictures by tags.
// Copyright (C) 2026 Julio Biason
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Looking for similar images from an interface: fingerprints computed in
//! the background ([`Fingerprinter`]), and the search for one image's
//! look-alikes in the library ([`SimilarSearch`]), repeated while the
//! library is being indexed.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use image::DynamicImage;

use crate::Result;
use crate::db::{Database, ImageId, SimilarImage};
use crate::library::Prepared;
use crate::similar::{self, Fingerprint};
use crate::thumbs;
use crate::workers::{Loader, Notify};

/// (image path, whether to also keep its thumbnail, see
/// [`Fingerprinter::prepare`])
type Job = (PathBuf, bool);
type Done = Result<(Fingerprint, Option<DynamicImage>), String>;

/// Fingerprints of images, computed by a background worker and kept.
pub struct Fingerprinter {
    loader: Loader<Job, Done>,
    known: HashMap<PathBuf, Option<Result<Fingerprint, String>>>,
    /// Thumbnails made along the way for images about to be added.
    thumbnails: HashMap<PathBuf, DynamicImage>,
}

impl Fingerprinter {
    /// `notify` is called when a fingerprint is ready (see
    /// [`Fingerprinter::collect`]).
    pub fn new(notify: Notify) -> Self {
        let loader = Loader::new(notify, "fingerprint", 1, |(path, prepare): &Job| {
            let result = if *prepare {
                thumbs::generate(path).and_then(|thumb| {
                    let print = similar::fingerprint_with_thumbnail(path, &thumb)?;
                    Ok((print, Some(thumb)))
                })
            } else {
                similar::fingerprint(path).map(|print| (print, None))
            };
            result.map_err(|e| e.to_string())
        });
        Self {
            loader,
            known: HashMap::new(),
            thumbnails: HashMap::new(),
        }
    }

    /// Picks up finished fingerprints. Call regularly (e.g. every frame).
    pub fn collect(&mut self) {
        for ((path, _), result) in self.loader.results() {
            let print = result.map(|(print, thumb)| {
                if let Some(thumb) = thumb {
                    self.thumbnails.insert(path.clone(), thumb);
                }
                print
            });
            self.known.insert(path, Some(print));
        }
    }

    /// The fingerprint of `path`, or `None` while it's being computed
    /// (it's asked for the first time it's wanted).
    pub fn get(&mut self, path: &Path) -> Option<&Result<Fingerprint, String>> {
        self.known
            .entry(path.to_path_buf())
            .or_insert_with(|| {
                self.loader.request((path.to_path_buf(), false));
                None
            })
            .as_ref()
    }

    /// Gets images about to be added (the first one first) ready in the
    /// background: their fingerprint, and a thumbnail to write when they
    /// are added (see [`Fingerprinter::take_prepared`]). Thumbnails kept
    /// for any other image are dropped.
    pub fn prepare(&mut self, paths: &[&Path]) {
        self.thumbnails
            .retain(|path, _| paths.contains(&path.as_path()));
        // The loader serves the newest request first.
        for path in paths.iter().rev() {
            if !self.known.contains_key(*path) {
                self.known.insert(path.to_path_buf(), None);
                self.loader.request((path.to_path_buf(), true));
            }
        }
    }

    /// What is ready for adding `path`; anything missing (e.g. still being
    /// computed) is left for the library to compute.
    pub fn take_prepared(&mut self, path: &Path) -> Prepared {
        let fingerprint = match self.known.get(path) {
            Some(Some(Ok(print))) => Some(print.clone()),
            _ => None,
        };
        Prepared {
            fingerprint,
            thumbnail: self.thumbnails.remove(path),
        }
    }

    /// Drops what is known about `path` (e.g. it was deleted).
    pub fn forget(&mut self, path: &Path) {
        self.known.remove(path);
        self.thumbnails.remove(path);
    }
}

/// A similar image, with its tags if they were asked for.
pub struct Row {
    pub similar: SimilarImage,
    pub tags: Vec<String>,
}

pub struct Found {
    /// The searched image's own fingerprint.
    pub print: Fingerprint,
    /// Closest first.
    pub rows: Vec<Row>,
}

pub enum State {
    /// The image's fingerprint isn't known yet.
    Waiting,
    Ready(Found),
    Failed(String),
}

/// While the library is being indexed, searches are repeated this often
/// (in seconds) to pick up newly indexed images.
pub const RESEARCH_SECONDS: f64 = 1.0;

/// Looks for images in the library similar to one image.
pub struct SimilarSearch {
    path: PathBuf,
    /// The image itself, if it's in the library (left out of the results).
    exclude: Option<ImageId>,
    with_tags: bool,
    state: State,
    /// When the last search ran, and whether the library was being indexed
    /// then (so it's searched again, see [`RESEARCH_SECONDS`]).
    searched_at: f64,
    while_indexing: bool,
}

impl SimilarSearch {
    /// `exclude`: the image's id if it's in the library. `with_tags`: also
    /// read the tags of the matches.
    pub fn new(path: PathBuf, exclude: Option<ImageId>, with_tags: bool) -> Self {
        Self {
            path,
            exclude,
            with_tags,
            state: State::Waiting,
            searched_at: 0.0,
            while_indexing: false,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    /// Runs the search once the fingerprint is known, and again while the
    /// library is being indexed and once it's done. Call regularly (e.g.
    /// every frame); `now` is a clock in seconds. Returns in how many
    /// seconds it wants to be called again even if nothing else happens.
    pub fn update(
        &mut self,
        db: &Database,
        fingerprints: &mut Fingerprinter,
        indexing: bool,
        now: f64,
    ) -> Option<f64> {
        if let State::Ready(found) = &self.state {
            if !self.while_indexing {
                return None;
            }
            let wait = self.searched_at + RESEARCH_SECONDS - now;
            if indexing && wait > 0.0 {
                return Some(wait);
            }
            let print = found.print.clone();
            return self.run(db, print, indexing, now);
        }
        if !matches!(self.state, State::Waiting) {
            return None;
        }
        let stored = match self.exclude {
            Some(id) => db.fingerprint(id).unwrap_or(None),
            None => None,
        };
        let print = match stored {
            Some(print) => print,
            None => match fingerprints.get(&self.path) {
                None => return None,
                Some(Err(e)) => {
                    self.state = State::Failed(e.clone());
                    return None;
                }
                Some(Ok(print)) => print.clone(),
            },
        };
        self.run(db, print, indexing, now)
    }

    fn run(&mut self, db: &Database, print: Fingerprint, indexing: bool, now: f64) -> Option<f64> {
        self.state = match self.search(db, &print) {
            Ok(rows) => State::Ready(Found { print, rows }),
            Err(e) => State::Failed(e.to_string()),
        };
        self.searched_at = now;
        self.while_indexing = indexing;
        indexing.then_some(RESEARCH_SECONDS)
    }

    fn search(&self, db: &Database, print: &Fingerprint) -> Result<Vec<Row>> {
        db.similar_images(print, similar::MAX_DISTANCE, self.exclude)?
            .into_iter()
            .map(|similar| {
                let tags = if self.with_tags {
                    db.tags_of(similar.image.id)?
                        .into_iter()
                        .map(|t| t.name)
                        .collect()
                } else {
                    Vec::new()
                };
                Ok(Row { similar, tags })
            })
            .collect()
    }

    /// The image's own fingerprint, once known.
    pub fn print(&self) -> Option<&Fingerprint> {
        match &self.state {
            State::Ready(found) => Some(&found.print),
            _ => None,
        }
    }

    /// The image's own size, once known.
    pub fn dimensions(&self) -> Option<(u32, u32)> {
        self.print().map(|p| (p.width, p.height))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workers::no_notify;

    fn db_with_print(hash: u64) -> (Database, ImageId) {
        let mut db = Database::open_in_memory().unwrap();
        let id = db.add_image(Path::new("/a.png"), &["x"]).unwrap();
        db.set_fingerprint(
            id,
            &Fingerprint {
                hashes: vec![hash],
                width: 4,
                height: 3,
            },
        )
        .unwrap();
        (db, id)
    }

    #[test]
    fn searches_with_a_stored_fingerprint_and_repeats_while_indexing() {
        let (mut db, _) = db_with_print(0);
        let other = db.add_image(Path::new("/b.png"), &["y"]).unwrap();
        db.set_fingerprint(
            other,
            &Fingerprint {
                hashes: vec![0b1],
                width: 8,
                height: 6,
            },
        )
        .unwrap();
        let mut prints = Fingerprinter::new(no_notify());
        let mut search = SimilarSearch::new(PathBuf::from("/b.png"), Some(other), true);

        assert_eq!(
            search.update(&db, &mut prints, true, 10.0),
            Some(RESEARCH_SECONDS)
        );
        let State::Ready(found) = search.state() else {
            panic!("not searched")
        };
        assert_eq!(found.rows.len(), 1);
        assert_eq!(found.rows[0].tags, ["x"]);
        assert_eq!(search.dimensions(), Some((8, 6)));

        // Not yet time to search again; then it is; then indexing is over.
        assert_eq!(search.update(&db, &mut prints, true, 10.5), Some(0.5));
        assert_eq!(
            search.update(&db, &mut prints, true, 11.0),
            Some(RESEARCH_SECONDS)
        );
        assert_eq!(search.update(&db, &mut prints, false, 11.2), None);
        assert_eq!(search.update(&db, &mut prints, false, 20.0), None);
    }

    #[test]
    fn a_missing_file_fails_the_search() {
        let (db, _) = db_with_print(0);
        let mut prints = Fingerprinter::new(no_notify());
        let mut search = SimilarSearch::new(PathBuf::from("/nowhere/missing.png"), None, false);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while matches!(search.state(), State::Waiting) && std::time::Instant::now() < deadline {
            prints.collect();
            search.update(&db, &mut prints, false, 0.0);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(matches!(search.state(), State::Failed(_)));
    }
}
