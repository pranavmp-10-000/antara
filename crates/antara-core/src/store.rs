//! Content-addressed object storage.
//!
//! Each object is a file `objects/<2 hex>/<62 hex>`: one byte for the type,
//! one for the encoding (0 = raw), the length as `u64` little-endian, then the
//! data. Files appear by rename, so a crash never leaves a partial object.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::object::{Blob, Commit, Kind, Tree};
use crate::{Error, Hash, Result, fsutil};

const HEADER: usize = 10;
const RAW: u8 = 0;

/// The object store of one repository.
pub struct Store {
    objects: PathBuf,
    tmp: PathBuf,
}

impl Store {
    /// Opens the store inside the repository directory `dir`.
    pub fn open(dir: &Path) -> Store {
        Store {
            objects: dir.join("objects"),
            tmp: dir.join("tmp"),
        }
    }

    fn path(&self, hash: &Hash) -> PathBuf {
        let hex = hash.to_string();
        self.objects.join(&hex[..2]).join(&hex[2..])
    }

    /// Whether an object is present. Does not verify it.
    pub fn has(&self, hash: &Hash) -> bool {
        self.path(hash).is_file()
    }

    /// Stores an object and returns its address.
    pub fn put(&self, kind: Kind, bytes: &[u8]) -> Result<Hash> {
        let hash = kind.hash(bytes);
        let path = self.path(&hash);
        // Storing an object again replaces a damaged copy.
        if path.is_file() && self.read(&hash).is_ok() {
            return Ok(hash);
        }
        if let Some(dir) = path.parent() {
            fsutil::create_dirs(dir)?;
        }
        let mut data = Vec::with_capacity(HEADER + bytes.len());
        data.extend_from_slice(&[kind as u8, RAW]);
        data.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        data.extend_from_slice(bytes);
        fsutil::write_atomic(&self.tmp, &path, &data)?;
        Ok(hash)
    }

    /// Type of an object, without verifying its content; `None` if it is
    /// missing or damaged beyond recognition.
    pub fn kind(&self, hash: &Hash) -> Option<Kind> {
        let mut byte = [0];
        let mut file = fs::File::open(self.path(hash)).ok()?;
        file.read_exact(&mut byte).ok()?;
        Kind::from_byte(byte[0])
    }

    /// Reads an object of any type and verifies it against its address.
    pub fn read(&self, hash: &Hash) -> Result<(Kind, Vec<u8>)> {
        let bad = |why: &str| Error::Corrupt(format!("object {hash}: {why}"));
        let data = fsutil::read_optional(&self.path(hash))?;
        let mut data = data.ok_or_else(|| Error::NotFound(format!("object {hash} is missing")))?;
        let header = data.get(..HEADER).ok_or_else(|| bad("truncated"))?;
        let kind = Kind::from_byte(header[0]).ok_or_else(|| bad("unknown type"))?;
        if header[1] != RAW {
            return Err(bad("unknown encoding"));
        }
        if header[2..] != ((data.len() - HEADER) as u64).to_le_bytes() {
            return Err(bad("wrong length"));
        }
        data.drain(..HEADER);
        if kind.hash(&data) != *hash {
            return Err(bad("content does not match its hash"));
        }
        Ok((kind, data))
    }

    /// Reads and verifies an object that must have the given type.
    pub fn get(&self, kind: Kind, hash: &Hash) -> Result<Vec<u8>> {
        match self.read(hash)? {
            (found, data) if found == kind => Ok(data),
            (found, _) => Err(Error::Corrupt(format!(
                "object {hash} is a {found:?}, not a {kind:?}"
            ))),
        }
    }

    /// Reads a blob.
    pub fn blob(&self, hash: &Hash) -> Result<Blob> {
        Blob::decode(&self.get(Kind::Blob, hash)?)
    }

    /// Reads a tree.
    pub fn tree(&self, hash: &Hash) -> Result<Tree> {
        Tree::decode(&self.get(Kind::Tree, hash)?)
    }

    /// Reads a commit.
    pub fn commit(&self, hash: &Hash) -> Result<Commit> {
        Commit::decode(&self.get(Kind::Commit, hash)?)
    }

    /// Stores a file's content and returns its blob.
    pub fn put_file(&self, content: &[u8]) -> Result<Hash> {
        let blob = describe(content);
        if !content.is_empty() {
            self.put(Kind::Chunk, content)?;
        }
        self.put(Kind::Blob, &blob.encode())
    }

    /// Rebuilds a file's exact content.
    pub fn read_file(&self, hash: &Hash) -> Result<Vec<u8>> {
        let blob = self.blob(hash)?;
        let mut out = Vec::new();
        for chunk in &blob.chunks {
            out.extend_from_slice(&self.get(Kind::Chunk, chunk)?);
        }
        let content = Hash(*blake3::hash(&out).as_bytes());
        if out.len() as u64 != blob.size || content != blob.content {
            return Err(Error::Corrupt(format!(
                "blob {hash}: chunks do not match the file"
            )));
        }
        Ok(out)
    }

    /// Lists every stored address in ascending order.
    pub fn list(&self) -> Result<Vec<Hash>> {
        let mut out = Vec::new();
        for dir in read_dir(&self.objects)? {
            // Other files, such as `.DS_Store`, are not ours; skip them.
            if !dir.path().is_dir() {
                continue;
            }
            let prefix = dir.file_name().to_string_lossy().into_owned();
            let names = read_dir(&dir.path())?;
            let names = names
                .iter()
                .map(|f| f.file_name().to_string_lossy().into_owned());
            out.extend(names.filter_map(|name| format!("{prefix}{name}").parse::<Hash>().ok()));
        }
        out.sort_unstable();
        Ok(out)
    }
}

fn read_dir(dir: &Path) -> Result<Vec<fs::DirEntry>> {
    fs::read_dir(dir)
        .and_then(Iterator::collect)
        .map_err(Error::io(dir))
}

/// The blob that `content` is stored as.
fn describe(content: &[u8]) -> Blob {
    let chunks = match content {
        [] => vec![],
        _ => vec![Kind::Chunk.hash(content)],
    };
    let hash = Hash(*blake3::hash(content).as_bytes());
    Blob {
        size: content.len() as u64,
        content: hash,
        chunks,
        extra: Default::default(),
    }
}

/// Address `content` would have as a blob, without storing it.
pub fn hash_file(content: &[u8]) -> Hash {
    Kind::Blob.hash(&describe(content).encode())
}
