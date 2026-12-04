//! High-level operations that keep the database and the on-disk sidecar files
//! (`.tmb_*` thumbnails, `.*.tag` tag lists) in sync. Front ends should go
//! through [`Library`] for anything that modifies data; read-only queries can
//! use [`Library::db`] directly.

use std::fs;
use std::path::{Path, PathBuf};

use crate::db::{Database, Image, ImageId, Tag, TagId};
use crate::{Error, Result, tagfile, thumbs};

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

/// Result of [`Library::candidates`].
#[derive(Debug, Default)]
pub struct Candidates {
    /// Images not in the library yet.
    pub candidates: Vec<ScanCandidate>,
    /// Images already in the library.
    pub known: Vec<PathBuf>,
    /// Missing files and files that aren't supported images.
    pub unsupported: Vec<PathBuf>,
}

pub struct Library {
    db: Database,
    warnings: Vec<String>,
}

impl Library {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Ok(Self { db: Database::open(path)?, warnings: Vec::new() })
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
    /// file and creates its thumbnail.
    pub fn add_image(&mut self, path: &Path, tags: &[&str]) -> Result<ImageId> {
        let path = std::path::absolute(path)?;
        if !path.is_file() {
            return Err(Error::NotAFile(path));
        }
        let id = self.db.add_image(&path, tags)?;
        self.sync_tag_file(&Image { id, path: path.clone() });
        if let Err(e) = thumbs::create(&path) {
            self.warn(&thumbs::thumbnail_path(&path), e);
        }
        Ok(id)
    }

    /// Replaces the tags of an image and updates its `.tag` file.
    pub fn set_tags(&mut self, image: ImageId, tags: &[&str]) -> Result<()> {
        self.db.set_tags(image, tags)?;
        if let Some(image) = self.db.image(image)? {
            self.sync_tag_file(&image);
        }
        Ok(())
    }

    /// Renames a tag and updates the `.tag` files of the images carrying it.
    pub fn rename_tag(&mut self, tag: TagId, new_name: &str) -> Result<()> {
        let affected = self.db.images_with_tags(&[tag])?;
        self.db.rename_tag(tag, new_name)?;
        affected.iter().for_each(|i| self.sync_tag_file(i));
        Ok(())
    }

    /// Moves all images from `from` to the tag named `to` (see
    /// [`Database::move_tag`]) and updates their `.tag` files.
    pub fn move_tag(&mut self, from: TagId, to: &str) -> Result<Tag> {
        let affected = self.db.images_with_tags(&[from])?;
        let tag = self.db.move_tag(from, to)?;
        affected.iter().for_each(|i| self.sync_tag_file(i));
        Ok(tag)
    }

    /// Removes an image from the library. Files on disk are left untouched.
    pub fn remove_image(&mut self, image: ImageId) -> Result<()> {
        self.db.remove_image(image)
    }

    /// Finds images in `dir` that aren't in the library yet, with tags
    /// pre-filled from their `.tag` files. Hidden files and directories
    /// (including our own sidecars) are skipped. Sorted by path.
    pub fn scan(&mut self, dir: &Path, recursive: bool) -> Result<Vec<ScanCandidate>> {
        let dir = std::path::absolute(dir)?;
        let mut found = Vec::new();
        self.scan_dir(&dir, recursive, &mut found)?;
        found.sort();
        Ok(self.candidates(&found)?.candidates)
    }

    /// Sorts explicitly chosen files (e.g. from a file picker) into new
    /// images, with tags pre-filled from their `.tag` files, and the rest.
    /// Order is preserved; duplicates are dropped.
    pub fn candidates(&mut self, paths: &[PathBuf]) -> Result<Candidates> {
        let mut out = Candidates::default();
        for path in paths {
            let path = std::path::absolute(path)?;
            if !path.is_file() || !is_image(&path) {
                out.unsupported.push(path);
            } else if self.db.image_by_path(&path)?.is_some() {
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
            // `file_type` doesn't follow symlinks, so linked directories are
            // not descended into (avoids loops); linked files are fine.
            if entry.file_type()?.is_dir() {
                if recursive && let Err(e) = self.scan_dir(&path, true, found) {
                    self.warn(&path, e);
                }
            } else if path.is_file() && is_image(&path) {
                found.push(path);
            }
        }
        Ok(())
    }

    fn sync_tag_file(&mut self, image: &Image) {
        let result = self.db.tags_of(image.id).and_then(|tags| {
            let names: Vec<&str> = tags.iter().map(|t| t.name.as_str()).collect();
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

    #[test]
    fn add_image_writes_sidecars() {
        let dir = tempfile::tempdir().unwrap();
        let img = image_file(dir.path(), "cat.jpg");
        let mut lib = library(dir.path());
        lib.add_image(&img, &["Cute", "cat", "cute"]).unwrap();
        assert_eq!(tag_file(&img), "cat\nCute\n");
        assert!(thumbs::thumbnail_path(&img).is_file());
        assert!(lib.take_warnings().is_empty());
    }

    #[test]
    fn add_image_rejects_missing_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut lib = library(dir.path());
        assert!(matches!(lib.add_image(&dir.path().join("nope.png"), &[]), Err(Error::NotAFile(_))));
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
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let known = image_file(root, "known.png");
        let new = image_file(root, "new.png");
        tagfile::write(&new, &["t"]).unwrap();
        fs::write(root.join("notes.txt"), "").unwrap();

        let mut lib = library(root);
        lib.add_image(&known, &["k"]).unwrap();
        let picked = [new.clone(), known.clone(), root.join("notes.txt"), root.join("gone.png"), new.clone()];
        let c = lib.candidates(&picked).unwrap();
        assert_eq!(c.candidates, [ScanCandidate { path: new, tags: Some(vec!["t".into()]) }]);
        assert_eq!(c.known, [known]);
        assert_eq!(c.unsupported, [root.join("notes.txt"), root.join("gone.png")]);
    }

    #[test]
    fn scan_finds_new_images_with_prefilled_tags() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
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
        assert_eq!(flat, [ScanCandidate { path: new.clone(), tags: Some(vec!["from".into(), "sidecar".into()]) }]);

        let deep: Vec<_> = lib.scan(root, true).unwrap().into_iter().map(|c| c.path).collect();
        assert_eq!(deep, [new, nested]);
    }
}
