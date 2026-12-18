// Tagallery: an image gallery that sorts pictures by tags.
// Copyright (C) 2026 Julio Biason
// SPDX-License-Identifier: AGPL-3.0-or-later

//! High-level operations that keep the database and the on-disk sidecar files
//! (`.tmb_*` thumbnails, `.*.tag` tag lists) in sync. Front ends should go
//! through [`Library`] for anything that modifies data; read-only queries can
//! use [`Library::db`] directly.
//!
//! Images must live in the library *root* (the database file's folder) or
//! below it. Paths are resolved (symlinks, `..`) before that check and are
//! stored resolved, so an image reached through a link is only added once.

use std::fs;
use std::path::{Path, PathBuf};

use image::DynamicImage;

use crate::categories::{Categories, Rgb};
use crate::db::{CategoryId, Database, Image, ImageId, Tag, TagId};
use crate::similar::Fingerprint;
use crate::tag_change::TagChange;
use crate::{Error, Result, picture, similar, tagfile, thumbs};

/// File extensions recognised as images (lowercase).
pub const IMAGE_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "webp", "gif", "bmp", "tif", "tiff"];

/// An image found by [`Library::scan`] or [`Library::candidates`] that isn't
/// in the library yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanCandidate {
    pub path: PathBuf,
    /// Tags from the image's `.tag` file, if it has one.
    pub tags: Option<Vec<String>>,
}

/// Work for adding an image done ahead of time, e.g. in the background
/// while its tags are being chosen, so adding it doesn't have to decode it
/// again. Whatever is missing is computed when the image is added.
#[derive(Debug, Clone, Default)]
pub struct Prepared {
    /// From [`similar::fingerprint_with_thumbnail`].
    pub fingerprint: Option<Fingerprint>,
    /// From [`thumbs::generate`]; written as the `.tmb_` file.
    pub thumbnail: Option<DynamicImage>,
}

/// How [`Library::delete`] gets rid of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Removal {
    /// Into the desktop's trash, from where it can be restored.
    Trash,
    /// Deleted for good.
    Permanent,
}

impl Removal {
    /// For the user, after [`Library::delete`] removed `path`.
    pub fn deleted_message(self, path: &Path) -> String {
        let name = file_name(path);
        match self {
            Removal::Trash => format!("Moved {name} to the trash."),
            Removal::Permanent => format!("Deleted {name}."),
        }
    }

    /// For the user, after [`Library::replace`] put `incoming` in place of
    /// `existing` (`None` if its path wasn't known).
    pub fn replaced_message(self, existing: Option<&Path>, incoming: &Path) -> String {
        let new_name = file_name(incoming);
        let Some(existing) = existing else {
            return format!("Added {new_name} in place of the library's similar image.");
        };
        let old_name = file_name(existing);
        match self {
            Removal::Trash => format!("Replaced {old_name} (now in the trash) with {new_name}."),
            Removal::Permanent => format!("Replaced {old_name} (deleted) with {new_name}."),
        }
    }
}

fn file_name(path: &Path) -> std::borrow::Cow<'_, str> {
    path.file_name().unwrap_or_default().to_string_lossy()
}

/// Result of [`Library::candidates`].
#[derive(Debug, Default)]
pub struct Candidates {
    /// Images not in the library yet.
    pub candidates: Vec<ScanCandidate>,
    /// Images already in the library.
    pub known: Vec<PathBuf>,
    /// Missing files and files that aren't supported images.
    pub unsupported: Vec<PathBuf>,
    /// Images outside the library root (see [`Library::root`]).
    pub outside: Vec<PathBuf>,
}

