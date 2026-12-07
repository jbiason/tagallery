// Tagallery: an image gallery that sorts pictures by tags.
// Copyright (C) 2026 Julio Biason
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The list of known libraries ("vaults"), kept in a small TOML file in the
//! user's configuration folder (`~/.config/tagallery/tagallery.toml` on
//! Linux).
//!
//! A vault is a path like the ones `--db-path` takes: a database file, or a
//! folder meaning `<folder>/tagallery.db`.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Database file name used when a vault (or `--db-path`) is a folder.
pub const DEFAULT_DB_NAME: &str = "tagallery.db";

#[derive(Debug, thiserror::Error)]
pub enum VaultError {
    #[error("I/O error on {}: {source}", path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{} is not a valid vault list: {source}", path.display())]
    Parse {
        path: PathBuf,
        source: toml::de::Error,
    },
    #[error("can't save the vault list: {0}")]
    Serialize(#[from] toml::ser::Error),
    #[error("at least one vault must remain")]
    LastVault,
    #[error("no configuration folder found for this user")]
    NoConfigDir,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Vaults {
    #[serde(skip)]
    file: PathBuf,
    #[serde(default)]
    vaults: Vec<PathBuf>,
}

/// The database file a vault (or `--db-path`) refers to.
pub fn db_file(path: &Path) -> PathBuf {
    if path.is_dir() {
        path.join(DEFAULT_DB_NAME)
    } else {
        path.to_path_buf()
    }
}

/// `~/.config/tagallery/tagallery.toml`, or the platform's equivalent.
pub fn default_file() -> Result<PathBuf, VaultError> {
    let dir = dirs::config_dir().ok_or(VaultError::NoConfigDir)?;
    Ok(dir.join("tagallery").join("tagallery.toml"))
}

impl Vaults {
    /// Reads the vault list; `None` when the file doesn't exist yet (first
    /// run).
    pub fn load(file: &Path) -> Result<Option<Self>, VaultError> {
        let text = match std::fs::read_to_string(file) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(source) => {
                return Err(VaultError::Io {
                    path: file.to_path_buf(),
                    source,
                });
            }
        };
        let mut vaults: Self = toml::from_str(&text).map_err(|source| VaultError::Parse {
            path: file.to_path_buf(),
            source,
        })?;
        vaults.file = file.to_path_buf();
        Ok(Some(vaults))
    }

    /// An empty list that [`save`](Self::save)s to `file`.
    pub fn new(file: &Path) -> Self {
        Self {
            file: file.to_path_buf(),
            vaults: Vec::new(),
        }
    }

    pub fn list(&self) -> &[PathBuf] {
        &self.vaults
    }

    /// Adds a vault (made absolute) unless it's already listed. Returns the
    /// stored path.
    pub fn add(&mut self, path: &Path) -> Result<PathBuf, VaultError> {
        let path = std::path::absolute(path).map_err(|source| VaultError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let path = path.canonicalize().unwrap_or(path);
        if !self.vaults.contains(&path) {
            self.vaults.push(path.clone());
        }
        Ok(path)
    }

    /// Removes a vault from the list (its files are left alone). The last
    /// one can't be removed.
    pub fn remove(&mut self, path: &Path) -> Result<(), VaultError> {
        if self.vaults.len() <= 1 && self.vaults.iter().any(|v| v == path) {
            return Err(VaultError::LastVault);
        }
        self.vaults.retain(|v| v != path);
        Ok(())
    }

    pub fn save(&self) -> Result<(), VaultError> {
        let io = |source| VaultError::Io {
            path: self.file.clone(),
            source,
        };
        if let Some(dir) = self.file.parent() {
            std::fs::create_dir_all(dir).map_err(io)?;
        }
        std::fs::write(&self.file, toml::to_string(self)?).map_err(io)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_is_first_run() {
        let dir = tempfile::tempdir().unwrap();
        assert!(
            Vaults::load(&dir.path().join("none.toml"))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn round_trip_without_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("conf").join("tagallery.toml");
        let mut vaults = Vaults::new(&file);
        let a = vaults.add(dir.path()).unwrap();
        vaults.add(dir.path()).unwrap();
        vaults.add(&dir.path().join("b.db")).unwrap();
        vaults.save().unwrap();

        let loaded = Vaults::load(&file).unwrap().unwrap();
        assert_eq!(loaded.list().len(), 2);
        assert_eq!(loaded.list()[0], a);
    }

    #[test]
    fn last_vault_stays() {
        let dir = tempfile::tempdir().unwrap();
        let mut vaults = Vaults::new(&dir.path().join("t.toml"));
        let a = vaults.add(&dir.path().join("a.db")).unwrap();
        let b = vaults.add(&dir.path().join("b.db")).unwrap();
        vaults.remove(&a).unwrap();
        assert!(matches!(vaults.remove(&b), Err(VaultError::LastVault)));
        assert_eq!(vaults.list(), [b]);
    }

    #[test]
    fn folder_means_default_db() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(db_file(dir.path()), dir.path().join(DEFAULT_DB_NAME));
        let file = dir.path().join("x.db");
        assert_eq!(db_file(&file), file);
    }
}
