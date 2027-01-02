//! The files being worked on. Links are never followed.

use std::fs::{self, Metadata};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use ignore::gitignore::{Gitignore, GitignoreBuilder};

use crate::index::Stat;
use crate::object::Mode;
use crate::{Error, REPO_DIR, Result, fsutil};

/// Files that CAD and EDA tools write beside a design but that are not part
/// of it. `.antaraignore` can re-include any of them with `!pattern`.
const DEFAULT_IGNORES: &[&str] = &[
    // A directory, or a file in Git worktrees and submodules.
    ".git",
    ".DS_Store",
    // KiCad: backups, caches, lock files, local history and autosaves.
    "*-backups/",
    "fp-info-cache",
    "*.lck",
    ".history/",
    "_autosave-*",
    // KiCad: view state of one user, rewritten when a project is closed.
    "*.kicad_prl",
    // SolidCraft: previous version, left by every save.
    "*.bak",
];

/// User's ignore patterns, in `.gitignore` syntax.
const IGNORE_FILE: &str = ".antaraignore";

pub(crate) struct Worktree {
    root: PathBuf,
    tmp: PathBuf,
    ignore: OnceLock<Gitignore>,
}

/// Content that is on disk but not yet at its path; see [`Worktree::prepare`].
pub(crate) struct Prepared {
    path: String,
    temp: PathBuf,
}

impl Worktree {
    pub fn open(root: &Path) -> Worktree {
        let tmp = root.join(REPO_DIR).join("tmp");
        Worktree {
            root: root.to_path_buf(),
            tmp,
            ignore: OnceLock::new(),
        }
    }

    /// The ignore rules. They load on first use, so a mistake in the user's
    /// file only stops the commands that need them.
    fn ignore(&self) -> Result<&Gitignore> {
        if let Some(ignore) = self.ignore.get() {
            return Ok(ignore);
        }
        let mut builder = GitignoreBuilder::new(&self.root);
        let bad = |e: ignore::Error| Error::Invalid(format!("{IGNORE_FILE}: {e}"));
        for pattern in DEFAULT_IGNORES {
            builder.add_line(None, pattern).map_err(bad)?;
        }
        let file = self.root.join(IGNORE_FILE);
        if file.is_file()
            && let Some(e) = builder.add(&file)
        {
            return Err(bad(e));
        }
        let ignore = builder.build().map_err(bad)?;
        Ok(self.ignore.get_or_init(|| ignore))
    }

    fn full(&self, path: &str) -> PathBuf {
        self.root.join(path)
    }

    /// Whether the path or a directory above it matches an ignore pattern.
    pub fn is_ignored(&self, path: &str) -> Result<bool> {
        self.ignored(path, self.metadata(path)?.is_some_and(|m| m.is_dir()))
    }

    fn ignored(&self, path: &str, is_dir: bool) -> Result<bool> {
        Ok(self
            .ignore()?
            .matched_path_or_any_parents(path, is_dir)
            .is_ignore())
    }

    /// Metadata of a path, or `None` if it does not exist. A path that leads
    /// through a link does not exist: it lies outside the working copy.
    pub fn metadata(&self, path: &str) -> Result<Option<Metadata>> {
        let mut found = None;
        let ends = path.match_indices('/').map(|(i, _)| i).chain([path.len()]);
        for end in ends {
            let full = self.full(&path[..end]);
            match fs::symlink_metadata(&full) {
                Ok(m) if end == path.len() => found = Some(m),
                Ok(m) if m.is_dir() => {}
                Ok(_) => return Ok(None),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(Error::io(&full)(e)),
            }
        }
        Ok(found)
    }