impl Candidates {
    /// What was left out and why, for the user (`root`: the library
    /// folder); `None` if nothing was. Images outside the library folder
    /// are reported as an error, the rest as skipped.
    pub fn report(&self, root: &Path) -> Option<String> {
        let mut skipped = Vec::new();
        if !self.known.is_empty() {
            skipped.push(format!("{} already in the library", self.known.len()));
        }
        if !self.unsupported.is_empty() {
            skipped.push(format!("{} not a supported image", self.unsupported.len()));
        }
        let mut parts = Vec::new();
        if !self.outside.is_empty() {
            let count = self.outside.len();
            parts.push(format!(
                "Error: {count} image{} outside the library folder {} not added (images must be in that folder or below it).",
                if count == 1 { "" } else { "s" },
                root.display()
            ));
        }
        if !skipped.is_empty() {
            parts.push(format!("Skipped: {}.", skipped.join(", ")));
        }
        (!parts.is_empty()).then(|| parts.join(" "))
    }
}

pub struct Library {
    db: Database,
    root: PathBuf,
    warnings: Vec<String>,
    /// Kept up to date by every change made here.
    categories: Categories,
}

impl Library {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let mut db = Database::open(path)?;
        let root = db.root().expect("file databases have a root").to_path_buf();
        // Tags the upgrade split into category and tag, if it just ran.
        let (changed, skipped) = db.take_split_tags()?;
        let categories = Categories::load(&db)?;
        let mut library = Self {
            db,
            root,
            warnings: Vec::new(),
            categories,
        };
        changed.iter().for_each(|i| library.sync_tag_file(i));
        if !skipped.is_empty() {
            library.warnings.push(format!(
                "these tags have nothing after their “:”, so they couldn't be split into category and tag: {}",
                skipped.join(", ")
            ));
        }
        Ok(library)
    }

    /// The categories, and which tags are in them (see [`crate::categories`]).
    pub fn categories(&self) -> &Categories {
        &self.categories
    }

    /// Reloads [`Self::categories`] after `result`, whether it worked or
    /// not (a failed change may have done part of its work).
    fn categorized<T>(&mut self, result: Result<T>) -> Result<T> {
        match Categories::load(&self.db) {
            Ok(categories) => self.categories = categories,
            Err(e) => self
                .warnings
                .push(format!("couldn't load the categories: {e}")),
        }
        result
    }

    pub fn add_category(&mut self, name: &str, color: Option<Rgb>) -> Result<CategoryId> {
        let result = self.db.add_category(name, color);
        self.categorized(result)
    }

    pub fn rename_category(&mut self, id: CategoryId, name: &str) -> Result<()> {
        let result = self.db.rename_category(id, name);
        self.categorized(result)
    }

    pub fn set_category_color(&mut self, id: CategoryId, color: Option<Rgb>) -> Result<()> {
        let result = self.db.set_category_color(id, color);
        self.categorized(result)
    }

    /// Deletes a category; its tags are left without one.
    pub fn delete_category(&mut self, id: CategoryId) -> Result<()> {
        let result = self.db.delete_category(id);
        self.categorized(result)
    }

    /// Puts the tags named `tags` in `category`, or in none.
    pub fn set_tag_category(&mut self, tags: &[&str], category: Option<CategoryId>) -> Result<()> {
        let result = self.db.set_tag_category(tags, category);
        self.categorized(result)
    }

    /// The folder images must be in (or below): the database file's
    /// folder, symlinks resolved.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// `path` with symlinks and `..` resolved, if it exists and is inside
    /// the root.
    fn resolve(&self, path: &Path) -> Result<PathBuf> {
        let resolved = path.canonicalize().map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => Error::NotAFile(path.to_path_buf()),
            _ => e.into(),
        })?;
        if !resolved.starts_with(&self.root) {
            return Err(Error::OutsideLibrary {
                path: path.to_path_buf(),
                root: self.root.clone(),
            });
        }
        Ok(resolved)
    }

    pub fn db(&self) -> &Database {
        &self.db
    }

    /// Non-fatal problems (e.g. a sidecar file that couldn't be written)
    /// accumulated since the last call.
    pub fn take_warnings(&mut self) -> Vec<String> {
        std::mem::take(&mut self.warnings)
    }

    /// Adds an image (or replaces the tags of a known one), writes its `.tag`
    /// file and creates its thumbnail. Fails with [`Error::OutsideLibrary`]
    /// for images outside the root.
    pub fn add_image(&mut self, path: &Path, tags: &[&str]) -> Result<ImageId> {
        self.add_prepared(path, tags, Prepared::default())
    }

    /// [`Library::add_image`], using the thumbnail and fingerprint in
    /// `prepared` instead of computing them.
    pub fn add_prepared(
        &mut self,
        path: &Path,
        tags: &[&str],
        prepared: Prepared,
    ) -> Result<ImageId> {
        let path = self.resolve(path)?;
        if !path.is_file() {
            return Err(Error::NotAFile(path));
        }
        let added = self.db.add_image(&path, tags);
        let id = self.categorized(added)?;
        self.sync_tag_file(&Image {
            id,
            path: path.clone(),
        });
        let thumbnail = match &prepared.thumbnail {
            Some(thumb) => thumbs::save(thumb, &path),
            None => thumbs::create(&path),
        };
        if let Err(e) = thumbnail {
            self.warn(&thumbs::thumbnail_path(&path), e);
        }
        // After the thumbnail, which it is computed from.
        let print = match prepared.fingerprint {
            Some(print) => Ok(print),
            None => similar::fingerprint(&path),
        };
        if let Err(e) = print.and_then(|print| self.db.set_fingerprint(id, &print)) {
            self.warn(&path, e);
        }
        Ok(id)
    }

    /// Computes the fingerprint (for similarity search) of an image that
    /// doesn't have one yet, e.g. one added by an older version.
    ///
    /// Animations get their thumbnail remade too: older versions made it
    /// from the first frame, which is often black.
    pub fn index(&mut self, image: &Image) -> Result<()> {
        let print = if picture::frames(&image.path)?.is_some() {
            let thumb = thumbs::generate(&image.path)?;
            if let Err(e) = thumbs::save(&thumb, &image.path) {
                self.warn(&thumbs::thumbnail_path(&image.path), e);
            }
            similar::fingerprint_with_thumbnail(&image.path, &thumb)?
        } else {
            similar::fingerprint(&image.path)?
        };
        self.db.set_fingerprint(image.id, &print)
    }

    /// Deletes an image file, whether it's in the library or not (e.g. one
    /// about to be added): the file and its `.tag` file go to the trash (or
    /// are deleted, see [`Removal`]), its thumbnail is deleted, and the
    /// library forgets it. If the image itself can't be removed, nothing
    /// changes; with [`Removal::Trash`] the error is then [`Error::Trash`].
    /// A library image whose file is already gone is just forgotten.
    pub fn delete(&mut self, path: &Path, how: Removal) -> Result<()> {
        let known = self.db.image_by_path(path)?;
        if path.exists() {
            remove_file(path, how)?;
        } else if known.is_none() {
            return Err(Error::NotAFile(path.to_path_buf()));
        } // else: already gone from disk, so only the library entry is left
        let tag_file = tagfile::tag_file_path(path);
        if tag_file.exists()
            && let Err(e) = remove_file(&tag_file, how)
        {
            self.warn(&tag_file, e);
        }
        let thumb = thumbs::thumbnail_path(path);
        if thumb.exists()
            && let Err(e) = fs::remove_file(&thumb)
        {
            self.warn(&thumb, e.into());
        }
        if let Some(image) = known {
            self.db.remove_image(image.id)?;
        }
        Ok(())
    }

    /// Replaces a library image with another file (e.g. a better copy about
    /// to be added): `existing` is deleted as with [`Library::delete`], and
    /// `incoming` is added with the tags `existing` had plus `tags` (those
    /// given to `incoming`, e.g. in the add dialog). If `existing`
    /// can't be removed, nothing changes (with [`Removal::Trash`] the error
    /// is then [`Error::Trash`]). `prepared` is as for
    /// [`Library::add_prepared`].
    pub fn replace(
        &mut self,
        existing: ImageId,
        incoming: &Path,
        tags: &[&str],
        how: Removal,
        prepared: Prepared,
    ) -> Result<ImageId> {
        let image = self
            .db
            .image(existing)?
            .ok_or(Error::UnknownImage(existing))?;
        let incoming = self.resolve(incoming)?;
        if !incoming.is_file() {
            return Err(Error::NotAFile(incoming));
        }
        if incoming == image.path {
            return Err(Error::SameImage(incoming));
        }
        let kept: Vec<String> = self
            .db
            .tags_of(existing)?
            .into_iter()
            .map(|t| crate::categories::typed(&t.name))
            .collect();
        self.delete(&image.path, how)?;
        let tags: Vec<&str> = kept
            .iter()
            .map(String::as_str)
            .chain(tags.iter().copied())
            .collect();
        self.add_prepared(&incoming, &tags, prepared)
    }

    /// Replaces the tags of an image and updates its `.tag` file.
    pub fn set_tags(&mut self, image: ImageId, tags: &[&str]) -> Result<()> {
        let result = self.db.set_tags(image, tags);
        self.categorized(result)?;
        if let Some(image) = self.db.image(image)? {
            self.sync_tag_file(&image);
        }
        Ok(())
    }

    /// Renames a tag and updates the `.tag` files of the images carrying it.
    pub fn rename_tag(&mut self, tag: TagId, new_name: &str) -> Result<()> {
        let affected = self.db.images_with_tags(&[tag])?;
        let result = self.db.rename_tag(tag, new_name);
        self.categorized(result)?;
        affected.iter().for_each(|i| self.sync_tag_file(i));
        Ok(())
    }

    /// Moves all images from `from` to the tag named `to` (see
    /// [`Database::move_tag`]) and updates their `.tag` files.
    pub fn move_tag(&mut self, from: TagId, to: &str) -> Result<Tag> {
        let affected = self.db.images_with_tags(&[from])?;
        let result = self.db.move_tag(from, to);
        let tag = self.categorized(result)?;
        affected.iter().for_each(|i| self.sync_tag_file(i));
        Ok(tag)
    }

    /// Deletes a tag: takes it off its images (which stay) and updates
    /// their `.tag` files.
    pub fn delete_tag(&mut self, tag: TagId) -> Result<()> {
        let affected = self.db.images_with_tags(&[tag])?;
        let result = self.db.delete_tag(tag);
        self.categorized(result)?;
        affected.iter().for_each(|i| self.sync_tag_file(i));
        Ok(())
    }

    /// Renames or merges a tag (see [`crate::tag_change::plan`]), updating
    /// the `.tag` files of the images involved.
    pub fn change_tag(&mut self, change: &TagChange) -> Result<()> {
        match change {
            TagChange::Rename { tag, new_name } => self.rename_tag(*tag, new_name),
            TagChange::Merge { from, into } => self.move_tag(*from, into).map(|_| ()),
            TagChange::Delete { tag, .. } => self.delete_tag(*tag),
        }
    }

    /// Removes an image from the library. Files on disk are left untouched.
    pub fn remove_image(&mut self, image: ImageId) -> Result<()> {
        self.db.remove_image(image)
    }

    /// Finds images in `dir` that aren't in the library yet, with tags
    /// pre-filled from their `.tag` files. Hidden files and directories
    /// (including our own sidecars) are skipped, and so are symlinks leading
    /// outside the root. Sorted by path. Fails with
    /// [`Error::OutsideLibrary`] if `dir` is outside the root.
    pub fn scan(&mut self, dir: &Path, recursive: bool) -> Result<Vec<ScanCandidate>> {
        let dir = self.resolve(dir)?;
        let mut found = Vec::new();
        self.scan_dir(&dir, recursive, &mut found)?;
        found.sort();
        found.dedup();
        Ok(self.candidates(&found)?.candidates)
    }

    /// Sorts explicitly chosen files (e.g. from a file picker) into new
    /// images, with tags pre-filled from their `.tag` files, and the rest.
    /// Order is preserved; duplicates (also through symlinks) are dropped.
    pub fn candidates(&mut self, paths: &[PathBuf]) -> Result<Candidates> {
        let mut out = Candidates::default();
        for path in paths {
            let path = std::path::absolute(path)?;
            if !path.is_file() || !is_image(&path) {
                out.unsupported.push(path);
                continue;
            }
            let path = match self.resolve(&path) {
                Ok(resolved) => resolved,
                Err(Error::OutsideLibrary { .. }) => {
                    out.outside.push(path);
                    continue;
                }
                Err(e) => return Err(e),
            };
            if self.db.image_by_path(&path)?.is_some() {
                out.known.push(path);
            } else if !out.candidates.iter().any(|c| c.path == path) {
                let tags = tagfile::read(&path).unwrap_or_else(|e| {
                    self.warn(&tagfile::tag_file_path(&path), e);
                    None
                });
                out.candidates.push(ScanCandidate { path, tags });
            }
        }
        Ok(out)
    }

    fn scan_dir(&mut self, dir: &Path, recursive: bool, found: &mut Vec<PathBuf>) -> Result<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let path = entry.path();
            let file_type = entry.file_type()?;
            if file_type.is_symlink() {
                // Linked files count when they lead inside the root (and are
                // found under their real path); linked directories are never
                // descended into, which also avoids loops.
                let Ok(target) = self.resolve(&path) else {
                    continue;
                };
                if target.is_file() && is_image(&target) {
                    found.push(target);
                }
            } else if file_type.is_dir() {
                if recursive && let Err(e) = self.scan_dir(&path, true, found) {
                    self.warn(&path, e);
                }
            } else if file_type.is_file() && is_image(&path) {
                found.push(path);
            }
        }
        Ok(())
    }

    fn sync_tag_file(&mut self, image: &Image) {
        let result = self.db.tags_of(image.id).and_then(|tags| {
            // As typed, so reading them back (to pre-fill the tags of an
            // image added again) gives the same tags.
            let names: Vec<String> = tags
                .iter()
                .map(|t| crate::categories::typed(&t.name))
                .collect();
            tagfile::write(&image.path, &names)
        });
        if let Err(e) = result {
            self.warn(&tagfile::tag_file_path(&image.path), e);
        }
    }

    fn warn(&mut self, path: &Path, error: Error) {
        self.warnings.push(format!("{}: {error}", path.display()));
    }
}

