// Tagallery: an image gallery that sorts pictures by tags.
// Copyright (C) 2026 Julio Biason
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Tag categories: each tag can belong to one category (e.g. "camera",
//! "gopro" and "phone" in "source"), which may have a colour. Tags are then
//! shown as "source: camera", in that colour; searching still goes by the
//! tag's own name.
//!
//! Categories belong to tag *names*, kept in the database only (not in the
//! `.tag` sidecars). Where tags are typed, `source:drone` (or
//! `source: drone`) means the tag "drone" in the category "source".

use std::collections::HashMap;

use crate::db::{Category, Database, normalize_name, normalize_tag};
use crate::{Error, Result};

/// A colour as red, green, blue.
pub type Rgb = [u8; 3];

/// Splits a typed tag into its category (if any) and the tag, both
/// normalized like tags are: `"Source: Drone"` → `(Some("source"),
/// "drone")`. A blank category (`":drone"`) is no category. Fails if the
/// tag part is empty or still has a `:`.
pub fn split(entry: &str) -> Result<(Option<String>, String)> {
    match entry.split_once(':') {
        Some((category, tag)) => {
            let category = normalize_name(category);
            let tag = normalize_tag(tag)?;
            Ok(((!category.is_empty()).then_some(category), tag))
        }
        None => Ok((None, normalize_tag(entry)?)),
    }
}

/// The typed form of a tag in `category`: `source:drone`.
pub fn join(category: Option<&str>, tag: &str) -> String {
    match category {
        Some(category) => format!("{category}:{tag}"),
        None => tag.to_owned(),
    }
}

/// How a tag in `category` is shown: `source: drone`.
pub fn label(category: Option<&str>, tag: &str) -> String {
    match category {
        Some(category) => format!("{category}: {tag}"),
        None => tag.to_owned(),
    }
}

/// Category names are normalized like tags: trimmed, lowercased, no `:`.
pub fn normalize_category(name: &str) -> Result<String> {
    let name = normalize_name(name);
    if name.is_empty() {
        return Err(Error::EmptyCategory);
    }
    if name.contains(':') {
        return Err(Error::ColonInName(name));
    }
    Ok(name)
}

pub(crate) fn rgb_to_int([r, g, b]: Rgb) -> i64 {
    (i64::from(r) << 16) | (i64::from(g) << 8) | i64::from(b)
}

pub(crate) fn int_to_rgb(n: i64) -> Rgb {
    [(n >> 16) as u8, (n >> 8) as u8, n as u8]
}

/// Black or white, whichever reads better on `background`.
pub fn text_on(background: Rgb) -> Rgb {
    // Relative luminance (sRGB, linearized), against the point where black
    // and white text have the same contrast.
    let linear = |c: u8| {
        let c = f64::from(c) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let [r, g, b] = background.map(linear);
    let luminance = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    if luminance > 0.179 {
        [0, 0, 0]
    } else {
        [255, 255, 255]
    }
}

/// How to show a tag: its label and its category's colour.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    pub label: String,
    pub color: Option<Rgb>,
}

/// A snapshot of the library's categories, for showing tags.
#[derive(Debug, Clone, Default)]
pub struct Categories {
    list: Vec<Category>,
    /// Tag name → index in `list`.
    by_tag: HashMap<String, usize>,
}

impl Categories {
    pub fn load(db: &Database) -> Result<Self> {
        let list = db.categories()?;
        let index: HashMap<_, _> = list.iter().enumerate().map(|(i, c)| (c.id, i)).collect();
        let by_tag = db
            .tag_categories()?
            .into_iter()
            .filter_map(|(tag, id)| Some((tag.to_lowercase(), *index.get(&id)?)))
            .collect();
        Ok(Self { list, by_tag })
    }

    /// All categories, alphabetically.
    pub fn list(&self) -> &[Category] {
        &self.list
    }

    /// The category the tag named `tag` is in.
    pub fn of(&self, tag: &str) -> Option<&Category> {
        self.by_tag.get(&tag.to_lowercase()).map(|&i| &self.list[i])
    }

    pub fn by_name(&self, name: &str) -> Option<&Category> {
        let name = name.to_lowercase();
        self.list.iter().find(|c| c.name == name)
    }

    /// How to show `entry`: a tag name, or a typed `category:tag` (whose
    /// category may not exist yet).
    pub fn show(&self, entry: &str) -> Shown {
        match split(entry) {
            Ok((Some(category), tag)) => Shown {
                label: label(Some(&category), &tag),
                color: self.by_name(&category).and_then(|c| c.color),
            },
            Ok((None, tag)) => self.show_tag(&tag),
            Err(_) => self.show_tag(entry),
        }
    }

    /// How to show the existing tag named `tag`.
    pub fn show_tag(&self, tag: &str) -> Shown {
        let category = self.of(tag);
        Shown {
            label: label(category.map(|c| c.name.as_str()), tag),
            color: category.and_then(|c| c.color),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn splits_typed_tags() {
        let some = |c: &str, t: &str| (Some(c.to_owned()), t.to_owned());
        assert_eq!(split("Source: Drone").unwrap(), some("source", "drone"));
        assert_eq!(split("source:drone").unwrap(), some("source", "drone"));
        assert_eq!(split(" drone ").unwrap(), (None, "drone".to_owned()));
        assert_eq!(split(":drone").unwrap(), (None, "drone".to_owned()));
        assert!(matches!(split("source:"), Err(Error::EmptyTag)));
        assert!(matches!(split("a:b:c"), Err(Error::ColonInName(_))));
    }

    #[test]
    fn colours_round_trip() {
        assert_eq!(int_to_rgb(rgb_to_int([1, 128, 255])), [1, 128, 255]);
        assert_eq!(text_on([255, 255, 0]), [0, 0, 0]);
        assert_eq!(text_on([0, 0, 128]), [255, 255, 255]);
    }

    #[test]
    fn typed_category_is_created_and_assigned() {
        let mut db = Database::open_in_memory().unwrap();
        db.add_image(Path::new("/a.jpg"), &["Source: GoPro", "beach"])
            .unwrap();
        let names: Vec<_> = db
            .tags_of(crate::db::ImageId(1))
            .unwrap()
            .into_iter()
            .map(|t| t.name)
            .collect();
        assert_eq!(names, ["beach", "gopro"]);
        let cats = Categories::load(&db).unwrap();
        assert_eq!(cats.show("gopro").label, "source: gopro");
        assert_eq!(cats.show("beach").label, "beach");
        // Typed again with another category: moves it.
        db.add_image(Path::new("/b.jpg"), &["gear:gopro"]).unwrap();
        let cats = Categories::load(&db).unwrap();
        assert_eq!(cats.show_tag("gopro").label, "gear: gopro");
        assert_eq!(cats.list().len(), 2);
    }

    #[test]
    fn category_survives_unused_tag_and_rename() {
        let mut db = Database::open_in_memory().unwrap();
        let red = db.add_category("source", Some([255, 0, 0])).unwrap();
        db.add_image(Path::new("/a.jpg"), &["phone"]).unwrap();
        db.set_tag_category(&["phone"], Some(red)).unwrap();
        // The only image goes, and the tag with it; the category stays.
        db.set_tags(crate::db::ImageId(1), &["other"]).unwrap();
        db.set_tags(crate::db::ImageId(1), &["phone"]).unwrap();
        let cats = Categories::load(&db).unwrap();
        assert_eq!(
            cats.show("phone"),
            Shown {
                label: "source: phone".into(),
                color: Some([255, 0, 0])
            }
        );
        let phone = db.tag_by_name("phone").unwrap().unwrap().id;
        db.rename_tag(phone, "mobile").unwrap();
        let cats = Categories::load(&db).unwrap();
        assert_eq!(cats.show("mobile").label, "source: mobile");
        assert_eq!(cats.show("phone").label, "phone");
    }

    #[test]
    fn merging_keeps_the_target_category() {
        let mut db = Database::open_in_memory().unwrap();
        db.add_image(Path::new("/a.jpg"), &["source:phone"])
            .unwrap();
        db.add_image(Path::new("/b.jpg"), &["camera"]).unwrap();
        let phone = db.tag_by_name("phone").unwrap().unwrap().id;
        db.move_tag(phone, "camera").unwrap();
        let cats = Categories::load(&db).unwrap();
        assert_eq!(cats.show("camera").label, "camera");
        // "phone" is gone, its category with it.
        db.add_image(Path::new("/c.jpg"), &["phone"]).unwrap();
        assert_eq!(Categories::load(&db).unwrap().show("phone").label, "phone");
    }

    #[test]
    fn deleting_a_category_uncategorizes_its_tags() {
        let mut db = Database::open_in_memory().unwrap();
        db.add_image(Path::new("/a.jpg"), &["source:phone"])
            .unwrap();
        let source = db.categories().unwrap()[0].id;
        assert!(matches!(
            db.add_category(" SOURCE ", None),
            Err(Error::CategoryExists(_))
        ));
        db.delete_category(source).unwrap();
        assert_eq!(Categories::load(&db).unwrap().show("phone").label, "phone");
        assert!(db.tag_categories().unwrap().is_empty());
    }
}
