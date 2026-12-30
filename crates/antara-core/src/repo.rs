//! A repository: history, staged state and working copy together.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File, TryLockError};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use crate::archive::Content;
use crate::gc::Plan;
use crate::index::{Clock, Stat, is_under, under};
use crate::locks::{self, FileLock, Locks};
use crate::object::{Commit, Kind, Mode, Tree, TreeEntry};
use crate::refs::{Head, Refs, check_name};
use crate::store::{Batch, Gc, Store, content_hash, hash_file};
use crate::worktree::Worktree;
use crate::{Error, Hash, Index, IndexEntry, REPO_DIR, Result, fsutil};

/// Branch that a new repository starts on.
pub const DEFAULT_BRANCH: &str = "main";

/// Layout version of the repository directory. 1 had neither packs nor
/// compression, 2 no differences between objects, 3 stored archives whole. All
/// are still read, and the first change makes them 4.
const FORMAT: &str = "4";
const OLD_FORMATS: [&str; 3] = ["1", "2", "3"];

/// Limits that stop a hostile tree object from exhausting memory.
const MAX_ENTRIES: usize = 5_000_000;
/// A directory counts as this many files, because it takes a read.
const DIR_COST: usize = 25;
const MAX_TREE_DEPTH: usize = 256;

/// Every file of a snapshot, keyed by path from the root.
pub type Files = BTreeMap<String, IndexEntry>;

/// One state of the design files, to compare with another.
pub struct Snapshot {
    /// Every file.
    pub files: Files,
    /// Whether content comes from the working copy instead of the store.
    working: bool,
}

/// An object that must be kept, and what needs it.
type Root = (Hash, Kind, String);

/// How a file differs between two states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// Only in the new state.
    Added,
    /// In both, with different content or mode.
    Modified,
    /// Only in the old state.
    Deleted,
}

/// The result of [`Repo::status`].
#[derive(Debug, Default)]
pub struct Status {
    /// `HEAD` against the index.
    pub staged: Vec<(String, Change)>,
    /// The index against the working copy.
    pub unstaged: Vec<(String, Change)>,
    /// Files that are neither tracked nor ignored.
    pub untracked: Vec<String>,
}

/// The result of [`Repo::fsck`].
#[derive(Debug, Default)]
pub struct Fsck {
    /// Objects that were read and verified.
    pub objects: usize,
    /// Verified objects that no branch, `HEAD` or index entry leads to.
    pub unreachable: usize,
    /// What is wrong; empty for a healthy repository.
    pub problems: Vec<String>,
}

/// An open repository.
pub struct Repo {
    root: PathBuf,
    dir: PathBuf,
    /// Object storage.
    pub store: Store,
    /// Branches and `HEAD`.
    pub refs: Refs,
    worktree: Worktree,
}