fn remove_file(path: &Path, how: Removal) -> Result<()> {
    match how {
        Removal::Trash => trash::delete(path).map_err(|e| Error::Trash {
            path: path.to_path_buf(),
            reason: e.to_string(),
        }),
        Removal::Permanent => Ok(fs::remove_file(path)?),
    }
}

pub fn is_image(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| IMAGE_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image_file(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        image::RgbImage::new(300, 200).save(&path).unwrap();
        path
    }

    fn tag_file(image: &Path) -> String {
        fs::read_to_string(tagfile::tag_file_path(image)).unwrap()
    }

    fn library(dir: &Path) -> Library {
        Library::open(dir.join("test.db")).unwrap()
    }

    /// A temporary directory, by its resolved path (paths come back resolved).
    fn temp_root() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        (dir, root)
    }

    #[test]
    fn add_image_writes_sidecars() {
        let dir = tempfile::tempdir().unwrap();
        let img = image_file(dir.path(), "cat.jpg");
        let mut lib = library(dir.path());
        lib.add_image(&img, &["Cute", "cat", "cute"]).unwrap();
        assert_eq!(tag_file(&img), "cat\ncute\n");
        assert!(thumbs::thumbnail_path(&img).is_file());
        assert!(lib.take_warnings().is_empty());
    }

    #[test]
    fn add_image_stores_fingerprint() {
        let dir = tempfile::tempdir().unwrap();
        let img = image_file(dir.path(), "cat.jpg");
        let mut lib = library(dir.path());
        let id = lib.add_image(&img, &["cat"]).unwrap();
        let print = lib.db().fingerprint(id).unwrap().unwrap();
        assert_eq!((print.width, print.height), (300, 200));
    }

    #[test]
    fn delete_removes_file_sidecars_and_entry() {
        let (_dir, root) = temp_root();
        let kept = image_file(&root, "kept.png");
        let gone = image_file(&root, "gone.png");
        let mut lib = library(&root);
        lib.add_image(&kept, &["x"]).unwrap();
        lib.add_image(&gone, &["x", "y"]).unwrap();

        lib.delete(&gone, Removal::Permanent).unwrap();
        assert!(!gone.exists());
        assert!(!tagfile::tag_file_path(&gone).exists());
        assert!(!thumbs::thumbnail_path(&gone).exists());
        assert!(lib.db().image_by_path(&gone).unwrap().is_none());
        assert!(lib.db().tag_by_name("y").unwrap().is_none());
        assert!(kept.exists() && tagfile::tag_file_path(&kept).exists());
        assert!(lib.take_warnings().is_empty());

        // Not in the library: only the file goes.
        let loose = image_file(&root, "loose.png");
        lib.delete(&loose, Removal::Permanent).unwrap();
        assert!(!loose.exists());
        // A missing file is an error, unless the library still lists it.
        assert!(matches!(
            lib.delete(&loose, Removal::Permanent),
            Err(Error::NotAFile(_))
        ));
        fs::remove_file(&kept).unwrap();
        lib.delete(&kept, Removal::Permanent).unwrap();
        assert!(lib.db().images_with_tags(&[]).unwrap().is_empty());
    }

    #[test]
    fn replace_swaps_the_file_and_merges_the_tags() {
        let (_dir, root) = temp_root();
        let old = image_file(&root, "old.png");
        let new = image_file(&root, "new.png");
        tagfile::write(&new, &["stale"]).unwrap();
        let mut lib = library(&root);
        let old_id = lib.add_image(&old, &["cat", "cute"]).unwrap();

        let new_id = lib
            .replace(
                old_id,
                &new,
                &["cute", "new"],
                Removal::Permanent,
                Prepared::default(),
            )
            .unwrap();
        assert!(!old.exists());
        assert!(!tagfile::tag_file_path(&old).exists());
        assert!(!thumbs::thumbnail_path(&old).exists());
        assert!(lib.db().image_by_path(&old).unwrap().is_none());
        let names: Vec<_> = lib
            .db()
            .tags_of(new_id)
            .unwrap()
            .into_iter()
            .map(|t| t.name)
            .collect();
        assert_eq!(names, ["cat", "cute", "new"]);
        assert_eq!(tag_file(&new), "cat\ncute\nnew\n");
        assert!(thumbs::thumbnail_path(&new).is_file());
        assert!(lib.db().fingerprint(new_id).unwrap().is_some());
        assert!(lib.take_warnings().is_empty());

        // Nothing happens for a missing file or the image itself.
        assert!(matches!(
            lib.replace(
                new_id,
                &root.join("gone.png"),
                &[],
                Removal::Permanent,
                Prepared::default()
            ),
            Err(Error::NotAFile(_))
        ));
        assert!(matches!(
            lib.replace(new_id, &new, &[], Removal::Permanent, Prepared::default()),
            Err(Error::SameImage(_))
        ));
        assert!(new.exists() && lib.db().image(new_id).unwrap().is_some());
        let other = image_file(&root, "other.png");
        assert!(matches!(
            lib.replace(
                ImageId(9999),
                &other,
                &[],
                Removal::Permanent,
                Prepared::default()
            ),
            Err(Error::UnknownImage(_))
        ));
    }

    #[test]
    fn add_image_rejects_missing_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut lib = library(dir.path());
        assert!(matches!(
            lib.add_image(&dir.path().join("nope.png"), &[]),
            Err(Error::NotAFile(_))
        ));
    }

    #[test]
    fn add_prepared_uses_the_given_thumbnail_and_fingerprint() {
        let dir = tempfile::tempdir().unwrap();
        let img = image_file(dir.path(), "a.png");
        let mut lib = library(dir.path());
        // Deliberately not what the image would give, to tell them apart.
        let print = Fingerprint {
            hashes: vec![42],
            width: 7,
            height: 5,
        };
        let thumbnail = DynamicImage::ImageRgb8(image::RgbImage::new(3, 2));
        let prepared = Prepared {
            fingerprint: Some(print.clone()),
            thumbnail: Some(thumbnail),
        };

        let id = lib.add_prepared(&img, &["x"], prepared).unwrap();
        assert_eq!(lib.db().fingerprint(id).unwrap(), Some(print));
        let thumb = image::open(thumbs::thumbnail_path(&img)).unwrap();
        assert_eq!((thumb.width(), thumb.height()), (3, 2));
        assert_eq!(tag_file(&img), "x\n");
    }

    #[test]
    fn removal_messages_name_the_files() {
        let (a, b) = (Path::new("/lib/a.png"), Path::new("/lib/b.png"));
        assert_eq!(
            Removal::Trash.deleted_message(a),
            "Moved a.png to the trash."
        );
        assert_eq!(Removal::Permanent.deleted_message(a), "Deleted a.png.");
        assert_eq!(
            Removal::Trash.replaced_message(Some(a), b),
            "Replaced a.png (now in the trash) with b.png."
        );
        assert_eq!(
            Removal::Permanent.replaced_message(None, b),
            "Added b.png in place of the library's similar image."
        );
    }

    #[test]
    fn candidates_report_what_was_left_out() {
        let root = Path::new("/lib");
        assert_eq!(Candidates::default().report(root), None);
        let sorted = Candidates {
            known: vec![PathBuf::from("/lib/a.png")],
            unsupported: vec![PathBuf::from("/lib/b.txt"), PathBuf::from("/lib/c.doc")],
            outside: vec![PathBuf::from("/elsewhere/d.png")],
            ..Default::default()
        };
        assert_eq!(
            sorted.report(root).unwrap(),
            "Error: 1 image outside the library folder /lib not added (images must be in that folder or below it). \
             Skipped: 1 already in the library, 2 not a supported image."
        );
    }

    #[test]
    fn tag_edits_update_tag_files() {
        let dir = tempfile::tempdir().unwrap();
        let a = image_file(dir.path(), "a.png");
        let b = image_file(dir.path(), "b.png");
        let mut lib = library(dir.path());
        let a_id = lib.add_image(&a, &["x", "y"]).unwrap();
        lib.add_image(&b, &["y"]).unwrap();

        lib.set_tags(a_id, &["x", "z"]).unwrap();
        assert_eq!(tag_file(&a), "x\nz\n");

        let x = lib.db().tag_by_name("x").unwrap().unwrap();
        lib.rename_tag(x.id, "ex").unwrap();
        assert_eq!(tag_file(&a), "ex\nz\n");

        let y = lib.db().tag_by_name("y").unwrap().unwrap();
        lib.move_tag(y.id, "ex").unwrap();
        assert_eq!(tag_file(&b), "ex\n");
    }

    #[test]
    fn candidates_sorts_picked_files() {
        let (_dir, root) = temp_root();
        let root = root.as_path();
        let known = image_file(root, "known.png");
        let new = image_file(root, "new.png");
        tagfile::write(&new, &["t"]).unwrap();
        fs::write(root.join("notes.txt"), "").unwrap();

        let mut lib = library(root);
        lib.add_image(&known, &["k"]).unwrap();
        let picked = [
            new.clone(),
            known.clone(),
            root.join("notes.txt"),
            root.join("gone.png"),
            new.clone(),
        ];
        let c = lib.candidates(&picked).unwrap();
        assert_eq!(
            c.candidates,
            [ScanCandidate {
                path: new,
                tags: Some(vec!["t".into()])
            }]
        );
        assert_eq!(c.known, [known]);
        assert_eq!(
            c.unsupported,
            [root.join("notes.txt"), root.join("gone.png")]
        );
    }

    #[test]
    fn scan_finds_new_images_with_prefilled_tags() {
        let (_dir, root) = temp_root();
        let root = root.as_path();
        let known = image_file(root, "known.png");
        let new = image_file(root, "new.JPG");
        tagfile::write(&new, &["from", "sidecar"]).unwrap();
        fs::write(root.join("notes.txt"), "").unwrap();
        fs::create_dir(root.join("sub")).unwrap();
        let nested = image_file(&root.join("sub"), "nested.webp");
        fs::create_dir(root.join(".hidden")).unwrap();
        image_file(&root.join(".hidden"), "secret.png");

        let mut lib = library(root);
        lib.add_image(&known, &["k"]).unwrap(); // also creates .tmb_known.png

        let flat = lib.scan(root, false).unwrap();
        assert_eq!(
            flat,
            [ScanCandidate {
                path: new.clone(),
                tags: Some(vec!["from".into(), "sidecar".into()])
            }]
        );

        let deep: Vec<_> = lib
            .scan(root, true)
            .unwrap()
            .into_iter()
            .map(|c| c.path)
            .collect();
        assert_eq!(deep, [new, nested]);
    }

    #[test]
    fn images_outside_the_root_are_refused() {
        let (_outer, outer) = temp_root();
        let root = outer.join("library");
        fs::create_dir(&root).unwrap();
        let outside = image_file(&outer, "outside.png");
        let inside = image_file(&root, "inside.png");
        let mut lib = library(&root);

        assert!(matches!(
            lib.add_image(&outside, &["x"]),
            Err(Error::OutsideLibrary { .. })
        ));
        // `..` is resolved before checking.
        let sneaky = root.join("..").join("outside.png");
        assert!(matches!(
            lib.add_image(&sneaky, &["x"]),
            Err(Error::OutsideLibrary { .. })
        ));
        assert!(matches!(
            lib.scan(&outer, false),
            Err(Error::OutsideLibrary { .. })
        ));

        let c = lib.candidates(&[outside.clone(), inside.clone()]).unwrap();
        assert_eq!(c.outside, [outside]);
        assert_eq!(c.candidates.len(), 1);
        lib.add_image(&inside, &["x"]).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn scan_skips_symlinks_leading_outside() {
        use std::os::unix::fs::symlink;
        let (_outer, outer) = temp_root();
        let root = outer.join("library");
        fs::create_dir_all(root.join("sub")).unwrap();
        let outside = image_file(&outer, "outside.png");
        let real = image_file(&root.join("sub"), "real.png");
        symlink(&outside, root.join("out-link.png")).unwrap();
        symlink(&real, root.join("in-link.png")).unwrap();
        symlink(&outer, root.join("out-dir")).unwrap();

        let mut lib = library(&root);
        let found: Vec<_> = lib
            .scan(&root, true)
            .unwrap()
            .into_iter()
            .map(|c| c.path)
            .collect();
        // The inside link and the file itself are the same image, found once.
        assert_eq!(found, std::slice::from_ref(&real));

        let picked = lib
            .candidates(&[root.join("in-link.png"), root.join("out-link.png")])
            .unwrap();
        assert_eq!(
            picked
                .candidates
                .iter()
                .map(|c| &c.path)
                .collect::<Vec<_>>(),
            [&real]
        );
        assert_eq!(picked.outside, [root.join("out-link.png")]);
    }
}
