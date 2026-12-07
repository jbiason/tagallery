// Tagallery: an image gallery that sorts pictures by tags.
// Copyright (C) 2026 Julio Biason
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Images waiting to be added, handled one at a time (each is asked for its
//! tags in turn), with a running count of what happened to them.

use std::collections::VecDeque;

use crate::library::ScanCandidate;

/// What happened to the queue's current image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handled {
    Added,
    /// Added in place of a similar library image.
    Replaced,
    /// Deleted instead of added.
    Deleted,
    Skipped,
}

#[derive(Debug)]
pub struct AddQueue {
    current: ScanCandidate,
    rest: VecDeque<ScanCandidate>,
    total: usize,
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
        match handled {
            Handled::Added => self.added += 1,
            Handled::Replaced => self.replaced += 1,
            Handled::Deleted => self.deleted += 1,
            Handled::Skipped => {}
        }
        match self.rest.pop_front() {
            Some(next) => {
                self.current = next;
                true
            }
            None => false,
        }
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

        assert!(queue.advance(Handled::Added));
        assert!(queue.advance(Handled::Skipped));
        assert_eq!(queue.position(), (3, 4));
        assert_eq!(queue.cancelled_summary(), "Added 1 image(s); 2 not added.");
        assert!(queue.advance(Handled::Replaced));
        assert!(queue.upcoming().is_none());
        assert!(!queue.advance(Handled::Deleted));
        assert_eq!(queue.summary(), "Added 1 image(s), replaced 1, deleted 1");
    }
}
