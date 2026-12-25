//! Branches and `HEAD`.
//!
//! A branch is a file `refs/heads/<name>` that holds a commit hash. `HEAD`
//! holds `ref: <branch>` or, when detached, a commit hash.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::{Error, Hash, Result, fsutil, object};

/// What is checked out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Head {
    /// A branch, which may not have a commit yet.
    Branch(String),
    /// A commit without a branch.
    Detached(Hash),
}

/// Reads and writes the references of one repository.
pub struct Refs {
    dir: PathBuf,
}

impl Refs {
    /// Opens the references inside the repository directory `dir`.
    pub fn open(dir: &Path) -> Refs {
        Refs {
            dir: dir.to_path_buf(),
        }
    }

    fn heads(&self) -> PathBuf {
        self.dir.join("refs").join("heads")
    }

    fn write(&self, path: &Path, text: &str) -> Result<()> {
        fsutil::write_atomic(&self.dir.join("tmp"), path, format!("{text}\n").as_bytes())
    }

    /// Reads `HEAD`.
    pub fn head(&self) -> Result<Head> {
        let path = self.dir.join("HEAD");
        let text = fs::read_to_string(&path).map_err(Error::io(&path))?;
        let text = text.trim_end();
        match text.strip_prefix("ref: ") {
            Some(name) => check_name(name).map(|()| Head::Branch(name.to_owned())),
            None => text.parse().map(Head::Detached),
        }
        .map_err(|_| Error::Corrupt("HEAD".into()))
    }

    /// Points `HEAD` at a branch or commit.
    pub fn set_head(&self, head: &Head) -> Result<()> {
        let text = match head {
            Head::Branch(name) => format!("ref: {name}"),
            Head::Detached(hash) => hash.to_string(),
        };
        self.write(&self.dir.join("HEAD"), &text)
    }

    /// The commit a branch points at, or `None` if it does not exist.
    pub fn branch(&self, name: &str) -> Result<Option<Hash>> {
        check_name(name)?;
        let path = self.heads().join(name);
        match fs::read_to_string(&path) {
            Ok(text) => {
                let hash = text.trim_end().parse();
                hash.map(Some)
                    .map_err(|_| Error::Corrupt(format!("branch {name}")))
            }
            // `a/b` cannot exist when `a` is a branch, and `a` may be a directory.
            Err(e) if absent(e.kind()) => Ok(None),
            Err(e) => Err(Error::io(&path)(e)),
        }
    }

    /// Creates or moves a branch.
    pub fn set_branch(&self, name: &str, commit: &Hash) -> Result<()> {
        check_name(name)?;
        let path = self.heads().join(name);
        let clash = || Error::Refused(format!("branch {name:?} clashes with an existing branch"));
        if path.is_dir() && !prune_empty(&path) {
            return Err(clash());
        }
        if let Some(dir) = path.parent() {
            fsutil::create_dirs(dir).map_err(|_| clash())?;
        }
        self.write(&path, &commit.to_string())
    }

    /// Deletes a branch.
    pub fn delete_branch(&self, name: &str) -> Result<()> {
        check_name(name)?;
        let path = self.heads().join(name);
        fs::remove_file(&path).map_err(Error::io(&path))?;
        fsutil::sync_parent(&path)?;
        for dir in path.ancestors().skip(1).take_while(|d| *d != self.heads()) {
            if fs::remove_dir(dir).is_err() {
                break;
            }
        }
        Ok(())
    }

    /// Lists branch names in ascending order.
    pub fn names(&self) -> Result<Vec<String>> {
        let mut names = Vec::new();
        list(&self.heads(), "", &mut names)?;
        // Skips files that are not branches, such as `.DS_Store`.
        names.retain(|n| check_name(n).is_ok());
        names.sort();
        Ok(names)
    }

    /// Lists branches in ascending order of name.
    pub fn branches(&self) -> Result<Vec<(String, Hash)>> {
        let mut out = Vec::new();
        for name in self.names()? {
            if let Some(hash) = self.branch(&name)? {
                out.push((name, hash));
            }
        }
        Ok(out)
    }
}

fn absent(kind: ErrorKind) -> bool {
    matches!(
        kind,
        ErrorKind::NotFound | ErrorKind::NotADirectory | ErrorKind::IsADirectory
    )
}

/// Removes a directory that holds nothing but empty directories.
fn prune_empty(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    entries
        .flatten()
        .all(|e| e.path().is_dir() && prune_empty(&e.path()))
        && fs::remove_dir(dir).is_ok()
}

fn list(dir: &Path, prefix: &str, out: &mut Vec<String>) -> Result<()> {
    for entry in fs::read_dir(dir).map_err(Error::io(dir))? {
        let entry = entry.map_err(Error::io(dir))?;
        let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
        if entry.path().is_dir() {
            list(&entry.path(), &format!("{name}/"), out)?;
        } else {
            out.push(name);
        }
    }
    Ok(())
}

/// Checks that a branch name is safe as a path and unambiguous as a revision.
pub fn check_name(name: &str) -> Result<()> {
    let part_ok = |p: &str| object::valid_name(p) && !p.starts_with('.') && !p.ends_with(".lock");
    let char_ok = |c: char| !c.is_control() && !" ~^:?*[\\".contains(c);
    let ok = !matches!(name, "HEAD" | "@")
        && !name.starts_with('-')
        && !name.contains("..")
        && name.split('/').all(part_ok)
        && name.chars().all(char_ok);
    if ok {
        Ok(())
    } else {
        Err(Error::Invalid(format!("invalid branch name: {name:?}")))
    }
}
