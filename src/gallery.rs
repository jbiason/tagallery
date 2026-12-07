// Tagallery: an image gallery that sorts pictures by tags.
// Copyright (C) 2026 Julio Biason
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Toolkit-agnostic view state: the active tag filter, the images it matches,
//! related tags, and which image (if any) is opened in full view.

use crate::Result;
use crate::db::{Database, Image, Tag, TagCount, TagId};

#[derive(Debug, Default)]
pub struct Gallery {
    filter: Vec<Tag>,
    images: Vec<Image>,
    related: Vec<TagCount>,
    selected: Option<usize>,
}

impl Gallery {
    pub fn new(db: &Database) -> Result<Self> {
        let mut g = Self::default();
        g.refresh(db)?;
        Ok(g)
    }

    pub fn filter(&self) -> &[Tag] {
        &self.filter
    }

    /// Images matching the current filter, in grid order.
    pub fn images(&self) -> &[Image] {
        &self.images
    }

    /// Tags that can narrow the current filter, most common first.
    pub fn related(&self) -> &[TagCount] {
        &self.related
    }

    /// Related tags whose name contains `query` (case-insensitive), names
    /// starting with it first; otherwise in [`Self::related`] order.
    pub fn related_matching(&self, query: &str) -> Vec<&TagCount> {
        crate::tag_editor::matching(&self.related, query)
            .into_iter()
            .map(|i| &self.related[i])
            .collect()
    }

    pub fn selected_index(&self) -> Option<usize> {
        self.selected
    }

    pub fn selected(&self) -> Option<&Image> {
        self.selected.and_then(|i| self.images.get(i))
    }

    /// Reloads images and related tags from the database. Call after any
    /// change to the data. The opened image stays opened if it still matches;
    /// otherwise the selection moves to the image now at the same position.
    pub fn refresh(&mut self, db: &Database) -> Result<()> {
        // Drop filter tags that were renamed/merged away, and pick up renames.
        if !self.filter.is_empty() {
            let current = db.all_tags()?;
            self.filter = self
                .filter
                .iter()
                .filter_map(|f| {
                    current
                        .iter()
                        .find(|t| t.tag.id == f.id)
                        .map(|t| t.tag.clone())
                })
                .collect();
        }

        let ids = self.filter_ids();
        let previous = self.selected().map(|i| i.id);
        self.images = db.images_with_tags(&ids)?;
        self.related = db.related_tags(&ids)?;
        self.selected = match (previous, self.selected) {
            (Some(id), Some(old)) => self
                .images
                .iter()
                .position(|i| i.id == id)
                .or_else(|| (!self.images.is_empty()).then(|| old.min(self.images.len() - 1))),
            _ => None,
        };
        Ok(())
    }

    pub fn add_filter(&mut self, db: &Database, tag: Tag) -> Result<()> {
        if !self.filter.iter().any(|t| t.id == tag.id) {
            self.filter.push(tag);
            self.selected = None;
            self.refresh(db)?;
        }
        Ok(())
    }

    pub fn remove_filter(&mut self, db: &Database, tag: TagId) -> Result<()> {
        let before = self.filter.len();
        self.filter.retain(|t| t.id != tag);
        if self.filter.len() != before {
            self.selected = None;
            self.refresh(db)?;
        }
        Ok(())
    }

    pub fn clear_filter(&mut self, db: &Database) -> Result<()> {
        self.filter.clear();
        self.selected = None;
        self.refresh(db)
    }

    /// Filters by `tag` alone. Meant for a tag of the open image, which
    /// then stays open (at its place in the new list).
    pub fn filter_only(&mut self, db: &Database, tag: Tag) -> Result<()> {
        self.filter = vec![tag];
        self.refresh(db)
    }

    /// Adds `tag` to the filter. Meant for a tag of the open image, which
    /// then stays open, unlike with [`Self::add_filter`].
    pub fn narrow_filter(&mut self, db: &Database, tag: Tag) -> Result<()> {
        if !self.filter.iter().any(|t| t.id == tag.id) {
            self.filter.push(tag);
            self.refresh(db)?;
        }
        Ok(())
    }

    /// Opens the image at `index` in full view.
    pub fn open(&mut self, index: usize) {
        if index < self.images.len() {
            self.selected = Some(index);
        }
    }

    /// Returns to the grid.
    pub fn close(&mut self) {
        self.selected = None;
    }

    /// Moves to the next image in the filtered list (stops at the end).
    pub fn next(&mut self) {
        if let Some(i) = self.selected
            && i + 1 < self.images.len()
        {
            self.selected = Some(i + 1);
        }
    }

    /// Moves to the previous image in the filtered list (stops at the start).
    pub fn previous(&mut self) {
        if let Some(i) = self.selected {
            self.selected = Some(i.saturating_sub(1));
        }
    }