/// Held while a command changes the repository. The operating system releases
/// it when the process ends, so a killed command never leaves a stale lock.
struct Lock(#[allow(dead_code)] File);

impl Repo {
    /// Creates a repository in `root`, or completes an interrupted creation.
    /// Returns whether it was new.
    pub fn init(root: &Path) -> Result<bool> {
        let dir = root.join(REPO_DIR);
        if dir.join("format").exists() {
            Repo::open(root)?;
            return Ok(false);
        }
        for sub in ["objects", "packs", "refs/heads", "tmp"] {
            let sub = dir.join(sub);
            fs::create_dir_all(&sub).map_err(Error::io(&sub))?;
        }
        Refs::open(&dir).set_head(&Head::Branch(DEFAULT_BRANCH.into()))?;
        // Written last: a directory without it is not a repository yet.
        fsutil::write_atomic(&dir.join("tmp"), &dir.join("format"), FORMAT.as_bytes())?;
        Ok(true)
    }

    /// Opens the repository that contains `start`.
    pub fn discover(start: &Path) -> Result<Repo> {
        let start = start.canonicalize().map_err(Error::io(start))?;
        let root = start
            .ancestors()
            .find(|d| d.join(REPO_DIR).join("format").is_file());
        let missing = || Error::NotFound("not in an Antara repository (run `antara init`)".into());
        Repo::open(root.ok_or_else(missing)?)
    }

    fn open(root: &Path) -> Result<Repo> {
        let dir = root.join(REPO_DIR);
        let format = fs::read_to_string(dir.join("format")).map_err(Error::io(&dir))?;
        if format.trim_end() != FORMAT && !OLD_FORMATS.contains(&format.trim_end()) {
            let format = format.trim_end();
            return Err(Error::Invalid(format!(
                "repository format {format:?}; update Antara"
            )));
        }
        Ok(Repo {
            store: Store::open(&dir),
            refs: Refs::open(&dir),
            worktree: Worktree::open(root),
            root: root.to_path_buf(),
            dir,
        })
    }

    /// Root of the working copy.
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn lock(&self) -> Result<Lock> {
        let start = Instant::now();
        loop {
            if let Some(lock) = self.try_lock()? {
                let path = self.dir.join("format");
                let format = fsutil::read_optional(&path)?.unwrap_or_default();
                if OLD_FORMATS.iter().any(|old| old.as_bytes() == format) {
                    // An older Antara must not take what follows for damage.
                    fsutil::write_atomic(&self.dir.join("tmp"), &path, FORMAT.as_bytes())?;
                }
                return Ok(lock);
            }
            if start.elapsed() > Duration::from_secs(10) {
                return Err(Error::Refused(
                    "another antara command is running here".into(),
                ));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn try_lock(&self) -> Result<Option<Lock>> {
        let path = self.dir.join("lock");
        let file = File::options().create(true).append(true).open(&path);
        let file = file.map_err(Error::io(&path))?;
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(e)) => return Err(Error::io(&path)(e)),
        }
        // Whatever is in `tmp` now was left by a process that died.
        let tmp = self.dir.join("tmp");
        for entry in fs::read_dir(&tmp).map_err(Error::io(&tmp))?.flatten() {
            let _ = fs::remove_file(entry.path());
        }
        Ok(Some(Lock(file)))
    }

    /// Reads the index.
    pub fn index(&self) -> Result<Index> {
        Index::load(&self.dir.join("index"))
    }

    fn save_index(&self, index: &Index) -> Result<()> {
        index.save(&self.dir.join("tmp"), &self.dir.join("index"))
    }

    /// Turns a path typed in directory `cwd` into a path from the root; the
    /// root itself is the empty string.
    pub fn relative(&self, cwd: &Path, path: &Path) -> Result<String> {
        let outside = || Error::Invalid(format!("{} is outside the repository", path.display()));
        let cwd = cwd.canonicalize().map_err(Error::io(cwd))?;
        let mut full = PathBuf::new();
        for part in cwd.join(path).components() {
            match part {
                Component::ParentDir => {
                    full.pop();
                }
                Component::CurDir => {}
                part => full.push(part),
            }
        }
        // An absolute path may reach the root through a link. What follows need
        // not exist any more.
        if !full.starts_with(&self.root) {
            let ancestors: Vec<&Path> = full.ancestors().collect();
            let inside = ancestors.into_iter().rev().find_map(|dir| {
                let real = dir.canonicalize().ok()?;
                let rest = full.strip_prefix(dir).ok()?;
                real.starts_with(&self.root).then(|| real.join(rest))
            });
            full = inside.ok_or_else(outside)?;
        }
        let rest = full.strip_prefix(&self.root).map_err(|_| outside())?;
        let parts: Option<Vec<&str>> = rest.iter().map(|p| p.to_str()).collect();
        let parts = parts
            .ok_or_else(|| Error::Invalid(format!("{} is not valid UTF-8", path.display())))?;
        if parts.iter().any(|p| p.eq_ignore_ascii_case(REPO_DIR)) {
            return Err(Error::Invalid(format!("{REPO_DIR} belongs to Antara")));
        }
        if parts.len() > MAX_TREE_DEPTH {
            return Err(too_deep(path));
        }
        Ok(parts.join("/"))
    }

    /// The commit that `HEAD` points at, or `None` before the first commit.
    pub fn head_commit(&self) -> Result<Option<Hash>> {
        match self.refs.head()? {
            Head::Branch(name) => self.refs.branch(&name),
            Head::Detached(hash) => Ok(Some(hash)),
        }
    }

    /// Finds the commit named by `HEAD`, a branch, or a hash prefix of at
    /// least four digits, followed by any number of `~`, `~N` or `^`.
    pub fn resolve(&self, rev: &str) -> Result<Hash> {
        let split = rev.find(['~', '^']).unwrap_or(rev.len());
        let (base, mut steps) = rev.split_at(split);
        let unknown = || Error::NotFound(format!("unknown revision: {rev:?}"));
        let mut hash = match base {
            "HEAD" | "@" => self
                .head_commit()?
                .ok_or_else(|| Error::NotFound("there are no commits yet".into()))?,
            _ => {
                // A damaged branch is an error, not another name for a hash.
                let branch = match check_name(base) {
                    Ok(()) => self.refs.branch(base)?,
                    Err(_) => None,
                };
                match branch {
                    Some(hash) => hash,
                    None => self.by_prefix(base)?.ok_or_else(unknown)?,
                }
            }
        };
        while let Some(rest) = steps.strip_prefix(['~', '^']) {
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            let count = match &rest[..digits] {
                "" => 1,
                _ if steps.starts_with('^') => return Err(unknown()),
                n => n.parse::<u32>().map_err(|_| unknown())?,
            };
            for _ in 0..count {
                let commit = self.store.commit(&hash)?;
                hash = *commit.parents.first().ok_or_else(|| {
                    Error::NotFound(format!("{rev:?} goes back past the first commit"))
                })?;
            }
            steps = &rest[digits..];
        }
        if steps.is_empty() {
            Ok(hash)
        } else {
            Err(unknown())
        }
    }

    fn by_prefix(&self, prefix: &str) -> Result<Option<Hash>> {
        if prefix.len() < 4 || !prefix.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(None);
        }
        let prefix = prefix.to_ascii_lowercase();
        let is_commit = |hash: &Hash| self.store.kind(hash) == Some(Kind::Commit);
        if let Ok(hash) = prefix.parse::<Hash>() {
            return Ok(Some(hash).filter(is_commit));
        }
        let mut found = None;
        for hash in self.store.list()? {
            if hash.to_string().starts_with(&prefix) && is_commit(&hash) {
                if found.is_some() {
                    return Err(Error::Invalid(format!("{prefix} matches several commits")));
                }
                found = Some(hash);
            }
        }
        Ok(found)
    }

    /// Lists every file of a tree.
    pub fn tree_files(&self, tree: &Hash) -> Result<Files> {
        let mut out = Files::new();
        let mut budget = MAX_ENTRIES;
        self.flatten(tree, "", 0, &mut budget, &mut out)?;
        Ok(out)
    }

    fn flatten(
        &self,
        tree: &Hash,
        prefix: &str,
        depth: usize,
        budget: &mut usize,
        out: &mut Files,
    ) -> Result<()> {
        if depth > MAX_TREE_DEPTH {
            return Err(Error::Corrupt(format!("tree {tree}: nested too deeply")));
        }
        for entry in self.store.tree(tree)?.entries {
            // Directories count too: a few trees that contain each other can
            // stand for more of them than there is time for.
            let cost = if entry.mode == Mode::Dir { DIR_COST } else { 1 };
            *budget = budget
                .checked_sub(cost)
                .ok_or_else(|| Error::Corrupt("tree has too many entries".into()))?;
            let path = format!("{prefix}{}", entry.name);
            if entry.mode == Mode::Dir {
                self.flatten(&entry.hash, &format!("{path}/"), depth + 1, budget, out)?;
            } else {
                out.insert(
                    path,
                    IndexEntry {
                        mode: entry.mode,
                        hash: entry.hash,
                    },
                );
            }
        }
        Ok(())
    }

    /// Lists every file of a commit; no commit has no files.
    pub fn commit_files(&self, commit: Option<&Hash>) -> Result<Files> {
        match commit {
            Some(hash) => self.tree_files(&self.store.commit(hash)?.tree),
            None => Ok(Files::new()),
        }
    }

    /// Stores the directory made of `files`, whose paths all start with the
    /// same `skip` bytes.
    fn write_tree(batch: &mut Batch, files: &[(&str, &IndexEntry)], skip: usize) -> Result<Hash> {
        let mut tree = Tree::default();
        let mut rest = files;
        while let Some((path, entry)) = rest.first() {
            let name = &path[skip..];
            let (name, mode, hash, used) = match name.split_once('/') {
                None => (name, entry.mode, entry.hash, 1),
                Some((dir, _)) => {
                    let inside = skip + dir.len() + 1;
                    let same = |p: &str| p.get(skip..inside) == path.get(skip..inside);
                    let n = rest.iter().take_while(|(p, _)| same(p)).count();
                    (
                        dir,
                        Mode::Dir,
                        Self::write_tree(batch, &rest[..n], inside)?,
                        n,
                    )
                }
            };
            tree.entries.push(TreeEntry {
                name: name.to_owned(),
                mode,
                hash,
            });
            rest = &rest[used..];
        }
        // Paths sort `a-b` before `a/b`, names sort `a` before `a-b`.
        tree.entries.sort_by(|a, b| a.name.cmp(&b.name));
        batch.put(Kind::Tree, &tree.encode())
    }

    /// Mode, hash and stat of a file in the working copy; `None` if there is
    /// none. Reads the file only if its stat is not the recorded one.
    fn working(&self, path: &str, index: &Index) -> Result<Option<(IndexEntry, Stat)>> {
        // Taken before the content, so that a later edit shows.
        let Some((mode, stat)) = self.worktree.stat(path)? else {
            return Ok(None);
        };
        let known = index.entries.get(path);
        if let Some(known) = known.filter(|e| e.mode == mode)
            && index.stats.get(path) == Some(&stat)
        {
            return Ok(Some((known.clone(), stat)));
        }
        let Some((mode, content)) = self.worktree.read(path)? else {
            return Ok(None);
        };
        // The same content can have another blob if the chunking ever changes.
        let sum = content_hash(&content);
        let same = |e: &&IndexEntry| self.store.blob(&e.hash).is_ok_and(|b| b.content == sum);
        let hash = known
            .filter(same)
            .map_or_else(|| hash_file(&content), |e| e.hash);
        Ok(Some((IndexEntry { mode, hash }, stat)))
    }

    /// Stages additions, edits and deletions at or below each path. Ignored
    /// files are skipped unless they are tracked, or `force` is set and they
    /// are named directly. `force` also stores unchanged files again if their
    /// stored copy is damaged.
    pub fn add(&self, paths: &[String], force: bool) -> Result<()> {
        let _lock = self.lock()?;
        let mut index = self.index()?;
        let clock = Clock::read(&self.dir.join("tmp"));
        let mut batch = self.store.batch();
        // Only to recognize content, so a damaged history does not matter.
        let head = self.head_commit().ok().flatten();
        let head = self.commit_files(head.as_ref()).unwrap_or_default();
        for path in paths {
            if let Some(other) = self.worktree.nested_repo(path) {
                return Err(Error::Refused(format!(
                    "{other} is a repository of its own"
                )));
            }
            let ignored = !path.is_empty() && self.worktree.is_ignored(path)?;
            if ignored && !force && under(&index.entries, path).next().is_none() {
                return Err(Error::Refused(format!(
                    "{path} is ignored (use --force to add it)"
                )));
            }
            let mut found = Vec::new();
            self.worktree.scan(path, force && ignored, &mut found)?;
            let tracked: Vec<String> = under(&index.entries, path).map(|e| e.0.clone()).collect();
            if found.is_empty() && tracked.is_empty() {
                let exists = path.is_empty() || self.worktree.metadata(path)?.is_some();
                if !exists {
                    return Err(Error::NotFound(format!("no such file: {path}")));
                }
            }
            for path in found.into_iter().chain(tracked).collect::<BTreeSet<_>>() {
                if path.split('/').count() > MAX_TREE_DEPTH {
                    return Err(too_deep(Path::new(&path)));
                }
                let Some((mode, stat)) = self.worktree.stat(&path)? else {
                    index.remove(&path);
                    continue;
                };
                let staged = index.entries.get(&path).filter(|e| e.mode == mode);
                let stored = |e: &IndexEntry| match force {
                    true => self.store.read_file(&e.hash).is_ok(),
                    false => self.store.has_file(&e.hash),
                };
                // Adding a file again also repairs a store that lost it.
                if index.stats.get(&path) == Some(&stat) && staged.is_some_and(stored) {
                    continue;
                }
                if let Some((mode, content)) = self.worktree.read(&path)? {
                    let known = [head.get(&path), index.entries.get(&path)];
                    let known: Vec<Hash> = known.into_iter().flatten().map(|e| e.hash).collect();
                    let hash = batch.put_file_like(&content, &known)?;
                    index.insert(&path, IndexEntry { mode, hash });
                    if clock.settled(&stat) {
                        index.stats.insert(path, stat);
                    }
                }
            }
        }
        batch.finish()?;
        self.save_index(&index)
    }

    /// Compares `HEAD`, the index and the working copy.
    pub fn status(&self) -> Result<Status> {
        let head = self.commit_files(self.head_commit()?.as_ref())?;
        let mut index = self.index()?;
        let clock = Clock::read(&self.dir.join("tmp"));
        let mut status = Status {
            staged: self.changed_files((&head, false), (&index.entries, false)),
            ..Status::default()
        };
        let mut learned = Vec::new();
        for (path, entry) in &index.entries {
            match self.working(path, &index)? {
                None => status.unstaged.push((path.clone(), Change::Deleted)),
                Some((now, _)) if now != *entry => {
                    status.unstaged.push((path.clone(), Change::Modified));
                }
                Some((_, stat)) if index.stats.get(path) != Some(&stat) && clock.settled(&stat) => {
                    learned.push((path.clone(), stat));
                }
                Some(_) => {}
            }
        }
        if !learned.is_empty() {
            let before = index.clone();
            index.stats.extend(learned);
            self.remember(&before, &index);
        }
        self.worktree.scan("", false, &mut status.untracked)?;
        status.untracked.retain(|p| !index.entries.contains_key(p));
        status.untracked.sort();
        Ok(status)
    }

    /// Saves the stats of files that turned out to be unchanged, so that the
    /// next command need not read them. Does nothing if that would wait for,
    /// or undo, another command; it is only an optimization.
    fn remember(&self, before: &Index, index: &Index) {
        if let Ok(Some(_lock)) = self.try_lock()
            && self.index().is_ok_and(|now| now == *before)
        {
            let _ = self.save_index(index);
        }
    }

    /// Records the staged state as a new commit on the current branch.
    pub fn commit(&self, author: &str, time: i64, message: &str) -> Result<Hash> {
        let _lock = self.lock()?;
        if message.trim().is_empty() {
            return Err(Error::Invalid("the commit message is empty".into()));
        }
        if author.trim().is_empty() || author.contains(char::is_control) {
            return Err(Error::Invalid(format!("invalid author: {author:?}")));
        }
        let index = self.index()?;
        let files: Vec<(&str, &IndexEntry)> =
            index.entries.iter().map(|(p, e)| (p.as_str(), e)).collect();
        let parent = self.head_commit()?;
        // A commit must never point at content that is not there.
        let committed = self.commit_files(parent.as_ref())?;
        let locks = self.locks()?;
        let foreign = locks.iter().find(|(path, lock)| {
            lock.owner != author && committed.get(*path) != index.entries.get(*path)
        });
        if let Some((path, lock)) = foreign {
            return Err(Error::Refused(format!(
                "{path} is locked by {}; unstage it with `antara restore --staged`, or wait until \
                 they unlock it",
                lock.owner
            )));
        }
        let mut new = files
            .iter()
            .filter(|(path, e)| committed.get(*path) != Some(*e));
        if let Some((path, _)) = new.find(|(_, e)| !self.store.has_file(&e.hash)) {
            return Err(Error::Corrupt(format!(
                "staged content of {path} is missing; add it again"
            )));
        }
        let before = parent
            .map(|p| self.store.commit(&p))
            .transpose()?
            .map(|c| c.tree);
        let mut batch = self.store.batch();
        let tree = Self::write_tree(&mut batch, &files, 0)?;
        batch.finish()?;
        if before == Some(tree) || (before.is_none() && files.is_empty()) {
            return Err(Error::Refused(
                "nothing to commit (use `antara add`)".into(),
            ));
        }
        let commit = Commit {
            tree,
            parents: parent.into_iter().collect(),
            author: author.to_owned(),
            time,
            message: message.to_owned(),
            extra: Default::default(),
        };
        let hash = self.store.put(Kind::Commit, &commit.encode())?;
        match self.refs.head()? {
            Head::Branch(name) => self.refs.set_branch(&name, &hash)?,
            Head::Detached(_) => self.refs.set_head(&Head::Detached(hash))?,
        }
        Ok(hash)
    }

    /// Files that someone locked.
    pub fn locks(&self) -> Result<Locks> {
        locks::load(&self.dir.join("locks"))
    }

    fn save_locks(&self, locks: &Locks) -> Result<()> {
        locks::save(&self.dir.join("tmp"), &self.dir.join("locks"), locks)
    }

    /// Locks files for `owner`, all or none. Locking one's own again changes
    /// nothing.
    pub fn lock_files(&self, paths: &[String], owner: &str, time: i64) -> Result<()> {
        let _lock = self.lock()?;
        if owner.trim().is_empty() || owner.contains(char::is_control) {
            return Err(Error::Invalid(format!("invalid owner: {owner:?}")));
        }
        let index = self.index()?;
        let mut locks = self.locks()?;
        for path in paths {
            let file = self.worktree.metadata(path)?.filter(|m| !m.is_dir());
            if file.is_none() && !index.entries.contains_key(path) {
                return Err(Error::NotFound(format!("{path:?} is not a file")));
            }
            match locks.get(path) {
                Some(lock) if lock.owner != owner => {
                    let by = &lock.owner;
                    return Err(Error::Refused(format!("{path} is already locked by {by}")));
                }
                Some(_) => {}
                None => {
                    let owner = owner.to_owned();
                    locks.insert(path.clone(), FileLock { owner, time });
                }
            }
        }
        self.save_locks(&locks)
    }

    /// Unlocks files, all or none; those of others only with `force`.
    pub fn unlock_files(&self, paths: &[String], owner: &str, force: bool) -> Result<()> {
        let _lock = self.lock()?;
        let mut locks = self.locks()?;
        for path in paths {
            match locks.remove(path) {
                None => return Err(Error::NotFound(format!("{path:?} is not locked"))),
                Some(lock) if lock.owner != owner && !force => {
                    return Err(Error::Refused(format!(
                        "{path} is locked by {}; use --force to unlock it all the same",
                        lock.owner
                    )));
                }
                Some(_) => {}
            }
        }
        self.save_locks(&locks)
    }

    /// Commits reachable from `start`, newest first; a commit always comes
    /// before its parents.
    pub fn log(&self, start: &Hash) -> Result<Vec<(Hash, Commit)>> {
        let mut commits = BTreeMap::new();
        let mut children: BTreeMap<Hash, usize> = BTreeMap::new();
        let mut todo = vec![*start];
        while let Some(hash) = todo.pop() {
            if commits.contains_key(&hash) {
                continue;
            }
            let commit = self.store.commit(&hash)?;
            for parent in &commit.parents {
                *children.entry(*parent).or_default() += 1;
                todo.push(*parent);
            }
            commits.insert(hash, commit);
        }
        let mut ready = BTreeSet::from([(commits[start].time, *start)]);
        let mut out = Vec::new();
        while let Some((_, hash)) = ready.pop_last() {
            let Some(commit) = commits.remove(&hash) else {
                continue;
            };
            for parent in &commit.parents {
                if let Some(n) = children.get_mut(parent) {
                    *n -= 1;
                    if *n == 0 {
                        ready.insert((commits[parent].time, *parent));
                    }
                }
            }
            out.push((hash, commit));
        }
        Ok(out)
    }

    /// Whether a commit changed anything at or below `path`, relative to its
    /// first parent. Reads only the trees that lead to `path`.
    pub fn commit_touches(&self, commit: &Commit, path: &str) -> Result<bool> {
        let old = commit
            .parents
            .first()
            .map(|p| self.store.commit(p))
            .transpose()?;
        let old = old
            .map(|c| self.entry_at(&c.tree, path))
            .transpose()?
            .flatten();
        let new = self.entry_at(&commit.tree, path)?;
        Ok(old != new
            && (old.is_none()
                || new.is_none()
                || self
                    .commit_changes(commit)?
                    .iter()
                    .any(|(changed, _)| is_under(changed, path))))
    }

    /// The tree entry at `path`; the empty path is the root itself.
    fn entry_at(&self, tree: &Hash, path: &str) -> Result<Option<(Mode, Hash)>> {
        let mut at = (Mode::Dir, *tree);
        for name in path.split('/').filter(|n| !n.is_empty()) {
            if at.0 != Mode::Dir {
                return Ok(None);
            }
            match self
                .store
                .tree(&at.1)?
                .entries
                .iter()
                .find(|e| e.name == name)
            {
                Some(entry) => at = (entry.mode, entry.hash),
                None => return Ok(None),
            }
        }
        Ok(Some(at))
    }

    /// Files a commit changed relative to its first parent.
    pub fn commit_changes(&self, commit: &Commit) -> Result<Vec<(String, Change)>> {
        let old = self.commit_files(commit.parents.first())?;
        let new = self.tree_files(&commit.tree)?;
        Ok(self.changed_files((&old, false), (&new, false)))
    }

    /// Lists the files that differ between two snapshots, in path order.
    pub fn changes(&self, old: &Snapshot, new: &Snapshot) -> Vec<(String, Change)> {
        self.changed_files((&old.files, old.working), (&new.files, new.working))
    }

    /// The same content can have two blobs, because older versions stored
    /// archives whole. That is not a change.
    fn changed_files(&self, old: (&Files, bool), new: (&Files, bool)) -> Vec<(String, Change)> {
        let mut out = differences(old.0, new.0);
        out.retain(|(path, change)| {
            let (Some(a), Some(b)) = (old.0.get(path), new.0.get(path)) else {
                return true;
            };
            let content = |entry: &IndexEntry, working| match self.store.blob(&entry.hash) {
                Ok(blob) => Some(blob.content),
                Err(_) if working => {
                    let read = self.worktree.read(path).ok()??;
                    Some(content_hash(&read.1))
                }
                Err(_) => None,
            };
            let same =
                a.mode == b.mode && content(a, old.1).is_some_and(|c| Some(c) == content(b, new.1));
            *change != Change::Modified || !same
        });
        out
    }

    /// Creates a branch at `commit`.
    pub fn create_branch(&self, name: &str, commit: &Hash) -> Result<()> {
        let _lock = self.lock()?;
        if self.refs.branch(name)?.is_some() {
            return Err(Error::Refused(format!("branch {name:?} already exists")));
        }
        self.refs.set_branch(name, commit)
    }

    /// Deletes a branch. Without `force`, its commits must be in `HEAD`.
    pub fn delete_branch(&self, name: &str, force: bool) -> Result<Hash> {
        let _lock = self.lock()?;
        let tip = self.refs.branch(name)?;
        let tip = tip.ok_or_else(|| Error::NotFound(format!("no branch named {name:?}")))?;
        if self.refs.head()? == Head::Branch(name.into()) {
            return Err(Error::Refused(format!("{name:?} is the current branch")));
        }
        let merged = || -> Result<bool> {
            let Some(head) = self.head_commit()? else {
                return Ok(false);
            };
            Ok(self.log(&head)?.iter().any(|(h, _)| *h == tip))
        };
        if !force && !merged()? {
            let why = "has commits that are not in HEAD (use -D to delete it anyway)";
            return Err(Error::Refused(format!("{name:?} {why}")));
        }
        self.refs.delete_branch(name)?;
        Ok(tip)
    }

    /// Creates `name` at the current commit and makes it the current branch.
    /// The working copy and the index do not change.
    pub fn switch_new(&self, name: &str) -> Result<()> {
        let _lock = self.lock()?;
        check_name(name)?;
        if self.refs.branch(name)?.is_some() {
            return Err(Error::Refused(format!("branch {name:?} already exists")));
        }
        if let Some(commit) = self.head_commit()? {
            self.refs.set_branch(name, &commit)?;
        }
        self.refs.set_head(&Head::Branch(name.into()))
    }

    /// Checks out `head`. Uncommitted edits to files that are the same in
    /// both commits are kept; any other uncommitted work makes it refuse
    /// before it touches a file.
    pub fn switch(&self, head: &Head) -> Result<()> {
        let _lock = self.lock()?;
        let commit = match head {
            Head::Branch(name) => {
                let tip = self.refs.branch(name)?;
                tip.ok_or_else(|| Error::NotFound(format!("no branch named {name:?}")))?
            }
            Head::Detached(hash) => *hash,
        };
        let current = self.commit_files(self.head_commit()?.as_ref())?;
        let target = self.commit_files(Some(&commit))?;
        let mut index = self.index()?;

        let paths: BTreeSet<&String> = current
            .keys()
            .chain(target.keys())
            .chain(index.entries.keys())
            .collect();
        let (mut change, mut lost) = (Vec::new(), BTreeSet::new());
        for path in paths {
            let (old, new) = (current.get(path), target.get(path));
            let staged = index.entries.get(path);
            if old == new || staged == new {
                continue;
            }
            let now = self.working(path, &index)?.map(|(e, _)| e);
            let safe = now.is_none() || now.as_ref() == staged || now.as_ref() == new;
            if staged != old || !safe {
                lost.insert(path.clone());
            }
            change.push(path.clone());
        }
        let removed: HashSet<&str> = change
            .iter()
            .filter(|p| !target.contains_key(*p))
            .map(String::as_str)
            .collect();
        for path in change.iter().filter(|p| target.contains_key(*p)) {
            lost.extend(self.obstacle(path, &removed)?);
            // Staged files that cannot exist beside `path`, even if they are
            // no longer in the working copy.
            let parents = path.match_indices('/').map(|(i, _)| &path[..i]);
            let above = parents.filter(|p| index.entries.contains_key(*p));
            let below = under(&index.entries, path)
                .map(|(p, _)| p.as_str())
                .filter(|p| p != path);
            let staged = above.chain(below).filter(|p| !removed.contains(p));
            lost.extend(staged.map(str::to_owned));
        }
        if !lost.is_empty() {
            let list: Vec<&str> = lost.iter().map(String::as_str).collect();
            return Err(Error::Refused(format!(
                "uncommitted changes would be overwritten; commit or restore them first:\n  {}",
                list.join("\n  ")
            )));
        }

        // Read everything first: damaged objects or a full disk must not leave
        // the working copy half switched.
        let mut prepared = Vec::new();
        for (path, entry) in change.iter().filter_map(|p| target.get_key_value(p)) {
            let content = self.store.read_file(&entry.hash)?;
            prepared.push(self.worktree.prepare(path, entry.mode, &content)?);
        }
        for path in &removed {
            self.worktree.remove(path)?;
            index.remove(path);
        }
        for file in &prepared {
            self.worktree.place(file)?;
        }
        for (path, entry) in change.iter().filter_map(|p| target.get_key_value(p)) {
            index.insert(path, entry.clone());
        }
        self.save_index(&index)?;
        self.refs.set_head(head)
    }

    /// Something other than the file itself that stops `path` from being
    /// written: a file where a directory must be, or the reverse.
    fn obstacle(&self, path: &str, removed: &HashSet<&str>) -> Result<Option<String>> {
        for (i, _) in path.match_indices('/') {
            let dir = &path[..i];
            match self.worktree.metadata(dir)? {
                None => return Ok(None),
                Some(m) if m.is_dir() => {}
                Some(_) => return Ok((!removed.contains(dir)).then(|| dir.to_owned())),
            }
        }
        let is_dir = self.worktree.metadata(path)?.is_some_and(|m| m.is_dir());
        let blocked = is_dir
            && self
                .worktree
                .holds_other_files(path, &|p| removed.contains(p))?;
        Ok(blocked.then(|| path.to_owned()))
    }

    /// Overwrites files at or below each path with their staged version, or
    /// with their version in `source`. Returns how many files were written.
    pub fn restore(&self, paths: &[String], source: Option<&Hash>) -> Result<usize> {
        let _lock = self.lock()?;
        let index = self.index()?;
        let files = match source {
            Some(commit) => self.commit_files(Some(commit))?,
            None => index.entries.clone(),
        };
        let mut wanted = BTreeMap::new();
        for path in paths {
            let before = wanted.len();
            wanted.extend(under(&files, path));
            if wanted.len() == before && !wanted.keys().any(|w| is_under(w, path)) {
                return Err(Error::NotFound(format!("no tracked file matches {path:?}")));
            }
        }
        // Discard nothing before it is certain that everything can be written.
        let mut prepared = Vec::new();
        for (path, entry) in &wanted {
            if let Some(other) = self.obstacle(path, &HashSet::new())? {
                return Err(Error::Refused(format!("{other} is in the way of {path}")));
            }
            if self
                .working(path, &index)?
                .is_none_or(|(now, _)| now != **entry)
            {
                let content = self.store.read_file(&entry.hash)?;
                prepared.push(self.worktree.prepare(path, entry.mode, &content)?);
            }
        }
        for file in &prepared {
            self.worktree.place(file)?;
        }
        Ok(wanted.len())
    }

    /// Makes the staged version of each path the same as in `source`, or in
    /// `HEAD`. The working copy does not change.
    pub fn unstage(&self, paths: &[String], source: Option<&Hash>) -> Result<()> {
        let _lock = self.lock()?;
        let from = source.copied().or(self.head_commit()?);
        let files = self.commit_files(from.as_ref())?;
        let mut index = self.index()?;
        for path in paths {
            let mut found = false;
            let staged: Vec<String> = under(&index.entries, path).map(|e| e.0.clone()).collect();
            for path in &staged {
                index.remove(path);
                found = true;
            }
            for (path, entry) in under(&files, path) {
                index.insert(path, entry.clone());
                found = true;
            }
            if !found && !path.is_empty() {
                return Err(Error::NotFound(format!("no tracked file matches {path:?}")));
            }
        }
        self.save_index(&index)
    }

    /// Verifies every object and everything that branches, `HEAD` and the
    /// index lead to.
    pub fn fsck(&self) -> Result<Fsck> {
        // Read the roots before the objects: a commit made meanwhile then
        // adds objects this check does not need.
        let (mut todo, mut problems) = self.roots()?;
        problems.extend(self.store.check_packs()?);
        let mut report = Fsck::default();
        let mut good = HashSet::new();
        for hash in self.store.list_in_place()? {
            problems.extend(self.store.damage(&hash)?.iter().map(Error::to_string));
            match self.verify(&hash) {
                Ok(()) => {
                    good.insert(hash);
                }
                Err(e) => {
                    let e = e.to_string();
                    if !problems.contains(&e) {
                        problems.push(e);
                    }
                }
            }
        }
        problems.extend(self.lost_branch(good.iter())?);
        report.problems = problems;
        report.objects = good.len();

        let mut seen = HashSet::new();
        while let Some((hash, kind, from)) = todo.pop() {
            if !seen.insert((hash, kind)) {
                continue;
            }
            if !good.contains(&hash) {
                report
                    .problems
                    .push(format!("{from}: {kind:?} {hash} is missing or damaged"));
                continue;
            }
            match self.links(&hash, kind) {
                Ok(links) => {
                    let from = format!("{kind:?} {hash}").to_lowercase();
                    todo.extend(links.into_iter().map(|(h, k)| (h, k, from.clone())));
                }
                Err(e) => report.problems.push(format!("{from}: {e}")),
            }
        }
        let reached: HashSet<Hash> = seen.into_iter().map(|(h, _)| h).collect();
        report.unreachable = good.difference(&reached).count();
        Ok(report)
    }

    /// Says so if `HEAD` names a branch that must have existed. A lone commit
    /// without a parent proves nothing: the first commit may have been
    /// interrupted.
    fn lost_branch<'a>(&self, objects: impl Iterator<Item = &'a Hash>) -> Result<Option<String>> {
        let Ok(Head::Branch(name)) = self.refs.head() else {
            return Ok(None);
        };
        if !self.refs.branch(&name).is_ok_and(|b| b.is_none()) {
            return Ok(None);
        }
        let mut commits = objects.filter(|h| self.store.kind(h) == Some(Kind::Commit));
        let lost = !self.refs.names()?.is_empty()
            || commits.any(|h| self.store.commit(h).is_ok_and(|c| !c.parents.is_empty()));
        Ok(lost.then(|| format!("HEAD: branch {name} does not exist, but there are commits")))
    }

    /// Everything that branches, `HEAD` and the index point at, and what is
    /// wrong with those that cannot be read.
    fn roots(&self) -> Result<(Vec<Root>, Vec<String>)> {
        let (mut roots, mut problems) = (Vec::new(), Vec::new());
        for name in self.refs.names()? {
            match self.refs.branch(&name) {
                Ok(Some(hash)) => roots.push((hash, Kind::Commit, format!("branch {name}"))),
                Ok(None) => {}
                Err(e) => problems.push(e.to_string()),
            }
        }
        match self.refs.head() {
            Ok(Head::Detached(hash)) => roots.push((hash, Kind::Commit, "HEAD".into())),
            Ok(Head::Branch(_)) => {}
            Err(e) => problems.push(e.to_string()),
        }
        problems.extend(self.locks().err().map(|e| e.to_string()));
        match self.index() {
            Ok(index) => roots.extend(
                index
                    .entries
                    .iter()
                    .map(|(p, e)| (e.hash, Kind::Blob, format!("staged {p}"))),
            ),
            Err(e) => problems.push(e.to_string()),
        }
        Ok((roots, problems))
    }

    /// Packs all objects. With `prune`, deletes those that no branch, `HEAD`
    /// or index entry leads to.
    pub fn gc(&self, prune: bool) -> Result<Gc> {
        let _lock = self.lock()?;
        if !prune {
            let done = self.store.gc(&self.plan(), |_| true);
            self.clean_cache();
            return done;
        }
        let (roots, mut problems) = self.roots()?;
        // Without its branch or the index, what they lead to looks unneeded.
        let mut objects = self.store.list()?.into_iter();
        if objects.any(|h| self.store.kind(&h) == Some(Kind::Commit)) {
            if self.head_commit().is_ok_and(|c| c.is_none()) {
                problems.push("the current branch has no commits, but there are some".into());
            }
            if !self.dir.join("index").exists() {
                problems.push("the index is missing".into());
            }
        }
        if let Some(problem) = problems.first() {
            return Err(Error::Refused(format!("not deleting anything: {problem}")));
        }
        let mut todo: Vec<(Hash, Kind)> = roots.into_iter().map(|(h, k, _)| (h, k)).collect();
        let mut reached = HashSet::new();
        while let Some((hash, kind)) = todo.pop() {
            if reached.insert(hash) {
                if !self.store.has(&hash) {
                    let lost = format!("not deleting anything: {kind:?} {hash} is missing");
                    return Err(Error::Refused(lost));
                }
                todo.extend(self.links(&hash, kind)?);
            }
        }
        let done = self.store.gc(&self.plan(), |hash| reached.contains(hash));
        self.clean_cache();
        done
    }

    /// Puts all objects that something leads to in order, from the newest to
    /// the oldest, and finds the neighbours of each in other versions of the
    /// same file. What cannot be read is left out; `gc` deals with it.
    fn plan(&self) -> Plan {
        let mut walk = Walk {
            store: &self.store,
            plan: Plan::default(),
            seen: HashSet::new(),
            last: HashMap::new(),
        };
        for (path, entry) in self.index().map(|i| i.entries).unwrap_or_default() {
            walk.blob(&path, &entry.hash);
        }
        let mut starts: Vec<Hash> = self.head_commit().ok().flatten().into_iter().collect();
        starts.extend(
            self.refs
                .branches()
                .unwrap_or_default()
                .into_iter()
                .map(|(_, h)| h),
        );
        let mut commits: HashMap<Hash, Commit> = HashMap::new();
        while let Some(hash) = starts.pop() {
            if !commits.contains_key(&hash)
                && let Ok(commit) = self.store.commit(&hash)
            {
                starts.extend(&commit.parents);
                commits.insert(hash, commit);
            }
        }
        let mut commits: Vec<(Hash, Commit)> = commits.into_iter().collect();
        commits.sort_by_key(|(hash, commit)| (std::cmp::Reverse(commit.time), *hash));
        walk.plan
            .order
            .extend(commits.iter().map(|(hash, _)| *hash));
        for (_, commit) in commits {
            walk.tree("", &commit.tree, 0);
        }
        walk.plan
    }

    /// The files of a commit; no commit has no files.
    pub fn snapshot_commit(&self, commit: Option<&Hash>) -> Result<Snapshot> {
        Ok(Snapshot {
            files: self.commit_files(commit)?,
            working: false,
        })
    }

    /// The staged files.
    pub fn snapshot_index(&self) -> Result<Snapshot> {
        Ok(Snapshot {
            files: self.index()?.entries,
            working: false,
        })
    }

    /// The tracked files as they are in the working copy.
    pub fn snapshot_working(&self) -> Result<Snapshot> {
        let index = self.index()?;
        let mut files = Files::new();
        for path in index.entries.keys() {
            if let Some((entry, _)) = self.working(path, &index)? {
                files.insert(path.clone(), entry);
            }
        }
        Ok(Snapshot {
            files,
            working: true,
        })
    }

    /// Reads a file of a snapshot; `None` if it is not there.
    pub fn read(&self, snapshot: &Snapshot, path: &str) -> Result<Option<Vec<u8>>> {
        let Some(entry) = snapshot.files.get(path) else {
            return Ok(None);
        };
        if snapshot.working {
            return Ok(self.worktree.read(path)?.map(|(_, content)| content));
        }
        self.store.read_file(&entry.hash).map(Some)
    }

    /// Reads a file of a snapshot to look into it; `None` if it is not there.
    pub fn read_content(&self, snapshot: &Snapshot, path: &str) -> Result<Option<Content>> {
        if snapshot.working {
            let bytes = self.read(snapshot, path)?;
            let parts = vec![];
            return Ok(bytes.map(|bytes| Content { bytes, parts }));
        }
        let entry = snapshot.files.get(path);
        entry.map(|e| self.store.read_content(&e.hash)).transpose()
    }

    /// Size of a file of a snapshot in bytes; `None` if it is not there.
    pub fn size(&self, snapshot: &Snapshot, path: &str) -> Result<Option<u64>> {
        let Some(entry) = snapshot.files.get(path) else {
            return Ok(None);
        };
        if snapshot.working {
            return Ok(self.worktree.metadata(path)?.map(|m| m.len()));
        }
        self.store.blob(&entry.hash).map(|b| Some(b.size))
    }

    /// Reads something derived; `None` if it is missing or damaged. An entry
    /// is the BLAKE3 of the rest, then zstd data.
    pub(crate) fn derived_read(&self, dir: &str, name: &str) -> Option<Vec<u8>> {
        let bytes = fs::read(self.dir.join(dir).join(name)).ok()?;
        let (sum, data) = bytes.split_first_chunk::<32>()?;
        (content_hash(data).0 == *sum)
            .then(|| zstd::decode_all(data).ok())
            .flatten()
    }

    /// Keeps something that can be derived again. Failing to is no reason to
    /// stop anything.
    pub(crate) fn derived_write(&self, dir: &str, name: &str, bytes: &[u8]) {
        let dir = self.dir.join(dir);
        let Ok(data) = zstd::bulk::compress(bytes, 1) else {
            return;
        };
        // Not in `tmp`: this runs without the lock, and whoever holds that
        // cleans up there.
        if fs::create_dir_all(&dir).is_ok()
            && let Ok((temp, mut file)) = fsutil::temp_file(&dir)
        {
            let sum = content_hash(&data).0;
            let written = file.write_all(&sum).and_then(|()| file.write_all(&data));
            if written
                .and_then(|()| fs::rename(&temp, dir.join(name)))
                .is_err()
            {
                let _ = fs::remove_file(&temp);
            }
        }
    }

    /// Deletes everything derived in one directory.
    pub(crate) fn derived_clear(&self, dir: &str) -> Result<()> {
        let dir = self.dir.join(dir);
        match fs::remove_dir_all(&dir) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(Error::io(&dir)(e)),
            _ => Ok(()),
        }
    }

    /// Deletes derived data for objects that are not in the store, such as
    /// versions of a file that were never committed.
    fn clean_cache(&self) {
        let list = |dir: &Path| fs::read_dir(dir).into_iter().flatten().flatten();
        let cached = list(&self.dir.join("cache")).flat_map(|d| list(&d.path()));
        for entry in cached.chain(list(&self.dir.join(crate::history::HISTORY))) {
            let id = entry
                .file_name()
                .to_str()
                .and_then(|n| n.parse::<Hash>().ok());
            if !id.is_some_and(|id| self.store.has(&id)) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    /// Objects that an object points at.
    fn links(&self, hash: &Hash, kind: Kind) -> Result<Vec<(Hash, Kind)>> {
        Ok(match kind {
            Kind::Chunk => vec![],
            Kind::Blob => self
                .store
                .blob(hash)?
                .chunks
                .into_iter()
                .map(|h| (h, Kind::Chunk))
                .collect(),
            Kind::Tree => {
                let kind = |m| {
                    if m == Mode::Dir {
                        Kind::Tree
                    } else {
                        Kind::Blob
                    }
                };
                self.store
                    .tree(hash)?
                    .entries
                    .iter()
                    .map(|e| (e.hash, kind(e.mode)))
                    .collect()
            }
            Kind::Commit => {
                let commit = self.store.commit(hash)?;
                let parents = commit.parents.into_iter().map(|h| (h, Kind::Commit));
                parents.chain([(commit.tree, Kind::Tree)]).collect()
            }
        })
    }

    fn verify(&self, hash: &Hash) -> Result<()> {
        let (kind, _) = self.store.read(hash)?;
        match kind {
            // Only a blob's chunks together prove its size and content hash.
            Kind::Blob => self.store.read_file(hash).map(drop),
            kind => self.links(hash, kind).map(drop),
        }
    }
}

/// Goes through the versions of every file, the newest first.
struct Walk<'a> {
    store: &'a Store,
    plan: Plan,
    seen: HashSet<Hash>,
    /// The version of each path that was seen last, and its chunks.
    last: HashMap<String, (Hash, Vec<Hash>)>,
}

