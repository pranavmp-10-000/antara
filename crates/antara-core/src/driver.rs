//! What a format driver provides.

use std::collections::{BTreeMap, BTreeSet};

use crate::archive::Content;
use crate::change::{Class, Field, Kind, Record};
use crate::model::{Object, natural};
use crate::repo::{Change, Snapshot};
use crate::{Hash, Repo, Result};

/// One state of all design files, as a driver sees it.
pub struct Source<'a> {
    repo: &'a Repo,
    snapshot: &'a Snapshot,
}

impl<'a> Source<'a> {
    /// Reads from a snapshot of a repository.
    pub fn new(repo: &'a Repo, snapshot: &'a Snapshot) -> Source<'a> {
        Source { repo, snapshot }
    }

    /// Every path, in order.
    pub fn paths(&self) -> impl Iterator<Item = &'a str> {
        self.snapshot.files.keys().map(String::as_str)
    }

    /// Whether the file exists.
    pub fn has(&self, path: &str) -> bool {
        self.snapshot.files.contains_key(path)
    }

    /// Identifies the content of a file without reading it.
    pub fn id(&self, path: &str) -> Option<Hash> {
        self.snapshot.files.get(path).map(|f| f.hash)
    }

    /// Reads a file; `None` if it does not exist.
    pub fn read(&self, path: &str) -> Result<Option<Vec<u8>>> {
        self.repo.read(self.snapshot, path)
    }

    /// Like [`Source::read`], but quicker for archives.
    pub fn content(&self, path: &str) -> Result<Option<Content>> {
        self.repo.read_content(self.snapshot, path)
    }

    /// Something derived from a file's content that was kept under `name`.
    pub fn cached(&self, name: &str, path: &str) -> Option<Vec<u8>> {
        self.repo
            .derived_read(&format!("cache/{name}"), &self.id(path)?.to_string())
    }

    /// Keeps something derived from a file's content under `name`, which must
    /// change whenever the same content would give something else.
    pub fn cache(&self, name: &str, path: &str, bytes: &[u8]) {
        if let Some(id) = self.id(path) {
            self.repo
                .derived_write(&format!("cache/{name}"), &id.to_string(), bytes);
        }
    }

    /// Reads a text file; `None` if it does not exist or is not UTF-8.
    pub fn text(&self, path: &str) -> Result<Option<String>> {
        Ok(self
            .read(path)?
            .and_then(|bytes| String::from_utf8(bytes).ok()))
    }
}

/// Differences that a driver found, and files that it could not understand.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Diff {
    /// The changes.
    pub records: Vec<Record>,
    /// Path and reason for each file that has to be compared as raw content.
    pub failed: Vec<(String, String)>,
}

/// Understands one family of design files.
///
/// A driver sees whole snapshots, not single files, because a design can span
/// files: a net runs through every sheet of a schematic.
pub trait Driver {
    /// Whether the driver understands this file.
    fn handles(&self, path: &str) -> bool;

    /// Raise this whenever the same files would give other records; the
    /// history index is then built again.
    fn version(&self) -> u32;

    /// Compares two states. `changed` lists the files that differ and that
    /// this driver handles.
    fn diff(&self, old: &Source, new: &Source, changed: &[&str]) -> Result<Diff>;

    /// Whether two versions of a file, for which `diff` found nothing to
    /// report, really say the same. Keeps gaps in a driver from passing for
    /// "no design change".
    fn same_content(&self, old: &Source, new: &Source, path: &str) -> Result<bool>;

    /// The objects of one file, with the same identities as in the records.
    fn objects(&self, source: &Source, path: &str) -> Result<Vec<Object>>;
}

/// Compares two snapshots with every driver. Files that no driver
/// understands, and files that it could not read, get one record each, so a
/// change never goes unmentioned.
pub fn compare(
    repo: &Repo,
    drivers: &[&dyn Driver],
    old: &Snapshot,
    new: &Snapshot,
) -> Result<Vec<Record>> {
    let changes = repo.changes(old, new);
    let paths: Vec<&str> = changes.iter().map(|(p, _)| p.as_str()).collect();
    let (before, after) = (Source::new(repo, old), Source::new(repo, new));
    let mut out = Vec::new();
    let mut failed = BTreeMap::new();
    let mut understood = BTreeSet::new();
    for driver in drivers {
        let own: Vec<&str> = paths
            .iter()
            .copied()
            .filter(|p| driver.handles(p))
            .collect();
        if own.is_empty() {
            continue;
        }
        let diff = driver.diff(&before, &after, &own)?;
        out.extend(diff.records);
        failed.extend(diff.failed);
        understood.extend(own);
    }
    let described: BTreeSet<String> = out.iter().map(|r| r.file.clone()).collect();
    for (path, change) in &changes {
        let kind = match change {
            Change::Added => Kind::Add,
            Change::Deleted => Kind::Delete,
            Change::Modified => Kind::Modify,
        };
        let size = |snapshot: &Snapshot| -> Result<Option<Field>> {
            Ok(repo
                .size(snapshot, path)?
                .map(|n| Field::Text(format!("{n} bytes"))))
        };
        let known = understood.contains(path.as_str()) && !failed.contains_key(path);
        let class = if known && kind == Kind::Modify {
            Class::Metadata
        } else {
            Class::Functional
        };
        let mut record = Record::new(kind, class, path, "file", "file", path);
        if let Some(why) = failed.get(path) {
            record = record.with("unreadable", None, Some(Field::Text(why.clone())));
        } else if !known {
            let (a, b) = (old.files.get(path), new.files.get(path));
            let mode = a.zip(b).is_some_and(|(a, b)| a.hash == b.hash);
            let field = if mode { "mode" } else { "content" };
            record = record.with(field, size(old)?, size(new)?);
        } else if kind == Kind::Modify {
            if described.contains(path) {
                continue;
            }
            let driver = drivers.iter().find(|d| d.handles(path));
            let same = driver.map_or(Ok(true), |d| d.same_content(&before, &after, path))?;
            if same {
                // Different bytes with the same meaning.
                record = record.with("formatting", None, None);
            } else {
                record.class = Class::Functional;
                record = record.with("unexplained", None, None);
            }
        }
        out.push(record);
    }
    // Files first, then what others follow from: parameters before features,
    // parts before the nets between them. `R9` before `R10`.
    let rank = |r: &Record| match r.object_kind.as_str() {
        "file" => 0,
        "parameter" => 1,
        "dimension" => 2,
        "sketch" if r.kind == Kind::Derived => 4,
        "net" => 5,
        "routing" => 6,
        "drawing" | "page" => 7,
        _ => 3,
    };
    out.sort_by_cached_key(|r| {
        (
            r.file.clone(),
            r.class,
            rank(r),
            natural(&r.name),
            r.object.clone(),
        )
    });
    Ok(out)
}
