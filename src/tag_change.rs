// Tagallery: an image gallery that sorts pictures by tags.
// Copyright (C) 2026 Julio Biason
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Changing a tag: a new name renames it; the name of another tag moves the
//! tag's images there and deletes it ([`plan`] decides which, and explains
//! it; [`crate::library::Library::change_tag`] does it). A tag can also be
//! deleted, which takes it off its images.

use crate::db::{TagCount, TagId};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TagChange {
    /// Give `tag` a new name (possibly only its case).
    Rename { tag: TagId, new_name: String },
    /// Move `from`'s images to the existing tag named `into`, and delete
    /// `from`.
    Merge { from: TagId, into: String },
    /// Take `tag` (named `name`) off its images, and delete it.
    Delete { tag: TagId, name: String },
}

impl TagChange {
    /// For the user, once it's done.
    pub fn done_message(&self) -> String {
        match self {
            TagChange::Rename { new_name, .. } => format!("Renamed tag to “{new_name}”."),
            TagChange::Merge { into, .. } => format!("Changed tag to the existing “{into}”."),
            TagChange::Delete { name, .. } => format!("Deleted tag “{name}”."),
        }
    }
}

/// A change and what it will do, in words for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub change: TagChange,
    pub description: String,
}

/// What changing `tag` to `name` would do, given all the library's `tags`;
/// or, as `Err`, why it can't be done (in words for the user).
pub fn plan(tags: &[TagCount], tag: Option<TagId>, name: &str) -> Result<Plan, String> {
    let Some(tag) = tag.and_then(|id| tags.iter().find(|t| t.tag.id == id)) else {
        return Err("Choose a tag.".into());
    };
    let name = name.trim();
    if name.is_empty() {
        return Err("Enter a name.".into());
    }
    if name.contains(':') {
        return Err(
            "Tag names can't contain “:”. Use the Categories window to put a tag in a category."
                .into(),
        );
    }
    let images = |n: u64| format!("{n} image{}", if n == 1 { "" } else { "s" });
    // Tag names are compared without case, like the database does.
    let existing = tags.iter().find(|t| t.tag.name.eq_ignore_ascii_case(name));
    match existing {
        Some(other) if other.tag.id != tag.tag.id => Ok(Plan {
            change: TagChange::Merge {
                from: tag.tag.id,
                into: name.to_owned(),
            },
            description: format!(
                "Changing tag “{}” to the existing “{}”: its {} join “{}”, and “{}” is deleted.",
                tag.tag.name,
                other.tag.name,
                images(tag.count),
                other.tag.name,
                tag.tag.name
            ),
        }),
        _ if name == tag.tag.name => Err("That's the current name.".into()),
        _ => Ok(Plan {
            change: TagChange::Rename {
                tag: tag.tag.id,
                new_name: name.to_owned(),
            },
            description: format!(
                "Renaming tag “{}” to “{name}” ({}).",
                tag.tag.name,
                images(tag.count)
            ),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Tag;

    fn tags() -> Vec<TagCount> {
        let tag = |id, name: &str, count| TagCount {
            tag: Tag {
                id: TagId(id),
                name: name.into(),
            },
            count,
        };
        vec![tag(1, "beach", 12), tag(2, "sea", 3), tag(3, "one", 1)]
    }

    #[test]
    fn renames_merges_or_explains_why_not() {
        let tags = tags();
        assert_eq!(plan(&tags, None, "x").unwrap_err(), "Choose a tag.");
        assert_eq!(
            plan(&tags, Some(TagId(1)), "  ").unwrap_err(),
            "Enter a name."
        );
        assert_eq!(
            plan(&tags, Some(TagId(1)), "beach").unwrap_err(),
            "That's the current name."
        );

        let rename = plan(&tags, Some(TagId(3)), " seaside ").unwrap();
        assert_eq!(
            rename.change,
            TagChange::Rename {
                tag: TagId(3),
                new_name: "seaside".into()
            }
        );
        assert_eq!(
            rename.description,
            "Renaming tag “one” to “seaside” (1 image)."
        );

        let merge = plan(&tags, Some(TagId(1)), "Sea").unwrap();
        assert_eq!(
            merge.change,
            TagChange::Merge {
                from: TagId(1),
                into: "Sea".into()
            }
        );
        assert!(
            merge
                .description
                .starts_with("Changing tag “beach” to the existing “sea”: its 12 images")
        );

        // Only the case changes: still this tag, so a rename.
        let case = plan(&tags, Some(TagId(1)), "Beach").unwrap();
        assert_eq!(
            case.change,
            TagChange::Rename {
                tag: TagId(1),
                new_name: "Beach".into()
            }
        );
    }
}