    /// The other repository that a path is in or names, if any.
    pub fn nested_repo<'a>(&self, path: &'a str) -> Option<&'a str> {
        let ends = path.match_indices('/').map(|(i, _)| i).chain([path.len()]);
        let mut dirs = ends.map(|end| &path[..end]).filter(|dir| !dir.is_empty());
        dirs.find(|dir| self.full(dir).join(REPO_DIR).is_dir())
    }

    /// Mode and stat of a file or link; `None` for anything else.
    pub fn stat(&self, path: &str) -> Result<Option<(Mode, Stat)>> {
        let meta = self.metadata(path)?;
        let mode = |m: &Metadata| match m {
            m if m.is_symlink() => Some(Mode::Symlink),
            m if m.is_file() => Some(file_mode(m)),
            _ => None,
        };
        Ok(meta.and_then(|m| Some((mode(&m)?, Stat::of(&m)))))
    }

    /// Mode and content of a file or link; `None` for anything else.
    pub fn read(&self, path: &str) -> Result<Option<(Mode, Vec<u8>)>> {
        let Some((mode, _)) = self.stat(path)? else {
            return Ok(None);
        };
        let full = self.full(path);
        if mode != Mode::Symlink {
            return Ok(Some((mode, fs::read(&full).map_err(Error::io(&full))?)));
        }
        let target = fs::read_link(&full).map_err(Error::io(&full))?;
        let target = target.into_os_string().into_string();
        let bad = |_| Error::Invalid(format!("{path}: link target is not valid UTF-8"));
        Ok(Some((mode, target.map_err(bad)?.into_bytes())))
    }

    /// Files at `path` or below it that are not ignored, in no fixed order.
    /// With `all`, ignored files are included.
    pub fn scan(&self, path: &str, all: bool, out: &mut Vec<String>) -> Result<()> {
        match self.metadata(path)? {
            None => Ok(()),
            Some(m) if m.is_dir() => self.scan_dir(path, all, out),
            Some(m) if m.is_file() || m.is_symlink() => {
                out.push(path.to_owned());
                Ok(())
            }
            Some(_) => Ok(()),
        }
    }

    fn scan_dir(&self, dir: &str, all: bool, out: &mut Vec<String>) -> Result<()> {
        let full = self.full(dir);
        for entry in fs::read_dir(&full).map_err(Error::io(&full))? {
            let entry = entry.map_err(Error::io(&full))?;
            let kind = entry.file_type().map_err(Error::io(entry.path()))?;
            let name = entry.file_name();
            let lossy = name.to_string_lossy();
            let path = if dir.is_empty() {
                lossy.to_string()
            } else {
                format!("{dir}/{lossy}")
            };
            if lossy.eq_ignore_ascii_case(REPO_DIR)
                || (!all && self.ignored(&path, kind.is_dir())?)
                || !(kind.is_dir() || kind.is_file() || kind.is_symlink())
            {
                continue;
            }
            if name.to_str().is_none() {
                return Err(Error::Invalid(format!(
                    "{path}: file name is not valid UTF-8"
                )));
            }
            if !kind.is_dir() {
                out.push(path);
            } else if !entry.path().join(REPO_DIR).is_dir() {
                self.scan_dir(&path, all, out)?;
            }
        }
        Ok(())
    }

    /// Whether a directory holds any file, ignored ones included, for which
    /// `expendable` is false.
    pub fn holds_other_files(&self, dir: &str, expendable: &dyn Fn(&str) -> bool) -> Result<bool> {
        let full = self.full(dir);
        for entry in fs::read_dir(&full).map_err(Error::io(&full))? {
            let entry = entry.map_err(Error::io(&full))?;
            let path = format!("{dir}/{}", entry.file_name().to_string_lossy());
            let is_dir = entry.file_type().map_err(Error::io(entry.path()))?.is_dir();
            let other = match is_dir {
                true => self.holds_other_files(&path, expendable)?,
                false => !expendable(&path),
            };
            if other {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Writes a file's content beside the working copy. Nothing visible
    /// changes until [`Worktree::place`].
    pub fn prepare(&self, path: &str, mode: Mode, content: &[u8]) -> Result<Prepared> {
        let (temp, mut file) = fsutil::temp_file(&self.tmp)?;
        let done = match mode {
            Mode::Symlink => fs::remove_file(&temp).and_then(|()| make_link(content, &temp)),
            _ => std::io::Write::write_all(&mut file, content)
                .and_then(|()| set_executable(&file, mode == Mode::Executable)),
        };
        done.map_err(Error::io(self.full(path)))?;
        Ok(Prepared {
            path: path.to_owned(),
            temp,
        })
    }

    /// Moves prepared content to its path. The caller has checked that
    /// nothing valuable is in the way.
    pub fn place(&self, prepared: &Prepared) -> Result<()> {
        let full = self.full(&prepared.path);
        if full.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            remove_empty_dirs(&full)?;
        }
        if let Some(dir) = full.parent() {
            fs::create_dir_all(dir).map_err(Error::io(dir))?;
        }
        fs::rename(&prepared.temp, &full).map_err(Error::io(&full))
    }

    /// Deletes a file and the directories this leaves empty.
    pub fn remove(&self, path: &str) -> Result<()> {
        if self.metadata(path)?.is_none_or(|m| m.is_dir()) {
            return Ok(());
        }
        let full = self.full(path);
        fs::remove_file(&full).map_err(Error::io(&full))?;
        for dir in full.ancestors().skip(1).take_while(|d| *d != self.root) {
            if fs::remove_dir(dir).is_err() {
                break;
            }
        }
        Ok(())
    }
}

#[cfg(unix)]
fn make_link(target: &[u8], at: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    std::os::unix::fs::symlink(std::ffi::OsStr::from_bytes(target), at)
}

#[cfg(not(unix))]
fn make_link(_: &[u8], _: &Path) -> std::io::Result<()> {
    Err(std::io::Error::other("links need a Unix system"))
}

fn remove_empty_dirs(dir: &Path) -> Result<()> {
    for entry in fs::read_dir(dir).map_err(Error::io(dir))? {
        remove_empty_dirs(&entry.map_err(Error::io(dir))?.path())?;
    }
    fs::remove_dir(dir).map_err(Error::io(dir))
}

#[cfg(unix)]
fn file_mode(meta: &Metadata) -> Mode {
    use std::os::unix::fs::PermissionsExt;
    if meta.permissions().mode() & 0o100 != 0 {
        Mode::Executable
    } else {
        Mode::File
    }
}

#[cfg(not(unix))]
fn file_mode(_: &Metadata) -> Mode {
    Mode::File
}

#[cfg(unix)]
fn set_executable(file: &fs::File, executable: bool) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    if !executable {
        return Ok(());
    }
    let mode = file.metadata()?.permissions().mode();
    // Give execute wherever the umask left read.
    file.set_permissions(fs::Permissions::from_mode(mode | (mode & 0o444) >> 2))
}

#[cfg(not(unix))]
fn set_executable(_: &fs::File, _: bool) -> std::io::Result<()> {
    Ok(())
}
