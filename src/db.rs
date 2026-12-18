// Tagallery: an image gallery that sorts pictures by tags.
// Copyright (C) 2026 Julio Biason
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Storage layer: a single SQLite file holding image references and tags.
//! Images themselves stay on disk; only their paths are kept.
//!
//! Paths inside the database file's folder (the library *root*) are stored
//! relative to it, with `/` separators, so the folder can be moved or
//! synced as a whole. The API always takes and returns absolute paths.
//! Paths outside the root (from older libraries) stay absolute.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params, params_from_iter};

use crate::categories::{self, Rgb};
use crate::similar::Fingerprint;
use crate::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ImageId(pub i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TagId(pub i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CategoryId(pub i64);

/// A group of tags (see [`crate::categories`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Category {
    pub id: CategoryId,
    pub name: String,
    pub color: Option<Rgb>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub id: ImageId,
    pub path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Tag {
    pub id: TagId,
    pub name: String,
}

/// An image found by [`Database::similar_images`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimilarImage {
    pub image: Image,
    pub fingerprint: Fingerprint,
    /// Bits differing from the searched fingerprint (0: looks identical).
    pub distance: u32,
}

/// A tag together with how many images (within some context) carry it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagCount {
    pub tag: Tag,
    pub count: u64,
}

const SCHEMA_VERSION: i64 = 7;

