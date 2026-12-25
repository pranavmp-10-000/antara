use std::collections::BTreeMap;
use std::path::Path;

use crate::cbor::{Map, Value};
use crate::object::{Mode, mode_from_int, valid_name};
use crate::{Error, Hash, Result, fsutil};

/// A staged file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexEntry {
    /// Type of the file; never a directory.
    pub mode: Mode,
    /// Blob with the staged content.
    pub hash: Hash,
}

/// What the file system says about a file. If none of it changed, neither did
/// the content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stat {
    pub size: i64,
    /// Modification time in nanoseconds since the Unix epoch.
    pub mtime: i64,
    /// Time of the last change to the file or its metadata; 0 if unknown.
    pub ctime: i64,
    /// Inode number; 0 if unknown.
    pub inode: i64,
}

/// Time stamps can be this coarse (FAT has 2 s). A file changed this shortly
/// before its stat was recorded could change again without a trace.
const GRANULARITY: i64 = 2_000_000_000;

/// The staged state of every tracked file, keyed by path from the root.
///
/// The file is a CBOR map: 0 version, 1 entries `[path, mode, hash]`, each
/// optionally followed by the stat fields size, mtime, ctime and inode of a
/// working file known to have the staged content.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Index {
    /// Tracked files.
    pub entries: BTreeMap<String, IndexEntry>,
    pub(crate) stats: BTreeMap<String, Stat>,
}

const VERSION: i64 = 1;

impl Index {
    /// Reads the index; a missing file is an empty index.
    pub fn load(path: &Path) -> Result<Index> {
        let Some(bytes) = fsutil::read_optional(path)? else {
            return Ok(Index::default());
        };
        Index::decode(&bytes).ok_or_else(|| Error::Corrupt("index".into()))
    }

    fn decode(bytes: &[u8]) -> Option<Index> {
        let map = Value::decode_map(bytes).ok()?;
        if map.get(&0)?.as_int()? != VERSION {
            return None;
        }
        let mut index = Index::default();
        for item in map.get(&1)?.as_array()? {
            let [path, mode, hash, stat @ ..] = item.as_array()? else {
                return None;
            };
            let path = path.as_text().filter(|p| p.split('/').all(valid_name))?;
            let mode = mode_from_int(mode.as_int()?).filter(|m| *m != Mode::Dir)?;
            index.entries.insert(
                path.to_owned(),
                IndexEntry {
                    mode,
                    hash: hash.as_hash()?,
                },
            );
            if let [size, mtime, ctime, inode, ..] = stat {
                let (size, mtime) = (size.as_int()?, mtime.as_int()?);
                let (ctime, inode) = (ctime.as_int()?, inode.as_int()?);
                index.stats.insert(
                    path.to_owned(),
                    Stat {
                        size,
                        mtime,
                        ctime,
                        inode,
                    },
                );
            }
        }
        Some(index)
    }

    /// Writes the index atomically.
    pub fn save(&self, tmp: &Path, path: &Path) -> Result<()> {
        // Ask the file system for the time: its clock is the one that counts.
        let (probe, _) = fsutil::temp_file(tmp)?;
        let now = std::fs::symlink_metadata(&probe).map(|m| Stat::of(&m).mtime);
        std::fs::remove_file(&probe).map_err(Error::io(&probe))?;
        let limit = now.map_err(Error::io(&probe))?.saturating_sub(GRANULARITY);

        let entry = |(path, e): (&String, &IndexEntry)| {
            let mut item = vec![
                path.as_str().into(),
                Value::Int(e.mode as i64),
                Value::from(e.hash),
            ];
            if let Some(s) = self
                .stats
                .get(path)
                .filter(|s| s.mtime.max(s.ctime) < limit)
            {
                item.extend([s.size, s.mtime, s.ctime, s.inode].map(Value::Int));
            }
            Value::Array(item)
        };
        let entries = Value::Array(self.entries.iter().map(entry).collect());
        let map = Map::from([(0, Value::Int(VERSION)), (1, entries)]);
        fsutil::write_atomic(tmp, path, &Value::Map(map).encode())
    }

    /// Adds a file, replacing entries that cannot exist beside it: a file at
    /// one of its parent directories, or files below it.
    pub fn insert(&mut self, path: &str, entry: IndexEntry) {
        for (i, _) in path.match_indices('/') {
            self.remove(&path[..i]);
        }
        let below: Vec<String> = under(&self.entries, path).map(|(p, _)| p.clone()).collect();
        for p in below {
            self.remove(&p);
        }
        self.entries.insert(path.to_owned(), entry);
    }

    /// Removes a file.
    pub fn remove(&mut self, path: &str) {
        self.entries.remove(path);
        self.stats.remove(path);
    }
}

impl Stat {
    pub fn of(meta: &std::fs::Metadata) -> Stat {
        let nanos = |t: std::time::SystemTime| {
            let since = t.duration_since(std::time::SystemTime::UNIX_EPOCH);
            // Times before 1970 count as "just now", which means unknown.
            since.map_or(i64::MAX, |d| {
                i64::try_from(d.as_nanos()).unwrap_or(i64::MAX)
            })
        };
        let mtime = meta.modified().map_or(i64::MAX, nanos);
        let (ctime, inode) = inode(meta);
        Stat {
            size: meta.len() as i64,
            mtime,
            ctime,
            inode,
        }
    }
}

#[cfg(unix)]
fn inode(meta: &std::fs::Metadata) -> (i64, i64) {
    use std::os::unix::fs::MetadataExt;
    let ctime = meta
        .ctime()
        .saturating_mul(1_000_000_000)
        .saturating_add(meta.ctime_nsec());
    (ctime, meta.ino() as i64)
}

#[cfg(not(unix))]
fn inode(_: &std::fs::Metadata) -> (i64, i64) {
    (0, 0)
}

/// Entries at `path` or below it; the empty path matches everything.
pub(crate) fn under<'a, T>(
    map: &'a BTreeMap<String, T>,
    path: &'a str,
) -> impl Iterator<Item = (&'a String, &'a T)> {
    map.range(path.to_owned()..)
        .take_while(move |(p, _)| p.starts_with(path))
        .filter(move |(p, _)| is_under(p, path))
}

/// Whether `path` is `dir` or inside it; the empty `dir` is the root.
pub fn is_under(path: &str, dir: &str) -> bool {
    dir.is_empty()
        || path
            .strip_prefix(dir)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}
