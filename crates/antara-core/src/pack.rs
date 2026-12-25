//! Pack files: many objects in one file.
//!
//! A pack is `ANTPACK1` followed by records. A record is a 50-byte header
//! (type `u8`, encoding `u8`, length `u64`, stored length `u64`, address) and
//! the stored data; integers are little-endian. The file is named after the
//! BLAKE3 of its content and appears by rename, so a visible pack is complete.
//!
//! The `.idx` beside it is `ANTINDX1`, then `(address, offset, stored length)`
//! in ascending order of address, then the BLAKE3 of all of that. It appears
//! before its pack and disappears after it, so a crash can only leave an index
//! without a pack, which is ignored. If an index is missing or damaged
//! anyway, the pack itself is scanned.

use std::fs::{self, File};
use std::io::{BufWriter, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::{Error, Hash, Result, fsutil};

const PACK_MAGIC: &[u8; 8] = b"ANTPACK1";
const INDEX_MAGIC: &[u8; 8] = b"ANTINDX1";
const RECORD: usize = 50;
const ENTRY: usize = 48;

/// Size at which a new pack is started.
const MAX_PACK: u64 = 256 * 1024 * 1024;

/// An object as it is stored, loose or packed.
pub(crate) struct Stored {
    pub kind: u8,
    pub encoding: u8,
    /// Length after decoding.
    pub len: u64,
    pub data: Vec<u8>,
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    let mut raw = [0; 8];
    raw.copy_from_slice(&bytes[at..at + 8]);
    u64::from_le_bytes(raw)
}

/// A pack. The file is only open while something reads it, so that a store
/// with many packs does not run into the limit on open files.
pub(crate) struct Pack {
    pub path: PathBuf,
    /// The entries of the index file, without its magic and checksum.
    index: Vec<u8>,
    len: u64,
    /// Whether the index file was missing or damaged.
    pub scanned: bool,
}

impl Pack {
    pub fn open(path: &Path) -> Result<Pack> {
        let mut file = File::open(path).map_err(Error::io(path))?;
        let len = file.metadata().map_err(Error::io(path))?.len();
        let index = fsutil::read_optional(&path.with_extension("idx"))?;
        let index = index.and_then(check_index);
        let scanned = index.is_none();
        let index = match index {
            Some(index) => index,
            None => encode_entries(scan(&mut file, len, path)?),
        };
        Ok(Pack {
            path: path.to_path_buf(),
            index,
            len,
            scanned,
        })
    }

    fn entries(&self) -> &[[u8; ENTRY]] {
        self.index.as_chunks().0
    }

    fn find(&self, hash: &Hash) -> Option<(u64, u64)> {
        let entries = self.entries();
        let at = entries.binary_search_by(|e| e[..32].cmp(&hash.0)).ok()?;
        Some((u64_at(&entries[at], 32), u64_at(&entries[at], 40)))
    }

    pub fn has(&self, hash: &Hash) -> bool {
        self.find(hash).is_some()
    }

    pub fn hashes(&self) -> impl Iterator<Item = Hash> {
        self.entries()
            .iter()
            .filter_map(|e| Hash::from_slice(&e[..32]))
    }

    /// Size in bytes.
    pub fn size(&self) -> u64 {
        self.len
    }

    /// Whether every record has one of these encodings.
    pub fn all_encoded(&self, encodings: &[u8]) -> Result<bool> {
        let mut file = File::open(&self.path).map_err(Error::io(&self.path))?;
        for entry in self.entries() {
            let mut head = [0; 2];
            file.seek(SeekFrom::Start(u64_at(entry, 32)))
                .and_then(|_| file.read_exact(&mut head))
                .map_err(Error::io(&self.path))?;
            if !encodings.contains(&head[1]) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Reads an object without verifying it; `None` if it is not here, or if
    /// `gc` has replaced the pack.
    pub fn read(&self, hash: &Hash) -> Result<Option<Stored>> {
        let Some((offset, stored)) = self.find(hash) else {
            return Ok(None);
        };
        let bad = || Error::Corrupt(format!("{}: record of {hash}", self.path.display()));
        let end = offset
            .checked_add(RECORD as u64)
            .and_then(|n| n.checked_add(stored));
        let size = usize::try_from(stored).map_err(|_| bad())?;
        if end.is_none_or(|end| end > self.len) {
            return Err(bad());
        }
        let mut data = vec![0; RECORD + size];
        let mut file = match File::open(&self.path) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(Error::io(&self.path)(e)),
        };
        file.seek(SeekFrom::Start(offset))
            .and_then(|_| file.read_exact(&mut data))
            .map_err(Error::io(&self.path))?;
        if data[18..RECORD] != hash.0 || u64_at(&data, 10) != stored {
            return Err(bad());
        }
        let (kind, encoding, len) = (data[0], data[1], u64_at(&data, 2));
        data.drain(..RECORD);
        Ok(Some(Stored {
            kind,
            encoding,
            len,
            data,
        }))
    }
}

/// Validates an index file and returns its entries.
fn check_index(mut bytes: Vec<u8>) -> Option<Vec<u8>> {
    let body = bytes.len().checked_sub(32)?;
    let sum = Hash::from_slice(&bytes[body..])?;
    let ok = body >= 8
        && (body - 8) % ENTRY == 0
        && bytes.starts_with(INDEX_MAGIC)
        && *blake3::hash(&bytes[..body]).as_bytes() == sum.0;
    bytes.truncate(body);
    ok.then(|| bytes.split_off(8))
}

type Entry = (Hash, u64, u64);

fn encode_entries(mut entries: Vec<Entry>) -> Vec<u8> {
    entries.sort_unstable();
    let mut out = Vec::with_capacity(entries.len() * ENTRY);
    for (hash, offset, stored) in entries {
        out.extend_from_slice(&hash.0);
        out.extend_from_slice(&offset.to_le_bytes());
        out.extend_from_slice(&stored.to_le_bytes());
    }
    out
}

/// Rebuilds the entries by walking the records of a pack.
fn scan(file: &mut File, len: u64, path: &Path) -> Result<Vec<Entry>> {
    let bad = || Error::Corrupt(format!("{} is not a complete pack", path.display()));
    let mut magic = [0; 8];
    file.read_exact(&mut magic).map_err(|_| bad())?;
    if magic != *PACK_MAGIC {
        return Err(bad());
    }
    let (mut entries, mut at) = (Vec::new(), 8);
    while at < len {
        let mut head = [0; RECORD];
        file.seek(SeekFrom::Start(at)).map_err(Error::io(path))?;
        file.read_exact(&mut head).map_err(|_| bad())?;
        let stored = u64_at(&head, 10);
        let next = (at + RECORD as u64)
            .checked_add(stored)
            .filter(|n| *n <= len);
        entries.push((Hash::from_slice(&head[18..]).ok_or_else(bad)?, at, stored));
        at = next.ok_or_else(bad)?;
    }
    Ok(entries)
}

/// Writes objects into one or more new packs.
pub(crate) struct PackWriter {
    dir: PathBuf,
    tmp: PathBuf,
    current: Option<Current>,
    /// Packs that are complete.
    pub done: Vec<PathBuf>,
}

struct Current {
    temp: PathBuf,
    file: BufWriter<File>,
    hasher: blake3::Hasher,
    entries: Vec<Entry>,
    len: u64,
}

impl Current {
    fn write(&mut self, bytes: &[u8]) -> Result<()> {
        self.hasher.update(bytes);
        self.len += bytes.len() as u64;
        self.file.write_all(bytes).map_err(Error::io(&self.temp))
    }
}

impl PackWriter {
    pub fn new(dir: &Path, tmp: &Path) -> PackWriter {
        PackWriter {
            dir: dir.into(),
            tmp: tmp.into(),
            current: None,
            done: vec![],
        }
    }

    pub fn put(&mut self, hash: &Hash, object: &Stored) -> Result<()> {
        if self.current.as_ref().is_some_and(|c| c.len >= MAX_PACK) {
            self.finish()?;
        }
        if self.current.is_none() {
            fsutil::create_dirs(&self.dir)?;
            let (temp, file) = fsutil::temp_file(&self.tmp)?;
            let (file, hasher) = (BufWriter::new(file), blake3::Hasher::new());
            let mut new = Current {
                temp,
                file,
                hasher,
                entries: vec![],
                len: 0,
            };
            new.write(PACK_MAGIC)?;
            self.current = Some(new);
        }
        let Some(current) = &mut self.current else {
            return Ok(());
        };
        let stored = object.data.len() as u64;
        current.entries.push((*hash, current.len, stored));
        let mut head = vec![object.kind, object.encoding];
        head.extend_from_slice(&object.len.to_le_bytes());
        head.extend_from_slice(&stored.to_le_bytes());
        head.extend_from_slice(&hash.0);
        current.write(&head)?;
        current.write(&object.data)
    }

    /// Completes the current pack and makes it visible and durable.
    pub fn finish(&mut self) -> Result<()> {
        let Some(current) = self.current.take() else {
            return Ok(());
        };
        let temp = current.temp;
        let file = current
            .file
            .into_inner()
            .map_err(|e| Error::io(&temp)(e.into_error()))?;
        file.sync_all().map_err(Error::io(&temp))?;
        drop(file);
        let name = Hash(*current.hasher.finalize().as_bytes());
        let path = self.dir.join(format!("{name}.pack"));
        let mut index = INDEX_MAGIC.to_vec();
        index.extend(encode_entries(current.entries));
        let sum = blake3::hash(&index);
        index.extend_from_slice(sum.as_bytes());
        fsutil::write_atomic(&self.tmp, &path.with_extension("idx"), &index)?;
        fs::rename(&temp, &path).map_err(Error::io(&path))?;
        fsutil::sync_parent(&path)?;
        self.done.push(path);
        Ok(())
    }
}
