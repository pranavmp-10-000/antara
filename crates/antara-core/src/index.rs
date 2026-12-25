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

/// The staged state of every tracked file, keyed by path from the root.
///
/// The file is a CBOR map: 0 version, 1 entries `[path, mode, hash]`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Index {
    /// Tracked files.
    pub entries: BTreeMap<String, IndexEntry>,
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
        let mut entries = BTreeMap::new();
        for item in map.get(&1)?.as_array()? {
            let [path, mode, hash, ..] = item.as_array()? else {
                return None;
            };
            let path = path.as_text().filter(|p| p.split('/').all(valid_name))?;
            let mode = mode_from_int(mode.as_int()?).filter(|m| *m != Mode::Dir)?;
            entries.insert(
                path.to_owned(),
                IndexEntry {
                    mode,
                    hash: hash.as_hash()?,
                },
            );
        }
        Some(Index { entries })
    }

    /// Writes the index atomically.
    pub fn save(&self, tmp: &Path, path: &Path) -> Result<()> {
        let entry = |(path, e): (&String, &IndexEntry)| {
            Value::Array(vec![
                path.as_str().into(),
                Value::Int(e.mode as i64),
                e.hash.into(),
            ])
        };
        let entries = Value::Array(self.entries.iter().map(entry).collect());
        let map = Map::from([(0, Value::Int(VERSION)), (1, entries)]);
        fsutil::write_atomic(tmp, path, &Value::Map(map).encode())
    }

    /// Adds a file, replacing entries that cannot exist beside it: a file at
    /// one of its parent directories, or files below it.
    pub fn insert(&mut self, path: &str, entry: IndexEntry) {
        for (i, _) in path.match_indices('/') {
            self.entries.remove(&path[..i]);
        }
        let below: Vec<String> = under(&self.entries, path).map(|(p, _)| p.clone()).collect();
        for p in below {
            self.entries.remove(&p);
        }
        self.entries.insert(path.to_owned(), entry);
    }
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
pub(crate) fn is_under(path: &str, dir: &str) -> bool {
    dir.is_empty()
        || path
            .strip_prefix(dir)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}
