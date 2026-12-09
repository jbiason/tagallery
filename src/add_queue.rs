// Tagallery: an image gallery that sorts pictures by tags.
// Copyright (C) 2026 Julio Biason
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Images waiting to be added, handled one at a time (each is asked for its
//! tags in turn), with a running count of what happened to them. The images
//! that made it into the library are remembered, so they can be revisited.

use std::collections::VecDeque;
use std::path::PathBuf;

use crate::db::ImageId;
use crate::library::ScanCandidate;

/// What happened to the queue's current image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handled {
    /// Added to the library as this image.
    Added(ImageId),
    /// Added (as this image) in place of a similar library image.
    Replaced(ImageId),
    /// Deleted instead of added.
    Deleted,
    Skipped,
}

/// An image of the queue that is now in the library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Done {
    pub path: PathBuf,
    pub image: ImageId,
    /// Its place in the queue, from 1.
    pub position: usize,
    replaced: bool,
}

#[derive(Debug)]
pub struct AddQueue {
    current: ScanCandidate,
    rest: VecDeque<ScanCandidate>,
    total: usize,
    done: Vec<Done>,
    added: usize,
    replaced: usize,
    deleted: usize,
}

impl AddQueue {
    /// `None` if there's nothing to add.
    pub fn new(candidates: impl IntoIterator<Item = ScanCandidate>) -> Option<Self> {
        let mut rest: VecDeque<_> = candidates.into_iter().collect();
        let total = rest.len();
        let current = rest.pop_front()?;
        Some(Self {
            current,
            rest,
            total,
            done: Vec::new(),
            added: 0,
            replaced: 0,
            deleted: 0,
        })
    }

    /// The image being handled.
    pub fn current(&self) -> &ScanCandidate {
        &self.current
    }

    /// The image after this one, if any.
    pub fn upcoming(&self) -> Option<&ScanCandidate> {
        self.rest.front()
    }

    /// The current image's place in the queue, from 1, and the queue's
    /// length.
    pub fn position(&self) -> (usize, usize) {
        (self.total - self.rest.len(), self.total)
    }

    /// Records what happened to the current image and moves on to the next
    /// one. Returns `false` when there's none left (the queue is done).
    pub fn advance(&mut self, handled: Handled) -> bool {
        let added = match handled {
            Handled::Added(image) => {
                self.added += 1;
                Some((image, false))
            }
            Handled::Replaced(image) => {
                self.replaced += 1;
                Some((image, true))
            }
            Handled::Deleted => {
                self.deleted += 1;
                None
            }
            Handled::Skipped => None,
        };
        if let Some((image, replaced)) = added {
            self.done.push(Done {
                path: self.current.path.clone(),
                image,
                position: self.position().0,
                replaced,
            });
        }
        match self.rest.pop_front() {
            Some(next) => {
                self.current = next;
                true
            }
            None => false,
        }
    }

    /// The images added so far (also in place of others), in queue order.
    pub fn done(&self) -> &[Done] {
        &self.done
    }

    /// Forgets the `index`th of [`Self::done`], which was deleted after all:
    /// it then counts as deleted instead of added.
    pub fn forget(&mut self, index: usize) -> Done {
        let done = self.done.remove(index);
        if done.replaced {
            self.replaced -= 1;
        } else {
            self.added -= 1;
        }
        self.deleted += 1;
        done
    }

    /// "Added 3 image(s), replaced 1, deleted 1".
    pub fn summary(&self) -> String {
        let mut text = format!("Added {} image(s)", self.added);
        if self.replaced > 0 {
            text.push_str(&format!(", replaced {}", self.replaced));
        }
        if self.deleted > 0 {
            text.push_str(&format!(", deleted {}", self.deleted));
        }
        text
    }

    /// The summary when the queue is stopped before the end: the current
    /// image and the ones after it weren't added.
    pub fn cancelled_summary(&self) -> String {
        format!("{}; {} not added.", self.summary(), self.rest.len() + 1)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn candidates(names: &[&str]) -> Vec<ScanCandidate> {
        names
            .iter()
            .map(|n| ScanCandidate {
                path: PathBuf::from(n),
                tags: None,
            })
            .collect()
    }

    #[test]
    fn goes_through_the_images_and_counts() {
        assert!(AddQueue::new(Vec::new()).is_none());
        let mut queue = AddQueue::new(candidates(&["a", "b", "c", "d"])).unwrap();
        assert_eq!(queue.current().path, PathBuf::from("a"));
        assert_eq!(queue.upcoming().unwrap().path, PathBuf::from("b"));
        assert_eq!(queue.position(), (1, 4));

        assert!(queue.advance(Handled::Added(ImageId(10))));
        assert!(queue.advance(Handled::Skipped));
        assert_eq!(queue.position(), (3, 4));
        assert_eq!(queue.cancelled_summary(), "Added 1 image(s); 2 not added.");
        assert!(queue.advance(Handled::Replaced(ImageId(11))));
        assert!(queue.upcoming().is_none());
        assert!(!queue.advance(Handled::Deleted));
        assert_eq!(queue.summary(), "Added 1 image(s), replaced 1, deleted 1");
    }

    #[test]
    fn remembers_what_was_added() {
        let mut queue = AddQueue::new(candidates(&["a", "b", "c", "d"])).unwrap();
        queue.advance(Handled::Added(ImageId(1)));
        queue.advance(Handled::Skipped);
        queue.advance(Handled::Replaced(ImageId(3)));
        let done: Vec<_> = queue
            .done()
            .iter()
            .map(|d| (d.path.clone(), d.image, d.position))
            .collect();
        assert_eq!(
            done,
            [
                (PathBuf::from("a"), ImageId(1), 1),
                (PathBuf::from("c"), ImageId(3), 3)
            ]
        );

        // Deleted after all: no longer listed, counted as deleted.
        assert_eq!(queue.forget(1).image, ImageId(3));
        assert_eq!(queue.done().len(), 1);
        assert_eq!(queue.summary(), "Added 1 image(s), deleted 1");
        queue.forget(0);
        assert_eq!(queue.summary(), "Added 0 image(s), deleted 2");
    }
}