impl Walk<'_> {
    fn pair(&mut self, a: Hash, b: Hash) {
        if a != b {
            for (a, b) in [(a, b), (b, a)] {
                let near = self.plan.near.entry(a).or_default();
                if near.len() < 4 && !near.contains(&b) {
                    near.push(b);
                }
            }
        }
    }

    /// Notes an object; false if it was there before.
    fn visit(&mut self, path: &str, hash: &Hash, chunks: Vec<Hash>) -> bool {
        if !self.seen.insert(*hash) {
            return false;
        }
        self.plan.order.push(*hash);
        if let Some((newer, _)) = self.last.insert(path.to_owned(), (*hash, chunks)) {
            self.pair(*hash, newer);
        }
        true
    }

    fn blob(&mut self, path: &str, hash: &Hash) {
        if self.seen.contains(hash) {
            return;
        }
        let Ok(blob) = self.store.blob(hash) else {
            return;
        };
        let newer = self
            .last
            .get(path)
            .map(|(_, chunks)| chunks.clone())
            .unwrap_or_default();
        for (old, new) in align(&blob.chunks, &newer) {
            self.pair(old, new);
        }
        self.visit(path, hash, blob.chunks.clone());
        for chunk in blob.chunks {
            if self.seen.insert(chunk) {
                self.plan.order.push(chunk);
            }
        }
    }

    fn tree(&mut self, path: &str, hash: &Hash, depth: usize) {
        if depth > MAX_TREE_DEPTH || !self.visit(path, hash, vec![]) {
            return;
        }
        for entry in self.store.tree(hash).map(|t| t.entries).unwrap_or_default() {
            let path = format!("{path}/{}", entry.name);
            match entry.mode {
                Mode::Dir => self.tree(&path, &entry.hash, depth + 1),
                _ => self.blob(path.trim_start_matches('/'), &entry.hash),
            }
        }
    }
}

