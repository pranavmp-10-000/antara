//! The stored object types and their encodings.
//!
//! Key numbers are permanent. A new field takes a new key, a retired key is
//! never reused, and keys this version does not know are kept in `extra`.
//!
//! | Object | Keys |
//! | --- | --- |
//! | Blob | 0 version, 1 size, 2 BLAKE3 of the whole content, 3 chunk hashes, concatenated, 4 parts of an archive |
//! | Tree | 0 version, 1 entries `[name, mode, hash]` in byte order of the name |
//! | Commit | 0 version, 1 tree, 2 parents, 3 author, 4 time (Unix seconds), 5 message |

use crate::archive::Part;
use crate::cbor::{Map, Value};
use crate::{Error, Hash, REPO_DIR, Result};

const VERSION: i64 = 1;

/// Type of a stored object. The number is part of the stored format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// Raw piece of a file.
    Chunk = 1,
    /// One version of a file: an ordered list of chunks.
    Blob = 2,
    /// A directory.
    Tree = 3,
    /// A snapshot with its history.
    Commit = 4,
}

impl Kind {
    /// Reads the stored number.
    pub fn from_byte(b: u8) -> Option<Kind> {
        [Kind::Chunk, Kind::Blob, Kind::Tree, Kind::Commit]
            .into_iter()
            .find(|k| *k as u8 == b)
    }

    /// Address of `bytes` as an object of this type. Each type hashes in its
    /// own domain, so a file whose bytes look like a commit cannot collide
    /// with that commit.
    pub fn hash(self, bytes: &[u8]) -> Hash {
        let context = match self {
            Kind::Chunk => "antara object v1 chunk",
            Kind::Blob => "antara object v1 blob",
            Kind::Tree => "antara object v1 tree",
            Kind::Commit => "antara object v1 commit",
        };
        Hash(
            *blake3::Hasher::new_derive_key(context)
                .update(bytes)
                .finalize()
                .as_bytes(),
        )
    }
}

/// One version of a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blob {
    /// Length of the content in bytes.
    pub size: u64,
    /// Plain BLAKE3 of the content; it does not depend on the chunking.
    pub content: Hash,
    /// Chunks in file order. For an archive: first those of its members, then
    /// those of what is between them.
    pub chunks: Vec<Hash>,
    /// How to put an archive together from the content of the chunks. Empty
    /// for files that are stored as they are.
    ///
    /// Stored as one array, three numbers for each part.
    pub parts: Vec<Part>,
    /// Fields written by a newer version.
    pub extra: Map,
}

/// What a tree entry is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Regular file.
    File = 1,
    /// Regular file with the executable bit.
    Executable = 2,
    /// Symbolic link; the blob holds the target.
    Symlink = 3,
    /// Directory; the hash is a tree.
    Dir = 4,
}

/// An entry of a directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeEntry {
    /// File name, without slashes.
    pub name: String,
    /// Type of the entry.
    pub mode: Mode,
    /// Blob, or tree for directories.
    pub hash: Hash,
}

/// A directory.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Tree {
    /// Entries in byte order of their names.
    pub entries: Vec<TreeEntry>,
    /// Fields written by a newer version.
    pub extra: Map,
}

/// A snapshot of the whole repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    /// Root directory.
    pub tree: Hash,
    /// Parent commits: none for the first commit, two or more for a merge.
    pub parents: Vec<Hash>,
    /// Author, usually `Name <email>`.
    pub author: String,
    /// Seconds since the Unix epoch.
    pub time: i64,
    /// Message as written.
    pub message: String,
    /// Fields written by a newer version.
    pub extra: Map,
}

/// Whether `name` can be written to disk as one path component without
/// escaping the working copy or reaching the repository's own data.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains(['/', '\0'])
        && !(cfg!(windows) && name.contains(['\\', ':']))
        && !name.eq_ignore_ascii_case(REPO_DIR)
}