/// The schema as of version 3; [`migrate`] brings it up to date.
const SCHEMA: &str = "
CREATE TABLE images (
    id        INTEGER PRIMARY KEY,
    path      TEXT NOT NULL UNIQUE,
    added_at  INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE TABLE tags (
    id   INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE COLLATE NOCASE
);
CREATE TABLE image_tags (
    image_id INTEGER NOT NULL REFERENCES images(id) ON DELETE CASCADE,
    tag_id   INTEGER NOT NULL REFERENCES tags(id)   ON DELETE CASCADE,
    PRIMARY KEY (image_id, tag_id)
) WITHOUT ROWID;
CREATE INDEX image_tags_by_tag ON image_tags(tag_id, image_id);
";

pub struct Database {
    conn: Connection,
    /// Folder that stored relative paths are relative to (the database
    /// file's folder, symlinks resolved). `None` for in-memory databases,
    /// which store paths as given.
    root: Option<PathBuf>,
    /// Left by the upgrade to schema 7, see [`Database::take_split_tags`].
    split_tags: (Vec<ImageId>, Vec<String>),
}

impl Database {
    /// Opens (or creates) a library database. One made by an older version
    /// is copied first (see [`backup_path`]), then upgraded.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let conn = Connection::open(path)?;
        let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if (1..SCHEMA_VERSION).contains(&version) {
            backup(&conn, path, version)?;
        }
        let parent = std::path::absolute(path)?
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        Self::init(conn, Some(parent.canonicalize()?))
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?, None)
    }

    /// The library root: the database file's folder, symlinks resolved.
    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    fn init(conn: Connection, root: Option<PathBuf>) -> Result<Self> {
        conn.pragma_update(None, "foreign_keys", true)?;
        conn.busy_timeout(std::time::Duration::from_secs(10))?;
        let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        let split_tags = match version {
            0 => {
                let tx = conn.unchecked_transaction()?;
                tx.execute_batch(SCHEMA)?;
                let split = migrate(&tx, 3, root.as_deref())?;
                tx.commit()?;
                split
            }
            1..SCHEMA_VERSION => {
                let tx = conn.unchecked_transaction()?;
                let split = migrate(&tx, version, root.as_deref())?;
                tx.commit()?;
                split
            }
            SCHEMA_VERSION => Default::default(),
            v => return Err(Error::UnsupportedSchema(v)),
        };
        Ok(Self {
            conn,
            root,
            split_tags,
        })
    }

    /// How `path` (absolute) is stored: relative to the root when inside it.
    fn to_stored(&self, path: &Path) -> Result<String> {
        match &self.root {
            Some(root) => stored_form(path, root),
            None => Ok(path_to_str(path)?.to_owned()),
        }
    }

    /// The absolute path for a stored one.
    fn resolve_stored(&self, stored: String) -> PathBuf {
        match &self.root {
            Some(root) if !Path::new(&stored).is_absolute() => {
                // Component by component: Windows' `\\?\` paths don't accept `/`.
                let mut path = root.clone();
                path.extend(stored.split('/').filter(|c| !c.is_empty()));
                path
            }
            _ => PathBuf::from(stored),
        }
    }

    fn row_to_image(&self, r: &rusqlite::Row) -> rusqlite::Result<Image> {
        Ok(Image {
            id: ImageId(r.get(0)?),
            path: self.resolve_stored(r.get(1)?),
        })
    }

    // ---------------------------------------------------------------- images

    /// Registers an image (by path) with the given tags. Tags that don't exist
    /// yet are created. If the path is already known, its tags are replaced.
    pub fn add_image(&mut self, path: &Path, tags: &[&str]) -> Result<ImageId> {
        let stored = self.to_stored(path)?;
        let path_str = stored.as_str();
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO images (path) VALUES (?1) ON CONFLICT(path) DO NOTHING",
            [path_str],
        )?;
        let id = ImageId(tx.query_row(
            "SELECT id FROM images WHERE path = ?1",
            [path_str],
            |r| r.get(0),
        )?);
        replace_tags(&tx, id, tags)?;
        tx.commit()?;
        Ok(id)
    }

    /// Removes the image reference (the file on disk is left untouched).
    pub fn remove_image(&mut self, id: ImageId) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM images WHERE id = ?1", [id.0])?;
        delete_orphan_tags(&tx)?;
        tx.commit()?;
        Ok(())
    }

    pub fn image(&self, id: ImageId) -> Result<Option<Image>> {
        Ok(self
            .conn
            .query_row("SELECT id, path FROM images WHERE id = ?1", [id.0], |r| {
                self.row_to_image(r)
            })
            .optional()?)
    }

    pub fn image_by_path(&self, path: &Path) -> Result<Option<Image>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, path FROM images WHERE path = ?1",
                [self.to_stored(path)?],
                |r| self.row_to_image(r),
            )
            .optional()?)
    }

    /// Images carrying *all* of the given tags, oldest first. An empty filter
    /// returns every image.
    pub fn images_with_tags(&self, filter: &[TagId]) -> Result<Vec<Image>> {
        if filter.is_empty() {
            let mut stmt = self
                .conn
                .prepare("SELECT id, path FROM images ORDER BY id")?;
            return Ok(stmt
                .query_map([], |r| self.row_to_image(r))?
                .collect::<rusqlite::Result<_>>()?);
        }
        let sql = format!(
            "SELECT i.id, i.path FROM images i
             JOIN ({}) m ON m.image_id = i.id
             ORDER BY i.id",
            matching_images_sql(filter.len())
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let params = filter.iter().map(|t| t.0).chain([filter.len() as i64]);
        Ok(stmt
            .query_map(params_from_iter(params), |r| self.row_to_image(r))?
            .collect::<rusqlite::Result<_>>()?)
    }

    // ----------------------------------------------------------- similarity

    /// Stores an image's fingerprint (see [`crate::similar`]).
    pub fn set_fingerprint(&self, image: ImageId, print: &Fingerprint) -> Result<()> {
        self.conn.execute(
            "UPDATE images SET hashes = ?2, width = ?3, height = ?4 WHERE id = ?1",
            params![image.0, print.hashes_to_bytes(), print.width, print.height],
        )?;
        Ok(())
    }

    pub fn fingerprint(&self, image: ImageId) -> Result<Option<Fingerprint>> {
        Ok(self
            .conn
            .query_row(
                "SELECT hashes, width, height FROM images WHERE id = ?1 AND hashes IS NOT NULL",
                [image.0],
                row_to_fingerprint,
            )
            .optional()?)
    }

    /// Images whose fingerprint hasn't been computed yet, oldest first.
    pub fn images_without_fingerprint(&self) -> Result<Vec<Image>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, path FROM images WHERE hashes IS NULL ORDER BY id")?;
        Ok(stmt
            .query_map([], |r| self.row_to_image(r))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Images at most `max_distance` bits from `print` (see
    /// [`Fingerprint::distance`]), closest first, leaving out `exclude` (the
    /// image being compared, if it's in the library). Images without a
    /// fingerprint aren't considered.
    pub fn similar_images(
        &self,
        print: &Fingerprint,
        max_distance: u32,
        exclude: Option<ImageId>,
    ) -> Result<Vec<SimilarImage>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, path, hashes, width, height FROM images WHERE hashes IS NOT NULL",
        )?;
        let mut found = Vec::new();
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let id = ImageId(row.get(0)?);
            if Some(id) == exclude {
                continue;
            }
            let hashes = Fingerprint::hashes_from_bytes(&row.get::<_, Vec<u8>>(2)?);
            let fingerprint = Fingerprint {
                hashes,
                width: row.get(3)?,
                height: row.get(4)?,
            };
            let distance = print.distance(&fingerprint);
            if distance > max_distance {
                continue;
            }
            let image = Image {
                id,
                path: self.resolve_stored(row.get(1)?),
            };
            found.push(SimilarImage {
                image,
                fingerprint,
                distance,
            });
        }
        found.sort_by_key(|s| (s.distance, s.image.id));
        Ok(found)
    }

    // ------------------------------------------------------------------ tags

    pub fn tags_of(&self, image: ImageId) -> Result<Vec<Tag>> {
        let mut stmt = self.conn.prepare(
            "SELECT t.id, t.name FROM tags t
             JOIN image_tags it ON it.tag_id = t.id
             WHERE it.image_id = ?1
             ORDER BY t.name",
        )?;
        Ok(stmt
            .query_map([image.0], row_to_tag)?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Replaces the tags of an image. Missing tags are created; tags left
    /// without any image are deleted.
    pub fn set_tags(&mut self, image: ImageId, tags: &[&str]) -> Result<()> {
        let tx = self.conn.transaction()?;
        replace_tags(&tx, image, tags)?;
        tx.commit()?;
        Ok(())
    }

    pub fn tag_by_name(&self, name: &str) -> Result<Option<Tag>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, name FROM tags WHERE name = ?1",
                [normalize_name(name)],
                row_to_tag,
            )
            .optional()?)
    }

    /// All tags with their image counts, alphabetically.
    pub fn all_tags(&self) -> Result<Vec<TagCount>> {
        let mut stmt = self.conn.prepare(
            "SELECT t.id, t.name, COUNT(it.image_id) FROM tags t
             LEFT JOIN image_tags it ON it.tag_id = t.id
             GROUP BY t.id
             ORDER BY t.name",
        )?;
        Ok(stmt
            .query_map([], row_to_tag_count)?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Auto-completion: tags whose name starts with `prefix` (case-insensitive),
    /// most used first.
    pub fn complete_tag(&self, prefix: &str, limit: usize) -> Result<Vec<TagCount>> {
        let pattern = format!("{}%", escape_like(&normalize_name(prefix)));
        let mut stmt = self.conn.prepare(
            "SELECT t.id, t.name, COUNT(it.image_id) AS n FROM tags t
             LEFT JOIN image_tags it ON it.tag_id = t.id
             WHERE t.name LIKE ?1 ESCAPE '\\'
             GROUP BY t.id
             ORDER BY n DESC, t.name
             LIMIT ?2",
        )?;
        Ok(stmt
            .query_map(params![pattern, limit as i64], row_to_tag_count)?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Tags found on images that match `filter`, excluding the filter tags
    /// themselves; the count is how many matching images carry each tag.
    /// With an empty filter this is every tag.
    pub fn related_tags(&self, filter: &[TagId]) -> Result<Vec<TagCount>> {
        if filter.is_empty() {
            let mut all = self.all_tags()?;
            all.sort_by(|a, b| {
                b.count
                    .cmp(&a.count)
                    .then_with(|| a.tag.name.cmp(&b.tag.name))
            });
            return Ok(all);
        }
        let n = filter.len();
        let sql = format!(
            "SELECT t.id, t.name, COUNT(*) AS n FROM image_tags it
             JOIN ({}) m ON m.image_id = it.image_id
             JOIN tags t ON t.id = it.tag_id
             WHERE it.tag_id NOT IN ({})
             GROUP BY t.id
             ORDER BY n DESC, t.name",
            matching_images_sql(n),
            placeholders(n),
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let ids = filter.iter().map(|t| t.0);
        let params = ids.clone().chain([n as i64]).chain(ids);
        Ok(stmt
            .query_map(params_from_iter(params), row_to_tag_count)?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Renames a tag. Fails with [`Error::TagExists`] if another tag already
    /// has that name — use [`Database::move_tag`] to merge instead.
    pub fn rename_tag(&mut self, tag: TagId, new_name: &str) -> Result<()> {
        let new_name = normalize_tag(new_name)?;
        if let Some(existing) = self.tag_by_name(&new_name)?
            && existing.id != tag
        {
            return Err(Error::TagExists(existing.name));
        }
        let tx = self.conn.transaction()?;
        let old_name: String =
            tx.query_row("SELECT name FROM tags WHERE id = ?1", [tag.0], |r| r.get(0))?;
        tx.execute(
            "UPDATE tags SET name = ?2 WHERE id = ?1",
            params![tag.0, new_name],
        )?;
        // The category goes with the tag; one left for the new name (by
        // an unused tag of that name) gives way.
        if old_name != new_name {
            tx.execute("DELETE FROM tag_categories WHERE tag = ?1", [&new_name])?;
            tx.execute(
                "UPDATE tag_categories SET tag = ?2 WHERE tag = ?1",
                params![old_name, new_name],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Deletes a tag: it's taken off every image (the images stay), and
    /// its category is forgotten.
    pub fn delete_tag(&mut self, tag: TagId) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "DELETE FROM tag_categories
             WHERE tag = (SELECT name FROM tags WHERE id = ?1)",
            [tag.0],
        )?;
        tx.execute("DELETE FROM tags WHERE id = ?1", [tag.0])?;
        tx.commit()?;
        Ok(())
    }

    /// Moves every image from tag `from` to the tag named `to` (created if
    /// needed), then deletes `from`. Returns the target tag. The target
    /// keeps its category (or lack of one); `from`'s is forgotten.
    pub fn move_tag(&mut self, from: TagId, to: &str) -> Result<Tag> {
        let to = normalize_tag(to)?;
        let tx = self.conn.transaction()?;
        let target = ensure_tag(&tx, &to)?;
        if target != from {
            tx.execute(
                "INSERT OR IGNORE INTO image_tags (image_id, tag_id)
                 SELECT image_id, ?2 FROM image_tags WHERE tag_id = ?1",
                params![from.0, target.0],
            )?;
            tx.execute(
                "DELETE FROM tag_categories
                 WHERE tag = (SELECT name FROM tags WHERE id = ?1)",
                [from.0],
            )?;
            tx.execute("DELETE FROM tags WHERE id = ?1", [from.0])?;
        }
        let tag = tx.query_row(
            "SELECT id, name FROM tags WHERE id = ?1",
            [target.0],
            row_to_tag,
        )?;
        tx.commit()?;
        Ok(tag)
    }

    // ------------------------------------------------------------ categories

    /// All categories, alphabetically.
    pub fn categories(&self) -> Result<Vec<Category>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, name, color FROM categories ORDER BY name")?;
        Ok(stmt
            .query_map([], row_to_category)?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Creates a category. Fails with [`Error::CategoryExists`] if the name
    /// is taken.
    pub fn add_category(&mut self, name: &str, color: Option<Rgb>) -> Result<CategoryId> {
        let name = categories::normalize_category(name)?;
        if let Some(existing) = category_id(&self.conn, &name)? {
            let name = self.category_name(existing)?;
            return Err(Error::CategoryExists(name));
        }
        self.conn.execute(
            "INSERT INTO categories (name, color) VALUES (?1, ?2)",
            params![name, color.map(categories::rgb_to_int)],
        )?;
        Ok(CategoryId(self.conn.last_insert_rowid()))
    }

    pub fn rename_category(&mut self, id: CategoryId, name: &str) -> Result<()> {
        let name = categories::normalize_category(name)?;
        if let Some(existing) = category_id(&self.conn, &name)?
            && existing != id
        {
            return Err(Error::CategoryExists(self.category_name(existing)?));
        }
        self.conn.execute(
            "UPDATE categories SET name = ?2 WHERE id = ?1",
            params![id.0, name],
        )?;
        Ok(())
    }

    pub fn set_category_color(&mut self, id: CategoryId, color: Option<Rgb>) -> Result<()> {
        self.conn.execute(
            "UPDATE categories SET color = ?2 WHERE id = ?1",
            params![id.0, color.map(categories::rgb_to_int)],
        )?;
        Ok(())
    }

    /// Deletes a category; its tags are left without one.
    pub fn delete_category(&mut self, id: CategoryId) -> Result<()> {
        self.conn
            .execute("DELETE FROM categories WHERE id = ?1", [id.0])?;
        Ok(())
    }

    /// Which category each categorized tag name is in. Names of tags no
    /// image carries any more are included: the category stays with the
    /// name, ready for when it's used again.
    pub fn tag_categories(&self) -> Result<Vec<(String, CategoryId)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT tag, category_id FROM tag_categories")?;
        Ok(stmt
            .query_map([], |r| Ok((r.get(0)?, CategoryId(r.get(1)?))))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// What the last upgrade did to tags named like `category: tag` (see
    /// [`split_category_tags`]): the images whose tags changed, and the
    /// names that couldn't be split. Empty after the first call, and when
    /// no upgrade happened.
    pub fn take_split_tags(&mut self) -> Result<(Vec<Image>, Vec<String>)> {
        let (ids, skipped) = std::mem::take(&mut self.split_tags);
        let images = ids
            .into_iter()
            .filter_map(|id| self.image(id).transpose())
            .collect::<Result<_>>()?;
        Ok((images, skipped))
    }

    /// Puts the tags named `tags` in `category`, or in none.
    pub fn set_tag_category(&mut self, tags: &[&str], category: Option<CategoryId>) -> Result<()> {
        let tx = self.conn.transaction()?;
        for tag in tags {
            let Ok(tag) = normalize_tag(tag) else {
                continue;
            };
            assign_category(&tx, &tag, category)?;
        }
        tx.commit()?;
        Ok(())
    }

    fn category_name(&self, id: CategoryId) -> Result<String> {
        Ok(self
            .conn
            .query_row("SELECT name FROM categories WHERE id = ?1", [id.0], |r| {
                r.get(0)
            })?)
    }
}

// -------------------------------------------------------------------- helpers

/// Where the copy of a database at schema `version` is kept before it's
/// upgraded: `tagallery.db` → `tagallery.v6`.
pub fn backup_path(path: &Path, version: i64) -> PathBuf {
    path.with_extension(format!("v{version}"))
}

/// Copies the database (schema `version`) to [`backup_path`], replacing
/// any copy there, then deletes the copies of other versions: only the
/// latest one is kept.
fn backup(conn: &Connection, path: &Path, version: i64) -> Result<()> {
    let target = backup_path(path, version);
    let failed = |reason: String| Error::Backup {
        path: target.clone(),
        reason,
    };
    match std::fs::remove_file(&target) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(failed(e.to_string())),
        _ => {}
    }
    // A consistent copy even with a journal or WAL file next to it.
    let target_str = path_to_str(&target)?;
    conn.execute("VACUUM INTO ?1", [target_str])
        .map_err(|e| failed(e.to_string()))?;

    let (Some(dir), Some(stem)) = (target.parent(), path.file_stem()) else {
        return Ok(());
    };
    let dir = if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    };
    let prefix = format!("{}.v", stem.to_string_lossy());
    for entry in std::fs::read_dir(dir)?.flatten() {
        let name = entry.file_name();
        let Some(old) = name.to_str().and_then(|n| n.strip_prefix(&prefix)) else {
            continue;
        };
        if !old.is_empty() && old.bytes().all(|b| b.is_ascii_digit()) && old != version.to_string()
        {
            // An old copy left behind is harmless; don't stop the upgrade.
            let _ = std::fs::remove_file(entry.path());
        }
    }
    Ok(())
}

/// Upgrades a database at schema `from` to [`SCHEMA_VERSION`], inside the
/// caller's transaction. Returns what [`split_category_tags`] did, if it
/// ran.
fn migrate(
    conn: &Connection,
    from: i64,
    root: Option<&Path>,
) -> Result<(Vec<ImageId>, Vec<String>)> {
    let mut split = Default::default();
    if from < 2 {
        lowercase_tags(conn)?;
    }
    if from < 3
        && let Some(root) = root
    {
        relativize_paths(conn, root)?;
    }
    if from < 4 {
        // Filled in later (see `similar`): computing them needs the files.
        conn.execute_batch(
            "ALTER TABLE images ADD COLUMN hash INTEGER;
             ALTER TABLE images ADD COLUMN width INTEGER;
             ALTER TABLE images ADD COLUMN height INTEGER;",
        )?;
    }
    if from < 5 {
        // A different hash (see `similar`): all are computed again.
        conn.execute_batch(
            "ALTER TABLE images DROP COLUMN hash;
             ALTER TABLE images ADD COLUMN hashes BLOB;",
        )?;
    }
    if from < 6 {
        // Animations' blank frames are no longer hashed (see `similar`):
        // theirs are computed again, and their thumbnails remade with them
        // (see `Library::index`).
        conn.execute_batch(
            "UPDATE images SET hashes = NULL
             WHERE lower(path) LIKE '%.gif' OR lower(path) LIKE '%.webp';",
        )?;
    }
    if from < 7 {
        // Categories go by tag name, not id: unused tags are deleted, and
        // the category must still be there when the name is used again.
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS categories (
                 id    INTEGER PRIMARY KEY,
                 name  TEXT NOT NULL UNIQUE COLLATE NOCASE,
                 color INTEGER
             );
             CREATE TABLE IF NOT EXISTS tag_categories (
                 tag         TEXT PRIMARY KEY COLLATE NOCASE,
                 category_id INTEGER NOT NULL REFERENCES categories(id) ON DELETE CASCADE
             ) WITHOUT ROWID;
             CREATE INDEX IF NOT EXISTS tag_categories_by_category ON tag_categories(category_id);",
        )?;
        split = split_category_tags(conn)?;
    }
    conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    Ok(split)
}

/// Schema 7: tags named like `category: tag` (from before categories)
/// become the tag in that category, split at the first `:` (`aspect: 16:9`
/// is "16:9" in "aspect"), creating the category if needed and merging
/// into an existing tag of that name. Returns the images whose tags
/// changed, and the names that couldn't be split (nothing after the `:`,
/// say `source:`), which are left alone.
fn split_category_tags(conn: &Connection) -> Result<(Vec<ImageId>, Vec<String>)> {
    let old: Vec<Tag> = conn
        .prepare("SELECT id, name FROM tags WHERE instr(name, ':') > 0 ORDER BY name")?
        .query_map([], row_to_tag)?
        .collect::<rusqlite::Result<_>>()?;
    let mut images = Vec::new();
    let mut skipped = Vec::new();
    for tag in old {
        let Ok((category, name)) = categories::split(&tag.name) else {
            skipped.push(tag.name);
            continue;
        };
        let mut stmt = conn.prepare("SELECT image_id FROM image_tags WHERE tag_id = ?1")?;
        let ids = stmt
            .query_map([tag.id.0], |r| r.get(0).map(ImageId))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        images.extend(ids);
        let existing: Option<i64> = conn
            .query_row("SELECT id FROM tags WHERE name = ?1", [&name], |r| r.get(0))
            .optional()?;
        match existing {
            Some(target) => {
                conn.execute(
                    "INSERT OR IGNORE INTO image_tags (image_id, tag_id)
                     SELECT image_id, ?2 FROM image_tags WHERE tag_id = ?1",
                    params![tag.id.0, target],
                )?;
                conn.execute("DELETE FROM tags WHERE id = ?1", [tag.id.0])?;
            }
            None => {
                conn.execute(
                    "UPDATE tags SET name = ?2 WHERE id = ?1",
                    params![tag.id.0, name],
                )?;
            }
        }
        if let Some(category) = category {
            let id = ensure_category(conn, &category)?;
            assign_category(conn, &name, Some(id))?;
        }
    }
    images.sort_unstable();
    images.dedup();
    Ok((images, skipped))
}

/// Subquery yielding `image_id`s that carry all `n` tags. Expects `n` tag-id
/// parameters followed by `n` itself.
fn matching_images_sql(n: usize) -> String {
    format!(
        "SELECT image_id FROM image_tags WHERE tag_id IN ({})
         GROUP BY image_id HAVING COUNT(*) = ?",
        placeholders(n)
    )
}

fn placeholders(n: usize) -> String {
    vec!["?"; n].join(",")
}

fn escape_like(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// Tags are stored trimmed and lowercased, whatever was typed. (Where
/// tags are typed, a `:` separates a category from the tag; see
/// [`crate::categories::split`].)
pub fn normalize_tag(name: &str) -> Result<String> {
    let name = normalize_name(name);
    if name.is_empty() {
        return Err(Error::EmptyTag);
    }
    Ok(name)
}

pub(crate) fn normalize_name(name: &str) -> String {
    name.trim().to_lowercase()
}

/// Migration 1 → 2: lowercases existing tags. Tags that become equal are
/// merged. (SQLite's `lower()` and `NOCASE` only fold ASCII, so this is done
/// here; "Ação" and "AÇÃO" are different tags to SQLite.)
fn lowercase_tags(conn: &Connection) -> Result<()> {
    let tags: Vec<Tag> = conn
        .prepare("SELECT id, name FROM tags")?
        .query_map([], row_to_tag)?
        .collect::<rusqlite::Result<_>>()?;
    for tag in tags {
        let lower = tag.name.to_lowercase();
        if lower == tag.name {
            continue;
        }
        let existing: Option<i64> = conn
            .query_row(
                "SELECT id FROM tags WHERE name = ?1 AND id != ?2",
                params![lower, tag.id.0],
                |r| r.get(0),
            )
            .optional()?;
        match existing {
            Some(target) => {
                conn.execute(
                    "INSERT OR IGNORE INTO image_tags (image_id, tag_id)
                     SELECT image_id, ?2 FROM image_tags WHERE tag_id = ?1",
                    params![tag.id.0, target],
                )?;
                conn.execute("DELETE FROM tags WHERE id = ?1", [tag.id.0])?;
            }
            None => {
                conn.execute(
                    "UPDATE tags SET name = ?2 WHERE id = ?1",
                    params![tag.id.0, lower],
                )?;
            }
        }
    }
    Ok(())
}

fn path_to_str(path: &Path) -> Result<&str> {
    path.to_str()
        .ok_or_else(|| Error::NonUtf8Path(path.to_path_buf()))
}

/// `path` relative to `root` with `/` separators if it's inside it,
/// otherwise unchanged.
fn stored_form(path: &Path, root: &Path) -> Result<String> {
    let Ok(relative) = path.strip_prefix(root) else {
        return Ok(path_to_str(path)?.to_owned());
    };
    let parts = relative
        .components()
        .map(|c| {
            c.as_os_str()
                .to_str()
                .ok_or_else(|| Error::NonUtf8Path(path.to_path_buf()))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(parts.join("/"))
}

/// Schema 3: absolute paths inside `root` become relative. Paths are
/// compared as written and, failing that, with symlinks resolved (when the
/// file still exists). A path that would collide with an existing one is
/// left as it is.
fn relativize_paths(conn: &Connection, root: &Path) -> Result<()> {
    let rows: Vec<(i64, String)> = conn
        .prepare("SELECT id, path FROM images")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (id, stored) in rows {
        let path = Path::new(&stored);
        let inside = if path.starts_with(root) {
            Some(path.to_path_buf())
        } else {
            path.canonicalize().ok().filter(|p| p.starts_with(root))
        };
        let Some(inside) = inside else { continue };
        let Ok(relative) = stored_form(&inside, root) else {
            continue;
        };
        conn.execute(
            "UPDATE OR IGNORE images SET path = ?2 WHERE id = ?1",
            params![id, relative],
        )?;
    }
    Ok(())
}

fn ensure_tag(conn: &Connection, name: &str) -> Result<TagId> {
    conn.execute(
        "INSERT INTO tags (name) VALUES (?1) ON CONFLICT(name) DO NOTHING",
        [name],
    )?;
    Ok(TagId(conn.query_row(
        "SELECT id FROM tags WHERE name = ?1",
        [name],
        |r| r.get(0),
    )?))
}

/// `tags` may be written `category:tag`, which also puts the tag in that
/// category (created if needed).
fn replace_tags(conn: &Connection, image: ImageId, tags: &[&str]) -> Result<()> {
    conn.execute("DELETE FROM image_tags WHERE image_id = ?1", [image.0])?;
    for entry in tags {
        let Ok((category, name)) = categories::split(entry) else {
            continue;
        };
        if let Some(category) = category {
            let id = ensure_category(conn, &category)?;
            assign_category(conn, &name, Some(id))?;
        }
        let tag = ensure_tag(conn, &name)?;
        conn.execute(
            "INSERT OR IGNORE INTO image_tags (image_id, tag_id) VALUES (?1, ?2)",
            [image.0, tag.0],
        )?;
    }
    delete_orphan_tags(conn)
}

fn category_id(conn: &Connection, name: &str) -> Result<Option<CategoryId>> {
    Ok(conn
        .query_row("SELECT id FROM categories WHERE name = ?1", [name], |r| {
            r.get(0).map(CategoryId)
        })
        .optional()?)
}

fn ensure_category(conn: &Connection, name: &str) -> Result<CategoryId> {
    if let Some(id) = category_id(conn, name)? {
        return Ok(id);
    }
    conn.execute("INSERT INTO categories (name) VALUES (?1)", [name])?;
    Ok(CategoryId(conn.last_insert_rowid()))
}

fn assign_category(conn: &Connection, tag: &str, category: Option<CategoryId>) -> Result<()> {
    match category {
        Some(id) => conn.execute(
            "INSERT INTO tag_categories (tag, category_id) VALUES (?1, ?2)
             ON CONFLICT(tag) DO UPDATE SET category_id = excluded.category_id",
            params![tag, id.0],
        )?,
        None => conn.execute("DELETE FROM tag_categories WHERE tag = ?1", [tag])?,
    };
    Ok(())
}

fn row_to_category(r: &rusqlite::Row) -> rusqlite::Result<Category> {
    Ok(Category {
        id: CategoryId(r.get(0)?),
        name: r.get(1)?,
        color: r.get::<_, Option<i64>>(2)?.map(categories::int_to_rgb),
    })
}

fn delete_orphan_tags(conn: &Connection) -> Result<()> {
    conn.execute(
        "DELETE FROM tags WHERE id NOT IN (SELECT DISTINCT tag_id FROM image_tags)",
        [],
    )?;
    Ok(())
}

fn row_to_tag(r: &rusqlite::Row) -> rusqlite::Result<Tag> {
    Ok(Tag {
        id: TagId(r.get(0)?),
        name: r.get(1)?,
    })
}

fn row_to_fingerprint(r: &rusqlite::Row) -> rusqlite::Result<Fingerprint> {
    let hashes = Fingerprint::hashes_from_bytes(&r.get::<_, Vec<u8>>(0)?);
    Ok(Fingerprint {
        hashes,
        width: r.get(1)?,
        height: r.get(2)?,
    })
}

fn row_to_tag_count(r: &rusqlite::Row) -> rusqlite::Result<TagCount> {
    Ok(TagCount {
        tag: row_to_tag(r)?,
        count: r.get::<_, i64>(2)? as u64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Database {
        let mut db = Database::open_in_memory().unwrap();
        db.add_image(Path::new("/p/cat1.jpg"), &["cat", "cute", "indoor"])
            .unwrap();
        db.add_image(Path::new("/p/cat2.jpg"), &["cat", "outdoor"])
            .unwrap();
        db.add_image(Path::new("/p/dog.jpg"), &["dog", "cute", "outdoor"])
            .unwrap();
        db.add_image(Path::new("/p/tree.jpg"), &["tree", "outdoor"])
            .unwrap();
        db
    }

    fn tag(db: &Database, name: &str) -> TagId {
        db.tag_by_name(name).unwrap().unwrap().id
    }

    fn names(images: &[Image]) -> Vec<&str> {
        images
            .iter()
            .map(|i| i.path.file_stem().unwrap().to_str().unwrap())
            .collect()
    }

    fn tag_counts(tags: &[TagCount]) -> Vec<(&str, u64)> {
        tags.iter()
            .map(|t| (t.tag.name.as_str(), t.count))
            .collect()
    }

    fn tag_names(tags: &[Tag]) -> Vec<&str> {
        tags.iter().map(|t| t.name.as_str()).collect()
    }

    #[test]
    fn empty_filter_returns_all() {
        let db = db();
        assert_eq!(
            names(&db.images_with_tags(&[]).unwrap()),
            ["cat1", "cat2", "dog", "tree"]
        );
    }

    #[test]
    fn filter_requires_all_tags() {
        let db = db();
        let f = [tag(&db, "cute"), tag(&db, "outdoor")];
        assert_eq!(names(&db.images_with_tags(&f).unwrap()), ["dog"]);
        let f = [tag(&db, "outdoor")];
        assert_eq!(
            names(&db.images_with_tags(&f).unwrap()),
            ["cat2", "dog", "tree"]
        );
    }

    #[test]
    fn related_tags_come_from_matching_images() {
        let db = db();
        let related = db.related_tags(&[tag(&db, "cat")]).unwrap();
        assert_eq!(
            tag_counts(&related),
            [("cute", 1), ("indoor", 1), ("outdoor", 1)]
        );
        let related = db.related_tags(&[tag(&db, "outdoor")]).unwrap();
        assert_eq!(
            tag_counts(&related),
            [("cat", 1), ("cute", 1), ("dog", 1), ("tree", 1)]
        );
        let related = db
            .related_tags(&[tag(&db, "outdoor"), tag(&db, "cute")])
            .unwrap();
        assert_eq!(tag_counts(&related), [("dog", 1)]);
    }

    #[test]
    fn completion_is_prefix_case_insensitive_and_by_usage() {
        let mut db = db();
        db.add_image(Path::new("/p/car.jpg"), &["car"]).unwrap();
        let got = db.complete_tag("C", 10).unwrap();
        assert_eq!(tag_counts(&got), [("cat", 2), ("cute", 2), ("car", 1)]);
        assert_eq!(db.complete_tag("ca", 1).unwrap().len(), 1);
        assert!(db.complete_tag("%", 10).unwrap().is_empty());
    }

    #[test]
    fn tag_names_are_case_insensitive_and_trimmed() {
        let mut db = db();
        let id = db
            .add_image(Path::new("/p/x.jpg"), &["  CAT ", "", "Cat"])
            .unwrap();
        let tags = db.tags_of(id).unwrap();
        assert_eq!(tags.len(), 1);
        assert_eq!(tags[0].id, tag(&db, "cat"));
        assert_eq!(tags[0].name, "cat");
    }

    #[test]
    fn tags_are_stored_lowercase() {
        let mut db = db();
        let id = db
            .add_image(Path::new("/p/x.jpg"), &["Ação", "ÉCOLE"])
            .unwrap();
        assert_eq!(tag_names(&db.tags_of(id).unwrap()), ["ação", "école"]);
        assert_eq!(
            db.move_tag(tag(&db, "ação"), "Ünïcode").unwrap().name,
            "ünïcode"
        );
        assert_eq!(db.complete_tag("ÜN", 5).unwrap()[0].tag.name, "ünïcode");
    }

    #[test]
    fn migration_lowercases_and_merges_tags() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("old.db");
        {
            let conn = Connection::open(&file).unwrap();
            conn.execute_batch(SCHEMA).unwrap();
            conn.pragma_update(None, "user_version", 1).unwrap();
            conn.execute_batch(
                "INSERT INTO images (id, path) VALUES (1, '/a.jpg'), (2, '/b.jpg');
                 INSERT INTO tags (id, name) VALUES (1, 'Cat'), (2, 'ação'), (3, 'AÇÃO');
                 INSERT INTO image_tags VALUES (1, 1), (1, 2), (2, 3);",
            )
            .unwrap();
        }
        let db = Database::open(&file).unwrap();
        assert_eq!(tag_names(&db.tags_of(ImageId(1)).unwrap()), ["ação", "cat"]);
        assert_eq!(tag_names(&db.tags_of(ImageId(2)).unwrap()), ["ação"]);
        assert_eq!(db.all_tags().unwrap().len(), 2);
    }

    #[test]
    fn re_adding_an_image_replaces_its_tags() {
        let mut db = db();
        let a = db.add_image(Path::new("/p/tree.jpg"), &["plant"]).unwrap();
        assert_eq!(
            db.image_by_path(Path::new("/p/tree.jpg"))
                .unwrap()
                .unwrap()
                .id,
            a
        );
        assert_eq!(db.images_with_tags(&[]).unwrap().len(), 4);
        assert!(
            db.tag_by_name("tree").unwrap().is_none(),
            "orphan tag removed"
        );
    }

    #[test]
    fn rename_tag() {
        let mut db = db();
        let t = tag(&db, "cute");
        db.rename_tag(t, "adorable").unwrap();
        assert_eq!(tag(&db, "adorable"), t);
        assert!(matches!(db.rename_tag(t, "dog"), Err(Error::TagExists(_))));
        assert!(matches!(db.rename_tag(t, "  "), Err(Error::EmptyTag)));
        db.rename_tag(t, " Adorable ").unwrap(); // renaming to itself is fine
        assert_eq!(
            db.tag_by_name("ADORABLE").unwrap().unwrap().name,
            "adorable"
        );
    }

    #[test]
    fn move_tag_merges_into_existing() {
        let mut db = db();
        let cat = tag(&db, "cat");
        let target = db.move_tag(cat, "cute").unwrap();
        assert_eq!(target.name, "cute");
        assert!(db.tag_by_name("cat").unwrap().is_none());
        assert_eq!(
            names(&db.images_with_tags(&[target.id]).unwrap()),
            ["cat1", "cat2", "dog"]
        );
    }

    #[test]
    fn move_tag_to_new_name_creates_it() {
        let mut db = db();
        let target = db.move_tag(tag(&db, "dog"), "puppy").unwrap();
        assert_eq!(names(&db.images_with_tags(&[target.id]).unwrap()), ["dog"]);
    }

    #[test]
    fn remove_image_keeps_db_consistent() {
        let mut db = db();
        let tree = db.image_by_path(Path::new("/p/tree.jpg")).unwrap().unwrap();
        db.remove_image(tree.id).unwrap();
        assert!(db.tag_by_name("tree").unwrap().is_none());
        assert_eq!(
            db.images_with_tags(&[tag(&db, "outdoor")]).unwrap().len(),
            2
        );
    }

    #[test]
    fn paths_inside_the_root_are_stored_relative() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let file = root.join("lib.db");
        let inside = root.join("sub").join("a.png");
        let mut db = Database::open(&file).unwrap();
        db.add_image(&inside, &["x"]).unwrap();
        db.add_image(Path::new("/elsewhere/b.png"), &["x"]).unwrap();

        let stored: Vec<String> = db
            .conn
            .prepare("SELECT path FROM images ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(stored, ["sub/a.png", "/elsewhere/b.png"]);

        let paths: Vec<PathBuf> = db
            .images_with_tags(&[])
            .unwrap()
            .into_iter()
            .map(|i| i.path)
            .collect();
        assert_eq!(paths, [inside.clone(), PathBuf::from("/elsewhere/b.png")]);
        assert!(db.image_by_path(&inside).unwrap().is_some());
    }

    #[test]
    fn migration_makes_paths_relative() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let file = root.join("old.db");
        let inside = format!("{}/pics/a.jpg", root.display());
        {
            let conn = Connection::open(&file).unwrap();
            conn.execute_batch(SCHEMA).unwrap();
            conn.pragma_update(None, "user_version", 2).unwrap();
            conn.execute(
                "INSERT INTO images (id, path) VALUES (1, ?1), (2, '/other/b.jpg')",
                [&inside],
            )
            .unwrap();
        }
        let db = Database::open(&file).unwrap();
        let stored: Vec<String> = db
            .conn
            .prepare("SELECT path FROM images ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(stored, ["pics/a.jpg", "/other/b.jpg"]);
        assert_eq!(
            db.image(ImageId(1)).unwrap().unwrap().path,
            PathBuf::from(inside)
        );
    }

    #[test]
    fn similar_images_are_found_by_hash_distance() {
        let mut db = db();
        let ids: Vec<ImageId> = db
            .images_with_tags(&[])
            .unwrap()
            .iter()
            .map(|i| i.id)
            .collect();
        let print = |hash| Fingerprint {
            hashes: vec![hash],
            width: 10,
            height: 20,
        };
        db.set_fingerprint(ids[0], &print(0)).unwrap();
        db.set_fingerprint(ids[1], &print(0b111)).unwrap();
        db.set_fingerprint(ids[2], &print(u64::MAX)).unwrap();
        // ids[3] has no fingerprint.
        assert_eq!(db.fingerprint(ids[1]).unwrap(), Some(print(0b111)));
        assert_eq!(db.fingerprint(ids[3]).unwrap(), None);
        assert_eq!(
            db.images_without_fingerprint()
                .unwrap()
                .iter()
                .map(|i| i.id)
                .collect::<Vec<_>>(),
            [ids[3]]
        );

        let two = Fingerprint {
            hashes: vec![0xffff_ffff, 0b1],
            width: 1,
            height: 1,
        };
        let found = db.similar_images(&two, 10, None).unwrap();
        let found: Vec<_> = found.iter().map(|s| (s.image.id, s.distance)).collect();
        assert_eq!(found, [(ids[0], 1), (ids[1], 2)]);
        let found = db.similar_images(&print(0), 10, Some(ids[0])).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].fingerprint, print(0b111));

        // A new path starts without one; re-adding keeps it.
        db.add_image(Path::new("/p/cat1.jpg"), &["cat"]).unwrap();
        assert!(db.fingerprint(ids[0]).unwrap().is_some());
    }

    #[test]
    fn migration_adds_fingerprint_columns_and_drops_old_hashes() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("old.db");
        {
            let conn = Connection::open(&file).unwrap();
            conn.execute_batch(SCHEMA).unwrap();
            conn.pragma_update(None, "user_version", 3).unwrap();
            conn.execute(
                "INSERT INTO images (id, path) VALUES (1, 'a.jpg'), (2, 'b.jpg')",
                [],
            )
            .unwrap();
        }
        {
            let db = Database::open(&file).unwrap();
            assert_eq!(db.images_without_fingerprint().unwrap().len(), 2);
            let print = Fingerprint {
                hashes: vec![u64::MAX, 3],
                width: 1,
                height: 2,
            };
            db.set_fingerprint(ImageId(1), &print).unwrap();
            assert_eq!(db.fingerprint(ImageId(1)).unwrap(), Some(print));
        }
        // From schema 4, fingerprints made by the old hash are dropped.
        {
            let conn = Connection::open(&file).unwrap();
            conn.execute_batch(
                "ALTER TABLE images DROP COLUMN hashes;
                 ALTER TABLE images ADD COLUMN hash INTEGER;
                 UPDATE images SET hash = 7, width = 1, height = 1;",
            )
            .unwrap();
            conn.pragma_update(None, "user_version", 4).unwrap();
        }
        let db = Database::open(&file).unwrap();
        assert_eq!(db.images_without_fingerprint().unwrap().len(), 2);
    }

    #[test]
    fn upgrade_splits_old_category_style_tags() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("tagallery.db");
        {
            let mut db = Database::open(&file).unwrap();
            for name in ["a.jpg", "b.jpg", "c.jpg"] {
                let tags: &[&str] = if name == "b.jpg" { &["camera"] } else { &["x"] };
                db.add_image(&dir.path().join(name), tags).unwrap();
            }
            // Written straight in: such names can't be made any more.
            for (name, image) in [
                ("source: phone", 1),
                ("source:camera", 1),
                ("aspect: 16:9", 1),
                ("broken:", 3),
            ] {
                db.conn
                    .execute("INSERT INTO tags (name) VALUES (?1)", [name])
                    .unwrap();
                db.conn
                    .execute(
                        "INSERT INTO image_tags (image_id, tag_id)
                         VALUES (?1, last_insert_rowid())",
                        [image],
                    )
                    .unwrap();
            }
            // Up to date: left alone.
            assert_eq!(db.take_split_tags().unwrap().0, []);
            assert!(db.tag_by_name("source: phone").unwrap().is_some());
            db.conn.pragma_update(None, "user_version", 6).unwrap();
        }
        let mut db = Database::open(&file).unwrap();
        let (images, skipped) = db.take_split_tags().unwrap();
        assert_eq!(names(&images), ["a"]);
        assert_eq!(skipped, ["broken:"]);
        assert_eq!(db.take_split_tags().unwrap(), (vec![], vec![]));
        assert_eq!(
            tag_names(&db.tags_of(ImageId(1)).unwrap()),
            ["16:9", "camera", "phone", "x"]
        );
        assert_eq!(
            names(&db.images_with_tags(&[tag(&db, "camera")]).unwrap()),
            ["a", "b"]
        );
        let cats = db.categories().unwrap();
        let names: Vec<_> = cats.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["aspect", "source"]);
        let (aspect, source) = (cats[0].id, cats[1].id);
        let mut assigned = db.tag_categories().unwrap();
        assigned.sort();
        assert_eq!(
            assigned,
            [
                ("16:9".into(), aspect),
                ("camera".into(), source),
                ("phone".into(), source)
            ]
        );
    }

    #[test]
    fn deleting_a_tag_keeps_the_images() {
        let mut db = db();
        let cute = tag(&db, "cute");
        db.delete_tag(cute).unwrap();
        assert!(db.tag_by_name("cute").unwrap().is_none());
        assert_eq!(db.images_with_tags(&[]).unwrap().len(), 4);
        assert_eq!(
            tag_names(&db.tags_of(ImageId(1)).unwrap()),
            ["cat", "indoor"]
        );
    }

    #[test]
    fn upgrade_keeps_a_copy_of_the_previous_version_only() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("tagallery.db");
        let downgrade = |to: i64| {
            let conn = Connection::open(&file).unwrap();
            conn.pragma_update(None, "user_version", to).unwrap();
        };
        {
            let mut db = Database::open(&file).unwrap();
            db.add_image(&dir.path().join("a.jpg"), &["x"]).unwrap();
        }
        assert!(!backup_path(&file, SCHEMA_VERSION).exists(), "new: no copy");
        // Unrelated files with a similar name are left alone.
        std::fs::write(dir.path().join("tagallery.vbak"), "").unwrap();
        std::fs::write(dir.path().join("other.v3"), "").unwrap();

        downgrade(SCHEMA_VERSION - 2);
        Database::open(&file).unwrap();
        let older = backup_path(&file, SCHEMA_VERSION - 2);
        assert!(older.exists());
        let copy: i64 = Connection::open(&older)
            .unwrap()
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(copy, SCHEMA_VERSION - 2, "copied before the upgrade");
        // Up to date: nothing more happens.
        Database::open(&file).unwrap();
        assert!(older.exists());

        downgrade(SCHEMA_VERSION - 1);
        Database::open(&file).unwrap();
        assert!(backup_path(&file, SCHEMA_VERSION - 1).exists());
        assert!(!older.exists(), "only the latest copy is kept");
        assert!(dir.path().join("tagallery.vbak").exists());
        assert!(dir.path().join("other.v3").exists());
        // The copy is a working database.
        let copy = Connection::open(backup_path(&file, SCHEMA_VERSION - 1)).unwrap();
        let images: i64 = copy
            .query_row("SELECT COUNT(*) FROM images", [], |r| r.get(0))
            .unwrap();
        assert_eq!(images, 1);
    }

    #[test]
    fn migration_recomputes_animations_fingerprints() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("old.db");
        {
            let mut db = Database::open(&file).unwrap();
            let print = Fingerprint {
                hashes: vec![0],
                width: 1,
                height: 1,
            };
            for name in ["a.jpg", "b.GIF", "c.webp"] {
                let id = db.add_image(&dir.path().join(name), &["x"]).unwrap();
                db.set_fingerprint(id, &print).unwrap();
            }
            db.conn.pragma_update(None, "user_version", 5).unwrap();
        }
        let db = Database::open(&file).unwrap();
        let mut names: Vec<_> = db
            .images_without_fingerprint()
            .unwrap()
            .into_iter()
            .map(|i| i.path.file_name().unwrap().to_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["b.GIF", "c.webp"]);
    }

    #[test]
    fn reopening_a_file_keeps_data() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("lib.tagallery");
        Database::open(&file)
            .unwrap()
            .add_image(Path::new("/a.png"), &["x"])
            .unwrap();
        let db = Database::open(&file).unwrap();
        assert_eq!(db.images_with_tags(&[]).unwrap().len(), 1);
    }
}
