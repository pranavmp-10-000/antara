//! Pack files: many objects in one file.
//!
//! A pack is `ANTPACK1` followed by records. A record is a 50-byte header
//! (type `u8`, encoding `u8`, length `u64`, stored length `u64`, address) and
//! the stored data; integers are little-endian. The file is named after the
//! BLAKE3 of its content and appears by rename, so a visible pack is complete.
//!
//! A record of type 0 is not an object but a group: several objects one after
//! the other, compressed together because they are alike. Its address is the
//! BLAKE3 of that, in a domain of its own. The objects follow as slices, whose
//! data is the offset of the group record and the position in the group. Groups
//! are not in the index.
//!
//! The `.idx` beside it is `ANTINDX1`, then `(address, offset, stored length)`
//! in ascending order of address, then the BLAKE3 of all of that. It appears
//! before its pack and disappears after it, so a crash can only leave an index
//! without a pack, which is ignored. If an index is missing or damaged
//! anyway, the pack itself is scanned.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufWriter, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::{Error, Hash, Result, fsutil};

const PACK_MAGIC: &[u8; 8] = b"ANTPACK1";
const INDEX_MAGIC: &[u8; 8] = b"ANTINDX1";
const RECORD: usize = 50;
/// Type of a group record.
const GROUP: u8 = 0;
const ENTRY: usize = 48;