    fn filter_ids(&self) -> Vec<TagId> {
        self.filter.iter().map(|t| t.id).collect()
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn setup() -> (Database, Gallery) {
        let mut db = Database::open_in_memory().unwrap();
        db.add_image(Path::new("/a.jpg"), &["x"]).unwrap();
        db.add_image(Path::new("/b.jpg"), &["x", "y"]).unwrap();
        db.add_image(Path::new("/c.jpg"), &["y"]).unwrap();
        db.add_image(Path::new("/d.jpg"), &["x"]).unwrap();
        let g = Gallery::new(&db).unwrap();
        (db, g)
    }

    fn tag(db: &Database, name: &str) -> Tag {
        db.tag_by_name(name).unwrap().unwrap()
    }

    fn selected(g: &Gallery) -> Option<String> {
        g.selected().map(|i| i.path.display().to_string())
    }

    #[test]
    fn navigation_respects_filter_and_bounds() {
        let (db, mut g) = setup();
        g.add_filter(&db, tag(&db, "x")).unwrap();
        assert_eq!(g.images().len(), 3);
        g.open(0);
        g.previous();
        assert_eq!(selected(&g).as_deref(), Some("/a.jpg"));
        g.next();
        assert_eq!(selected(&g).as_deref(), Some("/b.jpg"));
        g.next();
        g.next();
        assert_eq!(
            selected(&g).as_deref(),
            Some("/d.jpg"),
            "skips /c.jpg, stops at end"
        );
        g.close();
        assert_eq!(g.selected(), None);
    }

    #[test]
    fn related_tags_follow_filter() {
        let (db, mut g) = setup();
        g.add_filter(&db, tag(&db, "y")).unwrap();
        let related: Vec<_> = g.related().iter().map(|t| t.tag.name.as_str()).collect();
        assert_eq!(related, ["x"]);
        g.remove_filter(&db, tag(&db, "y").id).unwrap();
        assert_eq!(g.images().len(), 4);
    }

    #[test]
    fn filtering_by_a_tag_of_the_open_image_keeps_it_open() {
        let (db, mut g) = setup();
        g.add_filter(&db, tag(&db, "x")).unwrap();
        g.open(1);
        assert_eq!(selected(&g).as_deref(), Some("/b.jpg"));

        g.filter_only(&db, tag(&db, "y")).unwrap();
        assert_eq!(g.filter(), [tag(&db, "y")]);
        assert_eq!(g.images().len(), 2);
        assert_eq!(selected(&g).as_deref(), Some("/b.jpg"));

        g.narrow_filter(&db, tag(&db, "x")).unwrap();
        assert_eq!(g.filter(), [tag(&db, "y"), tag(&db, "x")]);
        assert_eq!(g.images().len(), 1);
        assert_eq!(selected(&g).as_deref(), Some("/b.jpg"));
    }

    #[test]
    fn related_matching_prefers_prefix() {
        let mut db = Database::open_in_memory().unwrap();
        db.add_image(Path::new("/1"), &["sunset", "sun"]).unwrap();
        db.add_image(Path::new("/2"), &["sunset", "beach"]).unwrap();
        db.add_image(Path::new("/3"), &["sunset", "beach", "Unsure"])
            .unwrap();
        let g = Gallery::new(&db).unwrap();
        let names: Vec<_> = g
            .related_matching(" UN ")
            .iter()
            .map(|t| t.tag.name.as_str())
            .collect();
        assert_eq!(names, ["unsure", "sunset", "sun"]);
        assert_eq!(g.related_matching("").len(), 4);
    }

    #[test]
    fn retagging_open_image_out_of_filter_moves_to_neighbour() {
        let (mut db, mut g) = setup();
        g.add_filter(&db, tag(&db, "x")).unwrap();
        g.open(1); // /b.jpg
        let b = g.selected().unwrap().id;
        db.set_tags(b, &["y"]).unwrap();
        g.refresh(&db).unwrap();
        assert_eq!(selected(&g).as_deref(), Some("/d.jpg"));
    }

    #[test]
    fn refresh_follows_tag_renames_and_merges() {
        let (mut db, mut g) = setup();
        let x = tag(&db, "x");
        g.add_filter(&db, x.clone()).unwrap();
        db.rename_tag(x.id, "ex").unwrap();
        g.refresh(&db).unwrap();
        assert_eq!(g.filter()[0].name, "ex");

        db.move_tag(x.id, "y").unwrap();
        g.refresh(&db).unwrap();
        assert!(g.filter().is_empty(), "merged-away tag dropped from filter");
        assert_eq!(g.images().len(), 4);
    }
}
