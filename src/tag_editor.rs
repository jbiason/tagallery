// Tagallery: an image gallery that sorts pictures by tags.
// Copyright (C) 2026 Julio Biason
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Toolkit-agnostic state for editing an image's tag list with
//! auto-completion. The UI renders it and forwards keys/clicks.
//!
//! Suggestions are existing tags whose name contains the typed text (names
//! starting with it first, then by usage), or every tag while nothing is
//! typed. If the typed text isn't exactly an existing tag, a "create" entry
//! comes first, so new tags are possible but never created by accident: the
//! best existing match is highlighted, and ↑ reaches the create entry.
//!
//! Typing `category:tag` (or `category: tag`) matches on the tag part, and
//! whichever tag is then picked is put in that category when saved (see
//! [`crate::categories`]): such tags are kept as `category:tag`. Tags whose
//! name has a `:` are kept as `:name` (see [`categories::typed`]).

use crate::Result;
use crate::categories;
use crate::db::{Database, TagCount};

/// `text` without any `category:` in front.
fn tag_part(text: &str) -> &str {
    text.split_once(':').map_or(text, |(_, tag)| tag)
}

/// The `category` in a typed `category:tag`, normalized; `None` if there's
/// none or it's blank.
fn category_part(text: &str) -> Option<String> {
    let (category, _) = text.split_once(':')?;
    let category = category.trim().to_lowercase();
    (!category.is_empty()).then_some(category)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Suggestion {
    /// An existing tag and how many images carry it.
    Existing { name: String, count: u64 },
    /// Create a new tag with exactly the typed text (as `category:tag` if
    /// a category was typed). Also offered to move an already chosen tag to
    /// the typed category.
    Create(String),
}

impl Suggestion {
    pub fn name(&self) -> &str {
        match self {
            Suggestion::Existing { name, .. } | Suggestion::Create(name) => name,
        }
    }
}

/// Indices of the tags whose name contains `query` (case-insensitive):
/// names starting with it first, then the others, each group in the given
/// order. An empty query matches everything. A `category:` typed in front
/// is ignored.
pub fn matching(tags: &[TagCount], query: &str) -> Vec<usize> {
    let query = tag_part(query).trim().to_lowercase();
    let names: Vec<String> = tags.iter().map(|t| t.tag.name.to_lowercase()).collect();
    let prefix = (0..tags.len()).filter(|&n| names[n].starts_with(&query));
    let inside =
        (0..tags.len()).filter(|&n| !names[n].starts_with(&query) && names[n].contains(&query));
    prefix.chain(inside).collect()
}

#[derive(Debug, Default)]
pub struct TagEditor {
    tags: Vec<String>,
    input: String,
    suggestions: Vec<Suggestion>,
    highlighted: Option<usize>,
    /// Input the current suggestions were computed for.
    queried: Option<String>,
    /// The category typed in that input (`category:tag`), if any.
    category: Option<String>,
    /// Every tag in the library, most used first (loaded once).
    all: Option<Vec<TagCount>>,
}

impl TagEditor {
    /// Starts with the library tags named `names` (as stored, no
    /// categories in them).
    pub fn from_names<S: AsRef<str>>(names: impl IntoIterator<Item = S>) -> Self {
        Self::new(names.into_iter().map(|n| categories::typed(n.as_ref())))
    }

    /// Starts with typed tags (`category:tag` allowed), e.g. from a `.tag`
    /// file.
    pub fn new<S: Into<String>>(tags: impl IntoIterator<Item = S>) -> Self {
        let mut editor = Self::default();
        for tag in tags {
            editor.add(&tag.into());
        }
        editor
    }

    /// The chosen tags, in the order they were added; `category:tag` for
    /// those to be put in a category.
    pub fn tags(&self) -> &[String] {
        &self.tags
    }

    pub fn tag_refs(&self) -> Vec<&str> {
        self.tags.iter().map(String::as_str).collect()
    }

    /// The text being typed. After changing it, call [`Self::refresh`].
    pub fn input_mut(&mut self) -> &mut String {
        &mut self.input
    }

    pub fn input(&self) -> &str {
        &self.input
    }

    pub fn suggestions(&self) -> &[Suggestion] {
        &self.suggestions
    }

    /// The suggestion Enter would take. Nothing is highlighted while the
    /// input is empty, until ↑/↓ is pressed.
    pub fn highlighted(&self) -> Option<usize> {
        self.highlighted.filter(|&i| i < self.suggestions.len())
    }

    /// Recomputes suggestions if the input changed since the last call.
    pub fn refresh(&mut self, db: &Database) -> Result<()> {
        let typed = self.input.trim();
        if self.queried.as_deref() == Some(typed) {
            return Ok(());
        }
        let typed = typed.to_owned();
        if self.all.is_none() {
            let mut all = db.all_tags()?;
            all.sort_by(|a, b| {
                b.count
                    .cmp(&a.count)
                    .then_with(|| a.tag.name.cmp(&b.tag.name))
            });
            self.all = Some(all);
        }
        let all = self.all.as_deref().unwrap_or_default();
        let category = category_part(&typed);
        let tag = tag_part(&typed).trim().to_lowercase();
        let exact = all.iter().any(|t| t.tag.name.to_lowercase() == tag);
        let chosen = self.contains(&tag);

        self.suggestions.clear();
        // A blank tag can't be created.
        if categories::split(&typed).is_ok()
            && ((!exact && !chosen) || (category.is_some() && chosen))
        {
            let entry = categories::join(category.as_deref(), &tag);
            self.suggestions.push(Suggestion::Create(entry));
        }
        self.category = category;
        let first_existing = self.suggestions.len();
        for index in matching(all, &typed) {
            let tc = &all[index];
            if !self.contains(&tc.tag.name) {
                self.suggestions.push(Suggestion::Existing {
                    name: tc.tag.name.clone(),
                    count: tc.count,
                });
            }
        }
        self.highlighted = match () {
            _ if typed.is_empty() || self.suggestions.is_empty() => None,
            _ if first_existing < self.suggestions.len() => Some(first_existing),
            _ => Some(0),
        };
        self.queried = Some(typed);
        Ok(())
    }

    pub fn highlight_next(&mut self) {
        let n = self.suggestions.len();
        if n > 0 {
            self.highlighted = Some(self.highlighted().map_or(0, |h| (h + 1) % n));
        }
    }

    pub fn highlight_previous(&mut self) {
        let n = self.suggestions.len();
        if n > 0 {
            self.highlighted = Some(self.highlighted().map_or(n - 1, |h| (h + n - 1) % n));
        }
    }

    /// Enter: adds the highlighted suggestion and clears the input.
    /// Returns whether a tag was added.
    pub fn commit(&mut self) -> bool {
        match self.highlighted() {
            Some(i) => self.accept(i),
            None => false,
        }
    }

    /// Adds suggestion `index` (e.g. clicked) and clears the input.
    pub fn accept(&mut self, index: usize) -> bool {
        let name = match self.suggestions.get(index) {
            Some(Suggestion::Existing { name, .. }) => {
                categories::join(self.category.as_deref(), name)
            }
            Some(Suggestion::Create(entry)) => entry.clone(),
            None => return false,
        };
        self.clear_input();
        self.add(&name)
    }

    /// Tab: completes the input to the highlighted existing tag's name.
    pub fn complete(&mut self) {
        if let Some(Suggestion::Existing { name, .. }) =
            self.highlighted().map(|i| &self.suggestions[i])
        {
            self.input = match &self.category {
                Some(category) => categories::label(Some(category), name),
                None => categories::typed(name),
            };
        }
    }

    /// Adds a tag (or `category:tag`), lowercased, unless it's blank or
    /// already present. A tag already present with a category given takes
    /// that category instead.
    pub fn add(&mut self, entry: &str) -> bool {
        let Ok((category, tag)) = categories::split(entry) else {
            return false;
        };
        let entry = categories::join(category.as_deref(), &tag);
        match self.tags.iter().position(|t| tag_part(t) == tag) {
            Some(i) if category.is_some() && self.tags[i] != entry => self.tags[i] = entry,
            Some(_) => return false,
            None => self.tags.push(entry),
        }
        self.queried = None; // suggestions must exclude it now
        true
    }

    pub fn remove(&mut self, index: usize) {
        if index < self.tags.len() {
            self.tags.remove(index);
            self.queried = None;
        }
    }

    /// Backspace on an empty input removes the last tag.
    pub fn remove_last(&mut self) {
        if self.tags.pop().is_some() {
            self.queried = None;
        }
    }

    fn clear_input(&mut self) {
        self.input.clear();
        self.queried = None;
    }

    /// Whether the tag named `name` (no category) is chosen.
    fn contains(&self, name: &str) -> bool {
        let name = name.to_lowercase();
        self.tags.iter().any(|t| tag_part(t) == name)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn db() -> Database {
        let mut db = Database::open_in_memory().unwrap();
        db.add_image(Path::new("/1"), &["cat", "car"]).unwrap();
        db.add_image(Path::new("/2"), &["cat", "cute"]).unwrap();
        db
    }

    fn typed(editor: &mut TagEditor, db: &Database, text: &str) {
        *editor.input_mut() = text.to_owned();
        editor.refresh(db).unwrap();
    }

    fn names(editor: &TagEditor) -> Vec<String> {
        editor
            .suggestions()
            .iter()
            .map(|s| match s {
                Suggestion::Existing { name, .. } => name.clone(),
                Suggestion::Create(name) => format!("+{name}"),
            })
            .collect()
    }

    #[test]
    fn suggests_create_first_with_best_match_highlighted() {
        let db = db();
        let mut e = TagEditor::default();
        typed(&mut e, &db, "ca");
        assert_eq!(names(&e), ["+ca", "cat", "car"]);
        assert_eq!(e.highlighted(), Some(1));
        typed(&mut e, &db, "CAT");
        assert_eq!(
            names(&e),
            ["cat"],
            "exact match (any case) offers no create"
        );
        typed(&mut e, &db, "zzz");
        assert_eq!(names(&e), ["+zzz"]);
        assert_eq!(e.highlighted(), Some(0));
    }

    #[test]
    fn matches_inside_names_after_prefix_matches() {
        let mut db = db();
        db.add_image(Path::new("/3"), &["scattered", "tabby"])
            .unwrap();
        let mut e = TagEditor::default();
        typed(&mut e, &db, "at");
        assert_eq!(names(&e), ["+at", "cat", "scattered"]);
        typed(&mut e, &db, "t");
        assert_eq!(names(&e), ["+t", "tabby", "cat", "cute", "scattered"]);
    }

    #[test]
    fn empty_input_lists_everything_without_highlight() {
        let db = db();
        let mut e = TagEditor::new(["car"]);
        typed(&mut e, &db, "  ");
        assert_eq!(
            names(&e),
            ["cat", "cute"],
            "most used first, chosen ones left out"
        );
        assert_eq!(e.highlighted(), None);
        assert!(!e.commit(), "Enter on empty input adds nothing");
        e.highlight_next();
        assert_eq!(e.highlighted(), Some(0));
    }

    #[test]
    fn enter_adds_highlighted_and_clears() {
        let db = db();
        let mut e = TagEditor::default();
        typed(&mut e, &db, "ca");
        assert!(e.commit());
        assert_eq!(e.tags(), ["cat"]);
        assert_eq!(e.input(), "");

        typed(&mut e, &db, "ca");
        assert_eq!(names(&e), ["+ca", "car"], "chosen tags aren't suggested");
        e.highlight_previous();
        assert!(e.commit());
        assert_eq!(e.tags(), ["cat", "ca"]);
    }

    #[test]
    fn highlight_wraps() {
        let db = db();
        let mut e = TagEditor::default();
        typed(&mut e, &db, "c");
        assert_eq!(names(&e), ["+c", "cat", "car", "cute"]);
        assert_eq!(e.highlighted(), Some(1));
        e.highlight_previous();
        e.highlight_previous();
        assert_eq!(e.highlighted(), Some(3));
        e.highlight_next();
        assert_eq!(e.highlighted(), Some(0));
    }

    #[test]
    fn matching_puts_prefix_matches_first() {
        use crate::db::{Tag, TagId};
        let tags: Vec<TagCount> = ["seaside", "beach", "Sea", "sunset", "overseas"]
            .iter()
            .enumerate()
            .map(|(n, name)| TagCount {
                tag: Tag {
                    id: TagId(n as i64),
                    name: (*name).into(),
                },
                count: 1,
            })
            .collect();
        assert_eq!(matching(&tags, " SEA "), [0, 2, 4]);
        assert_eq!(matching(&tags, "").len(), 5);
        assert!(matching(&tags, "zzz").is_empty());
    }

    #[test]
    fn tab_completes_without_adding() {
        let db = db();
        let mut e = TagEditor::default();
        typed(&mut e, &db, "cu");
        e.complete();
        assert_eq!(e.input(), "cute");
        assert!(e.tags().is_empty());
    }

    #[test]
    fn typed_category_matches_on_the_tag_and_is_kept() {
        let db = db();
        let mut e = TagEditor::default();
        typed(&mut e, &db, "Pets: ca");
        assert_eq!(names(&e), ["+pets:ca", "cat", "car"]);
        e.complete();
        assert_eq!(e.input(), "pets: cat");
        typed(&mut e, &db, "pets:ca");
        assert!(e.commit());
        assert_eq!(e.tags(), ["pets:cat"]);

        // An existing name with a category typed: no create entry.
        typed(&mut e, &db, "x: cute");
        assert_eq!(names(&e), ["cute"]);
        // A chosen tag can be moved to another category.
        typed(&mut e, &db, "animals:cat");
        assert_eq!(names(&e), ["+animals:cat"]);
        assert!(e.commit());
        assert_eq!(e.tags(), ["animals:cat"]);
        // But not uncategorized by typing it bare.
        assert!(!e.add("cat"));
        // Nothing to create yet; every tag is listed, to pick one for it.
        typed(&mut e, &db, "source:");
        assert!(!names(&e).iter().any(|n| n.starts_with('+')));
    }

    #[test]
    fn tags_with_colons_survive_editing() {
        let mut db = db();
        db.add_image(Path::new("/3"), &[":16:9"]).unwrap();
        let mut e = TagEditor::from_names(["16:9", "cat"]);
        assert_eq!(e.tags(), [":16:9", "cat"]);
        assert!(!e.add(":16:9"), "already there");
        assert!(e.add("aspect: 16:9"));
        assert_eq!(e.tags(), ["aspect:16:9", "cat"]);

        let mut e = TagEditor::default();
        typed(&mut e, &db, "16");
        assert_eq!(names(&e), ["+16", "16:9"]);
        e.complete();
        assert_eq!(e.input(), ":16:9", "read back as that tag, not 16 → 9");
        typed(&mut e, &db, "16");
        assert!(e.commit());
        assert_eq!(e.tags(), [":16:9"]);
    }

    #[test]
    fn add_and_remove() {
        let mut e = TagEditor::new(["a", "B", "b", " "]);
        assert_eq!(e.tags(), ["a", "b"]);
        e.remove_last();
        e.remove(0);
        assert!(e.tags().is_empty());
        e.remove_last(); // no-op
    }
}