/// Size at which a new pack is started.
pub(crate) const MAX_PACK: u64 = 256 * 1024 * 1024;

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

    /// Addresses in the order of the records.
    pub fn in_place(&self) -> Vec<Hash> {
        let mut entries: Vec<_> = self.entries().iter().collect();
        entries.sort_unstable_by_key(|e| u64_at(*e, 32));
        entries
            .into_iter()
            .filter_map(|e| Hash::from_slice(&e[..32]))
            .collect()
    }

    /// Size in bytes.
    pub fn size(&self) -> u64 {
        self.len
    }

    /// The base of every object, if each is stored whole with one of the
    /// encodings in `whole` or as a difference, encoding `delta`, whose data
    /// starts with the base. `None` if one has another encoding.
    pub fn bases(&self, delta: u8, whole: &[u8]) -> Result<Option<HashMap<Hash, Option<Hash>>>> {
        let mut file = File::open(&self.path).map_err(Error::io(&self.path))?;
        let mut out = HashMap::new();
        for entry in self.entries() {
            let Some(hash) = Hash::from_slice(&entry[..32]) else {
                continue;
            };
            let (encoding, base) = self.base_at(&mut file, u64_at(entry, 32), delta)?;
            if base.is_none() && !whole.contains(&encoding) {
                return Ok(None);
            }
            out.insert(hash, base);
        }
        Ok(Some(out))
    }

    /// The base of one object, `Some(None)` if it is stored whole; `None` if
    /// it is not here.
    pub fn base(&self, hash: &Hash, delta: u8) -> Result<Option<Option<Hash>>> {
        let Some((offset, _)) = self.find(hash) else {
            return Ok(None);
        };
        let mut file = File::open(&self.path).map_err(Error::io(&self.path))?;
        Ok(Some(self.base_at(&mut file, offset, delta)?.1))
    }

    /// Encoding and base of the record at `offset`.
    fn base_at(&self, file: &mut File, offset: u64, delta: u8) -> Result<(u8, Option<Hash>)> {
        let mut head = [0; RECORD + 32];
        // The offset comes from a file, so it can be anything.
        let left = usize::try_from(self.len.saturating_sub(offset)).unwrap_or(usize::MAX);
        let size = left.min(head.len());
        if size < RECORD {
            let path = self.path.display();
            return Err(Error::Corrupt(format!(
                "{path}: a record reaches past the end"
            )));
        }
        file.seek(SeekFrom::Start(offset))
            .and_then(|_| file.read_exact(&mut head[..size]))
            .map_err(Error::io(&self.path))?;
        let base = (head[1] == delta)
            .then(|| Hash::from_slice(&head[RECORD..]))
            .flatten();
        Ok((head[1], base))
    }

    /// Address, length and compressed length of the group whose record is at
    /// `offset`; `None` if `gc` has replaced the pack.
    pub fn group(&self, offset: u64) -> Result<Option<(Hash, u64, u64)>> {
        let bad = || Error::Corrupt(format!("{}: group at {offset}", self.path.display()));
        let Some(head) = self.bytes(offset, RECORD as u64)? else {
            return Ok(None);
        };
        if head[0] != GROUP {
            return Err(bad());
        }
        let hash = Hash::from_slice(&head[18..]).ok_or_else(bad)?;
        Ok(Some((hash, u64_at(&head, 2), u64_at(&head, 10))))
    }

    /// Compressed content of the group whose record is at `offset`.
    pub fn group_data(&self, offset: u64, stored: u64) -> Result<Option<Vec<u8>>> {
        self.bytes(offset.saturating_add(RECORD as u64), stored)
    }

    /// Reads part of the file; `None` if the file is gone.
    fn bytes(&self, offset: u64, len: u64) -> Result<Option<Vec<u8>>> {
        let end = offset.checked_add(len).filter(|end| *end <= self.len);
        let size = usize::try_from(len).ok().filter(|_| end.is_some());
        let size = size.ok_or_else(|| {
            Error::Corrupt(format!(
                "{}: a record reaches past the end",
                self.path.display()
            ))
        })?;
        let mut file = match File::open(&self.path) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(Error::io(&self.path)(e)),
        };
        let mut data = vec![0; size];
        file.seek(SeekFrom::Start(offset))
            .and_then(|_| file.read_exact(&mut data))
            .map_err(Error::io(&self.path))?;
        Ok(Some(data))
    }

    /// Reads an object without verifying it; `None` if it is not here, or if
    /// `gc` has replaced the pack.
    pub fn read(&self, hash: &Hash) -> Result<Option<Stored>> {
        let Some((offset, stored)) = self.find(hash) else {
            return Ok(None);
        };
        let bad = || Error::Corrupt(format!("{}: record of {hash}", self.path.display()));
        let len = stored.checked_add(RECORD as u64).ok_or_else(bad)?;
        let Some(mut data) = self.bytes(offset, len)? else {
            return Ok(None);
        };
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
        if head[0] != GROUP {
            entries.push((Hash::from_slice(&head[18..]).ok_or_else(bad)?, at, stored));
        }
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
    fn record(&mut self, hash: &Hash, object: &Stored) -> Result<()> {
        let mut head = vec![object.kind, object.encoding];
        head.extend_from_slice(&object.len.to_le_bytes());
        head.extend_from_slice(&(object.data.len() as u64).to_le_bytes());
        head.extend_from_slice(&hash.0);
        self.write(&head)?;
        self.write(&object.data)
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
        let current = self.current()?;
        current
            .entries
            .push((*hash, current.len, object.data.len() as u64));
        current.record(hash, object)
    }

    /// Writes a group and the slices that make it up, all into one pack. The
    /// slices lack only the first half of their data, the offset of the group.
    pub fn put_group(
        &mut self,
        group: &Hash,
        len: u64,
        data: Vec<u8>,
        slices: Vec<(Hash, Stored)>,
    ) -> Result<()> {
        let current = self.current()?;
        let offset = current.len.to_le_bytes();
        current.record(
            group,
            &Stored {
                kind: GROUP,
                encoding: 0,
                len,
                data,
            },
        )?;
        for (hash, mut slice) in slices {
            slice.data.splice(0..0, offset);
            current
                .entries
                .push((hash, current.len, slice.data.len() as u64));
            current.record(&hash, &slice)?;
        }
        Ok(())
    }

    /// Size of the pack that is being written, in bytes.
    pub fn size(&self) -> u64 {
        self.current.as_ref().map_or(0, |c| c.len)
    }

    /// The pack that takes the next record.
    fn current(&mut self) -> Result<&mut Current> {
        let new = match self.current.take() {
            Some(current) => current,
            None => {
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
                new
            }
        };
        Ok(self.current.insert(new))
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
