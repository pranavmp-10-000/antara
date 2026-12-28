//! Core of Antara: the object store, repository and change-record model.
//!
//! This crate knows nothing about the command line or any CAD/EDA format.
//! See `docs/ROADMAP.md` for what lands here and when.

pub mod archive;
pub mod cbor;
pub mod change;
mod chunk;
mod delta;
pub mod driver;
mod error;
pub mod fsutil;
mod gc;
mod hash;
pub mod history;
mod index;
pub mod locks;
pub mod model;
pub mod object;
mod pack;
pub mod refs;
pub mod repo;
pub mod store;
mod worktree;

pub use error::{Error, Result};
pub use hash::Hash;
pub use index::{Index, IndexEntry, is_under};
pub use repo::Repo;

/// Name of the directory that holds a repository's data.
pub const REPO_DIR: &str = ".antara";
