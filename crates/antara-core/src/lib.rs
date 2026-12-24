//! Core of Antara: the object store, repository and change-record model.
//!
//! This crate knows nothing about the command line or any CAD/EDA format.
//! See `docs/ROADMAP.md` for what lands here and when.

/// Name of the directory that holds a repository's data.
pub const REPO_DIR: &str = ".antara";