/// For each chunk that only one version has, the ones that took its place in
/// the other: those as far from the nearest common chunk before and after it.
fn align(old: &[Hash], new: &[Hash]) -> Vec<(Hash, Hash)> {
    let place: HashMap<&Hash, usize> = new.iter().enumerate().map(|(n, h)| (h, n)).collect();
    let mut out = Vec::new();
    // The ends of both versions count as common.
    let mut before = (-1, -1);
    for (n, hash) in old.iter().enumerate() {
        match place.get(hash) {
            Some(at) => before = (n as i64, *at as i64),
            None => out.extend(at(new, before.1 + n as i64 - before.0).map(|new| (*hash, new))),
        }
    }
    let mut after = (old.len() as i64, new.len() as i64);
    for (n, hash) in old.iter().enumerate().rev() {
        match place.get(hash) {
            Some(at) => after = (n as i64, *at as i64),
            None => out.extend(at(new, after.1 - (after.0 - n as i64)).map(|new| (*hash, new))),
        }
    }
    out
}

fn at(chunks: &[Hash], n: i64) -> Option<Hash> {
    usize::try_from(n).ok().and_then(|n| chunks.get(n)).copied()
}

/// Lists the files whose entries differ, in path order.
fn differences(old: &Files, new: &Files) -> Vec<(String, Change)> {
    let paths: BTreeSet<&String> = old.keys().chain(new.keys()).collect();
    let change = |path: &String| match (old.get(path), new.get(path)) {
        (None, _) => Some(Change::Added),
        (_, None) => Some(Change::Deleted),
        (a, b) if a != b => Some(Change::Modified),
        _ => None,
    };
    paths
        .into_iter()
        .filter_map(|p| change(p).map(|c| (p.clone(), c)))
        .collect()
}

fn too_deep(path: &Path) -> Error {
    let path = path.display();
    Error::Invalid(format!(
        "{path} is nested more than {MAX_TREE_DEPTH} directories deep"
    ))
}