/// A decoded map that hands out its fields; what is left becomes `extra`.
struct Fields(Map, &'static str);

impl Fields {
    fn read(bytes: &[u8], what: &'static str) -> Result<Fields> {
        let mut fields = Fields(Value::decode_map(bytes)?, what);
        match fields.get(0, Value::as_int)? {
            VERSION => Ok(fields),
            v => Err(Error::Invalid(format!(
                "this {what} has version {v}; update Antara"
            ))),
        }
    }

    fn get<T>(&mut self, key: u64, read: impl Fn(&Value) -> Option<T>) -> Result<T> {
        let value = self.0.remove(&key);
        value
            .as_ref()
            .and_then(read)
            .ok_or_else(|| self.bad(&format!("field {key}")))
    }

    fn bad(&self, why: &str) -> Error {
        Error::Corrupt(format!("{}: {why}", self.1))
    }
}

fn encode(extra: &Map, fields: Vec<Value>) -> Vec<u8> {
    let mut map = extra.clone();
    map.insert(0, Value::Int(VERSION));
    map.extend((1..).zip(fields));
    Value::Map(map).encode()
}

impl Blob {
    /// Encodes the object.
    pub fn encode(&self) -> Vec<u8> {
        let chunks = self.chunks.iter().flat_map(|h| h.0).collect();
        let size = Value::Int(self.size as i64);
        let mut extra = self.extra.clone();
        if !self.parts.is_empty() {
            let numbers = self
                .parts
                .iter()
                .flat_map(|p| [p.before, p.size, p.encoding]);
            let numbers = numbers.map(|n| Value::Int(n as i64)).collect();
            extra.insert(4, Value::Array(numbers));
        }
        encode(
            &extra,
            vec![size, self.content.into(), Value::Bytes(chunks)],
        )
    }

    /// Decodes the object.
    pub fn decode(bytes: &[u8]) -> Result<Blob> {
        let mut f = Fields::read(bytes, "blob")?;
        let size = f.get(1, Value::as_u64)?;
        let content = f.get(2, Value::as_hash)?;
        let raw = f.get(3, |v| v.as_bytes().map(<[u8]>::to_vec))?;
        if raw.len() % 32 != 0 {
            return Err(f.bad("chunk list"));
        }
        let chunks = raw.as_chunks().0.iter().copied().map(Hash).collect();
        let parts = if f.0.contains_key(&4) {
            f.get(4, parts)?
        } else {
            vec![]
        };
        Ok(Blob {
            size,
            content,
            chunks,
            parts,
            extra: f.0,
        })
    }
}

/// Reads the parts of an archive; there is at least one.
fn parts(value: &Value) -> Option<Vec<Part>> {
    let numbers: Vec<u64> = value
        .as_array()?
        .iter()
        .map(Value::as_u64)
        .collect::<Option<_>>()?;
    let (parts, []) = numbers.as_chunks() else {
        return None;
    };
    let part = |[before, size, encoding]: &[u64; 3]| Part {
        before: *before,
        size: *size,
        encoding: *encoding,
    };
    (!parts.is_empty()).then(|| parts.iter().map(part).collect())
}

impl Tree {
    /// Encodes the object.
    pub fn encode(&self) -> Vec<u8> {
        let entry = |e: &TreeEntry| {
            Value::Array(vec![
                e.name.as_str().into(),
                Value::Int(e.mode as i64),
                e.hash.into(),
            ])
        };
        encode(
            &self.extra,
            vec![Value::Array(self.entries.iter().map(entry).collect())],
        )
    }

    /// Decodes the object and checks that every name is safe to check out.
    pub fn decode(bytes: &[u8]) -> Result<Tree> {
        let mut f = Fields::read(bytes, "tree")?;
        let raw = f.get(1, |v| v.as_array().map(<[Value]>::to_vec))?;
        let mut entries: Vec<TreeEntry> = Vec::new();
        for item in &raw {
            let entry = match item.as_array() {
                Some([name, mode, hash]) => tree_entry(name, mode, hash),
                _ => None,
            };
            let entry = entry.ok_or_else(|| f.bad("entry"))?;
            if entries.last().is_some_and(|last| last.name >= entry.name) {
                return Err(f.bad("entries out of order"));
            }
            entries.push(entry);
        }
        Ok(Tree {
            entries,
            extra: f.0,
        })
    }
}

/// Reads the number stored for a [`Mode`].
pub(crate) fn mode_from_int(n: i64) -> Option<Mode> {
    let all = [Mode::File, Mode::Executable, Mode::Symlink, Mode::Dir];
    all.into_iter().find(|m| *m as i64 == n)
}

fn tree_entry(name: &Value, mode: &Value, hash: &Value) -> Option<TreeEntry> {
    let name = name.as_text().filter(|n| valid_name(n))?.to_owned();
    Some(TreeEntry {
        name,
        mode: mode_from_int(mode.as_int()?)?,
        hash: hash.as_hash()?,
    })
}

impl Commit {
    /// Encodes the object.
    pub fn encode(&self) -> Vec<u8> {
        let parents = self.parents.iter().map(|h| (*h).into()).collect();
        let (author, message) = (self.author.as_str().into(), self.message.as_str().into());
        let time = Value::Int(self.time);
        encode(
            &self.extra,
            vec![
                self.tree.into(),
                Value::Array(parents),
                author,
                time,
                message,
            ],
        )
    }

    /// Decodes the object.
    pub fn decode(bytes: &[u8]) -> Result<Commit> {
        let mut f = Fields::read(bytes, "commit")?;
        let text = |v: &Value| v.as_text().map(str::to_owned);
        Ok(Commit {
            tree: f.get(1, Value::as_hash)?,
            parents: f.get(2, |v| v.as_array()?.iter().map(Value::as_hash).collect())?,
            author: f.get(3, text)?,
            time: f.get(4, Value::as_int)?,
            message: f.get(5, text)?,
            extra: f.0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blob() -> Blob {
        let content = Hash(*blake3::hash(b"hello").as_bytes());
        Blob {
            size: 5,
            content,
            chunks: vec![Kind::Chunk.hash(b"hello")],
            parts: vec![],
            extra: Map::new(),
        }
    }

    fn tree() -> Tree {
        let hash = Kind::Blob.hash(&blob().encode());
        let entry = |name: &str, mode| TreeEntry {
            name: name.into(),
            mode,
            hash,
        };
        let entries = vec![
            entry("a.kicad_sch", Mode::File),
            entry("ಅ.step", Mode::Executable),
        ];
        Tree {
            entries,
            extra: Map::new(),
        }
    }

    fn commit() -> Commit {
        let tree = Kind::Tree.hash(&tree().encode());
        let parents = vec![Kind::Commit.hash(b"parent")];
        let (author, message) = ("Asha <asha@example.com>".into(), "first\n".into());
        Commit {
            tree,
            parents,
            author,
            time: 1_700_000_000,
            message,
            extra: Map::new(),
        }
    }

    /// If this fails, the stored format changed and existing repositories
    /// break. Do not update the values to make it pass.
    #[test]
    fn golden_hashes() {
        assert_eq!(
            Kind::Chunk.hash(b"hello").to_string(),
            "ee435a8a271e09294e296733cc89bd37c9ab3689f2db7c41b7ffb403525dcaba"
        );
        assert_eq!(
            Kind::Blob.hash(&blob().encode()).to_string(),
            "5cbaca7e78cf7ac954f83d0e6d2d83e8901732a9cfa7a1a07495ec0e566b7e84"
        );
        assert_eq!(
            Kind::Tree.hash(&tree().encode()).to_string(),
            "739dd9eba2040780f3fd0ec04798be2e30b4b4a23d041756e4a839c3f463f211"
        );
        assert_eq!(
            Kind::Commit.hash(&commit().encode()).to_string(),
            "074d1e9aecf0c3ff5ca96d90b8f11ae3771de9924b5a61cc15480013049aff9c"
        );
    }

    #[test]
    fn unknown_fields_survive() {
        let mut c = commit();
        c.extra.insert(99, "from the future".into());
        let bytes = c.encode();
        let back = Commit::decode(&bytes).unwrap();
        assert_eq!(back, c);
        assert_eq!(back.encode(), bytes);
        assert_eq!(Blob::decode(&blob().encode()).unwrap(), blob());
        assert_eq!(Tree::decode(&tree().encode()).unwrap(), tree());
    }

    #[test]
    fn trees_reject_unsafe_and_unsorted_names() {
        for name in ["..", ".", "", "a/b", ".antara", ".Antara", "nul\0"] {
            let mut t = tree();
            t.entries.truncate(1);
            t.entries[0].name = name.into();
            assert!(Tree::decode(&t.encode()).is_err(), "{name:?}");
        }
        let mut t = tree();
        t.entries.reverse();
        assert!(Tree::decode(&t.encode()).is_err());
    }
}
