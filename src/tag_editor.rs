//! Toolkit-agnostic state for editing an image's tag list with
//! auto-completion. The UI renders it and forwards keys/clicks.
//!
//! Suggestions are existing tags matching the typed prefix (most used first).
//! If the typed text isn't exactly an existing tag, a "create" entry is
//! appended so new tags are possible but never created by accident.

use crate::Result;
use crate::db::{Database, normalize_tag};

/// How many existing tags to suggest at most.
pub const MAX_SUGGESTIONS: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Suggestion {
    /// An existing tag and how many images carry it.
    Existing { name: String, count: u64 },
    /// Create a new tag with exactly the typed text.
    Create(String),
}

impl Suggestion {
    pub fn name(&self) -> &str {
        match self {
            Suggestion::Existing { name, .. } | Suggestion::Create(name) => name,
        }
    }
}

#[derive(Debug, Default)]
pub struct TagEditor {
    tags: Vec<String>,
    input: String,
    suggestions: Vec<Suggestion>,
    highlighted: usize,
    /// Input the current suggestions were computed for.
    queried: Option<String>,
}

impl TagEditor {
    pub fn new<S: Into<String>>(tags: impl IntoIterator<Item = S>) -> Self {
        let mut editor = Self::default();
        for tag in tags {
            editor.add(&tag.into());
        }
        editor
    }

    /// The chosen tags, in the order they were added.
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

    pub fn highlighted(&self) -> Option<usize> {
        (!self.suggestions.is_empty()).then_some(self.highlighted)
    }

    /// Recomputes suggestions if the input changed since the last call.
    pub fn refresh(&mut self, db: &Database) -> Result<()> {
        let typed = self.input.trim();
        if self.queried.as_deref() == Some(typed) {
            return Ok(());
        }
        self.queried = Some(typed.to_owned());
        self.suggestions.clear();
        self.highlighted = 0;
        if typed.is_empty() {
            return Ok(());
        }
        let typed_lower = typed.to_lowercase();
        let mut exact = false;
        for tc in db.complete_tag(typed, MAX_SUGGESTIONS + self.tags.len())? {
            exact |= tc.tag.name.to_lowercase() == typed_lower;
            if !self.contains(&tc.tag.name) && self.suggestions.len() < MAX_SUGGESTIONS {
                self.suggestions.push(Suggestion::Existing { name: tc.tag.name, count: tc.count });
            }
        }
        if !exact && !self.contains(typed) {
            self.suggestions.push(Suggestion::Create(typed_lower));
        }
        Ok(())
    }

    pub fn highlight_next(&mut self) {
        if !self.suggestions.is_empty() {
            self.highlighted = (self.highlighted + 1) % self.suggestions.len();
        }
    }

    pub fn highlight_previous(&mut self) {
        if !self.suggestions.is_empty() {
            let n = self.suggestions.len();
            self.highlighted = (self.highlighted + n - 1) % n;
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
        let Some(name) = self.suggestions.get(index).map(|s| s.name().to_owned()) else {
            return false;
        };
        self.clear_input();
        self.add(&name)
    }

    /// Tab: completes the input to the highlighted existing tag's name.
    pub fn complete(&mut self) {
        if let Some(Suggestion::Existing { name, .. }) = self.highlighted().map(|i| &self.suggestions[i]) {
            self.input = name.clone();
        }
    }

    /// Adds a tag, lowercased, unless it's blank or already present.
    pub fn add(&mut self, name: &str) -> bool {
        let Ok(name) = normalize_tag(name) else { return false };
        if self.contains(&name) {
            return false;
        }
        self.tags.push(name);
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

    fn contains(&self, name: &str) -> bool {
        let name = name.to_lowercase();
        self.tags.iter().any(|t| t.to_lowercase() == name)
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
    fn suggests_existing_then_create() {
        let db = db();
        let mut e = TagEditor::default();
        typed(&mut e, &db, "ca");
        assert_eq!(names(&e), ["cat", "car", "+ca"]);
        typed(&mut e, &db, "CAT");
        assert_eq!(names(&e), ["cat"], "exact match (any case) offers no create");
        typed(&mut e, &db, "  ");
        assert!(e.suggestions().is_empty());
        assert_eq!(e.highlighted(), None);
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
        assert_eq!(names(&e), ["car", "+ca"], "chosen tags aren't suggested");
        e.highlight_next();
        assert!(e.commit());
        assert_eq!(e.tags(), ["cat", "ca"]);
    }

    #[test]
    fn highlight_wraps() {
        let db = db();
        let mut e = TagEditor::default();
        typed(&mut e, &db, "c");
        assert_eq!(names(&e), ["cat", "car", "cute", "+c"]);
        e.highlight_previous();
        assert_eq!(e.highlighted(), Some(3));
        e.highlight_next();
        assert_eq!(e.highlighted(), Some(0));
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
    fn add_and_remove() {
        let mut e = TagEditor::new(["a", "B", "b", " "]);
        assert_eq!(e.tags(), ["a", "b"]);
        e.remove_last();
        e.remove(0);
        assert!(e.tags().is_empty());
        e.remove_last(); // no-op
    }
}
