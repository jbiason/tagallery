// Tagallery: an image gallery that sorts pictures by tags.
// Copyright (C) 2026 Julio Biason
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Tagallery core: storage, tagging, filtering and navigation state, the
//! similarity search, and the background work an interface needs.
//! Deliberately free of any GUI toolkit so front ends can be swapped: they
//! draw, handle input, and call in here. Background work wakes them through
//! a [`workers::Notify`] callback.

pub mod add_queue;
pub mod background;
pub mod categories;
pub mod db;
pub mod gallery;
pub mod library;
pub mod picture;
pub mod similar;
pub mod similar_search;
pub mod tag_change;
pub mod tag_editor;
pub mod tagfile;
pub mod thumbs;
pub mod vaults;
pub mod workers;

use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("image error: {0}")]
    Image(#[from] image::ImageError),
    #[error("library was created by a newer version (schema {0})")]
    UnsupportedSchema(i64),
    #[error("a tag named {0:?} already exists")]
    TagExists(String),
    #[error("tag names cannot be empty")]
    EmptyTag,
    #[error("a category named {0:?} already exists")]
    CategoryExists(String),
    #[error("category names cannot be empty")]
    EmptyCategory,
    #[error("{0:?}: category names cannot contain “:” (it separates a category from a tag)")]
    ColonInName(String),
    #[error("not a file: {0:?}")]
    NotAFile(PathBuf),
    #[error("path is not valid UTF-8: {0:?}")]
    NonUtf8Path(PathBuf),
    #[error("{} is outside the library folder {} (images must be in the database's folder or below it)", path.display(), root.display())]
    OutsideLibrary { path: PathBuf, root: PathBuf },
    /// The file couldn't be moved to the trash (nothing was deleted); it
    /// can still be deleted for good, see [`library::Removal`].
    #[error("couldn't move {} to the trash: {reason}", path.display())]
    Trash { path: PathBuf, reason: String },
    #[error("the image is no longer in the library")]
    UnknownImage(db::ImageId),
    /// The copy made before upgrading an older library failed; the
    /// library was left as it was.
    #[error("couldn't back up the library to {} before upgrading it: {reason}", path.display())]
    Backup { path: PathBuf, reason: String },
    #[error("{} can't replace itself", .0.display())]
    SameImage(PathBuf),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;
