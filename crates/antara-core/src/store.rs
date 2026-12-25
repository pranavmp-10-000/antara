//! Content-addressed object storage.
//!
//! An object is either loose, in a file `objects/<2 hex>/<62 hex>` of its own,
//! or in a pack (see `pack.rs`). A loose file has one byte for the type, one
//! for the encoding (0 = raw, 1 = zstd; 2 and 3 are the same after `gc` has made
//! them as small as it can: 2 = zstd, 3 = raw), the length as `u64` little-endian, then the data. Files appear by rename, so a crash never leaves a partial
//! object.

use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use crate::object::{Blob, Commit, Kind, Tree};
use crate::pack::{Pack, PackWriter, Stored};
use crate::{Error, Hash, Result, chunk, fsutil};

const HEADER: usize = 10;
const RAW: u8 = 0;
const ZSTD: u8 = 1;
const ZSTD_BEST: u8 = 2;
const RAW_BEST: u8 = 3;
/// Level for new objects: fast.
const LEVEL: i32 = 3;
/// Level for `gc`: small. Reading is as fast as at any other level.
const BEST_LEVEL: i32 = 19;
/// `gc` does not touch a finished pack of at least this size.
const SETTLED: u64 = 32 * 1024 * 1024;
/// Objects that `gc` holds in memory at a time; each is at most about 1 MB.
const GC_BATCH: usize = 128;

/// A batch at least this large, in objects or bytes, becomes a pack: one file
/// to sync instead of many.
const PACK_OBJECTS: usize = 8;
const PACK_BYTES: usize = 4 * 1024 * 1024;

/// The object store of one repository.
pub struct Store {
    objects: PathBuf,
    packs: PathBuf,
    tmp: PathBuf,
    /// Open packs; `None` until first needed.
    open: RwLock<Option<Packs>>,
}

type Packs = Arc<Vec<Arc<Pack>>>;

/// What [`Store::gc`] did.
#[derive(Debug, Default)]
pub struct Gc {
    /// Objects in the store afterwards.
    pub kept: usize,
    /// Objects that were deleted.
    pub removed: usize,
    /// Size of the store before, in bytes.
    pub before: u64,
    /// Size of the store afterwards, in bytes.
    pub after: u64,
}

impl Store {
    /// Opens the store inside the repository directory `dir`.
    pub fn open(dir: &Path) -> Store {
        let open = RwLock::new(None);
        let (objects, packs, tmp) = (dir.join("objects"), dir.join("packs"), dir.join("tmp"));
        Store {
            objects,
            packs,
            tmp,
            open,
        }
    }

    fn path(&self, hash: &Hash) -> PathBuf {
        let hex = hash.to_string();
        self.objects.join(&hex[..2]).join(&hex[2..])
    }

    fn packs(&self) -> Result<Packs> {
        let open = self.open.read().unwrap_or_else(|e| e.into_inner()).clone();
        open.map_or_else(|| self.reload(), Ok)
    }

    fn reload(&self) -> Result<Packs> {
        let mut packs = Vec::new();
        for path in self.pack_files("pack")? {
            match Pack::open(&path) {
                Ok(pack) => packs.push(Arc::new(pack)),
                // `gc` replaced it after we listed the directory.
                Err(Error::Io { .. }) if !path.exists() => {}
                // `fsck` names it; the objects in it count as missing.
                Err(Error::Corrupt(_)) => {}
                Err(e) => return Err(e),
            }
        }
        let packs = Arc::new(packs);
        *self.open.write().unwrap_or_else(|e| e.into_inner()) = Some(packs.clone());
        Ok(packs)
    }

    fn pack_files(&self, extension: &str) -> Result<Vec<PathBuf>> {
        if !self.packs.is_dir() {
            return Ok(vec![]);
        }
        let mut paths: Vec<_> = read_dir(&self.packs)?.iter().map(|e| e.path()).collect();
        paths.retain(|p| p.extension().is_some_and(|e| e == extension));
        paths.sort();
        Ok(paths)
    }

    /// Whether an object is present. Does not verify it.
    pub fn has(&self, hash: &Hash) -> bool {
        self.packs()
            .is_ok_and(|packs| packs.iter().any(|p| p.has(hash)))
            || self.path(hash).is_file()
    }

    /// Every copy of an object: usually one, two after an interrupted `gc`.
    fn copies(&self, packs: &Packs, hash: &Hash) -> Vec<Result<Stored>> {
        let mut out: Vec<_> = packs
            .iter()
            .filter_map(|p| p.read(hash).transpose())
            .collect();
        out.extend(self.read_loose(hash).transpose());
        out
    }

    fn read_loose(&self, hash: &Hash) -> Result<Option<Stored>> {
        let Some(mut data) = fsutil::read_optional(&self.path(hash))? else {
            return Ok(None);
        };
        if data.len() < HEADER {
            return Err(Error::Corrupt(format!("object {hash}: truncated")));
        }
        let mut len = [0; 8];
        len.copy_from_slice(&data[2..HEADER]);
        let (kind, encoding, len) = (data[0], data[1], u64::from_le_bytes(len));
        data.drain(..HEADER);
        Ok(Some(Stored {
            kind,
            encoding,
            len,
            data,
        }))
    }

    /// Type of an object, without verifying its content; `None` if it is
    /// missing or damaged beyond recognition.
    pub fn kind(&self, hash: &Hash) -> Option<Kind> {
        let kind = |packs: Packs| {
            let copies = self.copies(&packs, hash).into_iter().flatten();
            copies
                .into_iter()
                .find_map(|object| Kind::from_byte(object.kind))
        };
        // Like `find`, look again before saying that it is missing.
        kind(self.packs().ok()?).or_else(|| kind(self.reload().ok()?))
    }

    /// Finds and verifies an object; any undamaged copy will do. `gc` moves
    /// objects while others read, so a miss is only final after looking at a
    /// fresh list of packs.
    fn find(&self, hash: &Hash) -> Result<(Stored, Kind, Vec<u8>)> {
        let mut first = None;
        for fresh in [false, true] {
            let packs = if fresh { self.reload()? } else { self.packs()? };
            for copy in self.copies(&packs, hash) {
                let read = copy.and_then(|c| decode(hash, &c).map(|(kind, data)| (c, kind, data)));
                match read {
                    Ok(found) => return Ok(found),
                    Err(e) => first = first.or(Some(e)),
                }
            }
        }
        Err(first.unwrap_or_else(|| Error::NotFound(format!("object {hash} is missing"))))
    }

    /// What is wrong with the copies of an object, even if another is good.
    pub(crate) fn damage(&self, hash: &Hash) -> Result<Vec<Error>> {
        let check = |copy: Result<Stored>| copy.and_then(|c| decode(hash, &c)).err();
        Ok(self
            .copies(&self.packs()?, hash)
            .into_iter()
            .filter_map(check)
            .collect())
    }

    /// Whether a blob and all its chunks are present.
    pub(crate) fn has_file(&self, hash: &Hash) -> bool {
        self.blob(hash)
            .is_ok_and(|blob| blob.chunks.iter().all(|c| self.has(c)))
    }

    /// Number of pack files.
    pub fn pack_count(&self) -> Result<usize> {
        Ok(self.pack_files("pack")?.len())
    }

    fn put_loose(&self, hash: &Hash, object: &Stored) -> Result<()> {
        let path = self.path(hash);
        if let Some(dir) = path.parent() {
            fsutil::create_dirs(dir)?;
        }
        let mut data = vec![object.kind, object.encoding];
        data.extend_from_slice(&object.len.to_le_bytes());
        data.extend_from_slice(&object.data);
        fsutil::write_atomic(&self.tmp, &path, &data)
    }

    /// Stores one object and returns its address.
    pub fn put(&self, kind: Kind, bytes: &[u8]) -> Result<Hash> {
        let mut batch = self.batch();
        let hash = batch.put(kind, bytes)?;
        batch.finish()?;
        Ok(hash)
    }

    /// Starts storing several objects at once.
    pub fn batch(&self) -> Batch<'_> {
        Batch {
            store: self,
            seen: HashSet::new(),
            held: vec![],
            bytes: 0,
            packs: None,
        }
    }

    /// Reads an object of any type and verifies it against its address.
    pub fn read(&self, hash: &Hash) -> Result<(Kind, Vec<u8>)> {
        let (_, kind, data) = self.find(hash)?;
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

    /// Rebuilds a file's exact content.
    pub fn read_file(&self, hash: &Hash) -> Result<Vec<u8>> {
        let blob = self.blob(hash)?;
        let mut out = Vec::new();
        for chunk in &blob.chunks {
            out.extend_from_slice(&self.get(Kind::Chunk, chunk)?);
        }
        if out.len() as u64 != blob.size || content_hash(&out) != blob.content {
            return Err(Error::Corrupt(format!(
                "blob {hash}: chunks do not match the file"
            )));
        }
        Ok(out)
    }

    fn list_loose(&self) -> Result<Vec<Hash>> {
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
        Ok(out)
    }

    /// Lists every stored address once, in ascending order.
    pub fn list(&self) -> Result<Vec<Hash>> {
        // Loose first: `gc` moves objects from here into packs.
        let mut out = self.list_loose()?;
        for pack in self.reload()?.iter() {
            out.extend(pack.hashes());
        }
        out.sort_unstable();
        out.dedup();
        Ok(out)
    }

    /// Damage to pack files that reading objects does not reveal.
    pub fn check_packs(&self) -> Result<Vec<String>> {
        let mut problems = Vec::new();
        for path in self.pack_files("pack")? {
            match Pack::open(&path) {
                Ok(pack) if pack.scanned && path.exists() => problems.push(format!(
                    "{}: index is missing or damaged (`antara gc` rebuilds it)",
                    path.display()
                )),
                Ok(_) => {}
                // `gc` replaced it meanwhile.
                Err(_) if !path.exists() => {}
                Err(e) => problems.push(e.to_string()),
            }
        }
        Ok(problems)
    }

    /// Total size of all objects on disk, in bytes.
    fn disk_size(&self) -> Result<u64> {
        let loose = self.list_loose()?.iter().map(|h| self.path(h)).collect();
        let files = [loose, self.pack_files("pack")?, self.pack_files("idx")?].concat();
        Ok(files
            .iter()
            .filter_map(|p| p.metadata().ok())
            .map(|m| m.len())
            .sum())
    }

    /// Moves every object that `keep` accepts into new packs and deletes the
    /// rest. The caller holds the repository lock.
    pub(crate) fn gc(&self, keep: impl Fn(&Hash) -> bool) -> Result<Gc> {
        let mut gc = Gc {
            before: self.disk_size()?,
            ..Gc::default()
        };
        let loose: HashSet<Hash> = self.list_loose()?.into_iter().collect();
        // An unreadable pack may still hold something worth rescuing.
        let paths = self.pack_files("pack")?;
        let packs = paths
            .iter()
            .map(|p| Pack::open(p))
            .collect::<Result<Vec<_>>>()?;
        // Large packs that are as good as they can be stay as they are.
        let mut settled = HashSet::new();
        let mut stay: HashSet<PathBuf> = HashSet::new();
        for (n, pack) in packs.iter().enumerate() {
            let elsewhere = |hash: &Hash| {
                loose.contains(hash) || packs.iter().enumerate().any(|(m, p)| m != n && p.has(hash))
            };
            if pack.size() < SETTLED
                || pack.scanned
                || !pack.hashes().all(|h| keep(&h) && !settled.contains(&h))
                || !pack.all_encoded(&[ZSTD_BEST, RAW_BEST])?
            {
                continue;
            }
            // Before another copy goes, this one must be good.
            let good = |h: &Hash| {
                let copy = pack.read(h).ok().flatten();
                copy.is_some_and(|c| decode(h, &c).is_ok())
            };
            if pack.hashes().filter(elsewhere).all(|h| good(&h)) {
                settled.extend(pack.hashes());
                stay.extend([pack.path.clone(), pack.path.with_extension("idx")]);
            }
        }
        let mut old = [paths, self.pack_files("idx")?].concat();
        old.retain(|path| !stay.contains(path));
        let mut writer = PackWriter::new(&self.packs, &self.tmp);
        let mut kept = self.list()?;
        let all = kept.len();
        kept.retain(|hash| keep(hash));
        gc.kept = kept.len();
        gc.removed = all - kept.len();
        kept.retain(|hash| !settled.contains(hash));
        for batch in kept.chunks(GC_BATCH) {
            for (hash, object) in batch.iter().zip(self.repack(batch)?) {
                writer.put(hash, &object)?;
            }
        }
        writer.finish()?;

        // Everything is safe in the new packs, so the old copies can go.
        let new: HashSet<PathBuf> = writer
            .done
            .iter()
            .flat_map(|p| [p.clone(), p.with_extension("idx")])
            .collect();
        let loose = loose.iter().map(|h| self.path(h));
        for path in old.into_iter().filter(|p| !new.contains(p)).chain(loose) {
            fs::remove_file(&path).map_err(Error::io(&path))?;
        }
        for dir in read_dir(&self.objects)? {
            let _ = fs::remove_dir(dir.path());
        }
        self.reload()?;
        gc.after = self.disk_size()?;
        Ok(gc)
    }
    /// Reads and verifies objects and compresses them as well as possible,
    /// on all processors.
    fn repack(&self, hashes: &[Hash]) -> Result<Vec<Stored>> {
        let threads = std::thread::available_parallelism().map_or(1, usize::from);
        let share = hashes.len().div_ceil(threads).max(1);
        std::thread::scope(|scope| {
            let work = |part| move || self.repack_part(part);
            let running: Vec<_> = hashes.chunks(share).map(|p| scope.spawn(work(p))).collect();
            let mut out = Vec::with_capacity(hashes.len());
            for thread in running {
                let failed = |_| Error::Invalid("a gc thread stopped unexpectedly".into());
                out.extend(thread.join().map_err(failed)??);
            }
            Ok(out)
        })
    }

    fn repack_part(&self, hashes: &[Hash]) -> Result<Vec<Stored>> {
        let mut compressor = zstd::bulk::Compressor::new(BEST_LEVEL).map_err(zstd_error)?;
        let mut out = Vec::with_capacity(hashes.len());
        for hash in hashes {
            // Verifies it too: the original is about to be deleted.
            let (mut object, _, content) = self.find(hash)?;
            if matches!(object.encoding, RAW | ZSTD) {
                let packed = compressor.compress(&content).map_err(zstd_error)?;
                if packed.len() < object.data.len() {
                    object.data = packed;
                    object.encoding = ZSTD_BEST;
                } else {
                    object.encoding = if object.encoding == ZSTD {
                        ZSTD_BEST
                    } else {
                        RAW_BEST
                    };
                }
            }
            out.push(object);
        }
        Ok(out)
    }
}

/// Objects being stored together. Small batches become loose objects, larger
/// ones a pack. Nothing refers to the objects before [`Batch::finish`].
pub struct Batch<'a> {
    store: &'a Store,
    seen: HashSet<Hash>,
    held: Vec<(Hash, Stored)>,
    bytes: usize,
    packs: Option<PackWriter>,
}

impl Batch<'_> {
    /// Adds an object and returns its address.
    pub fn put(&mut self, kind: Kind, bytes: &[u8]) -> Result<Hash> {
        let hash = kind.hash(bytes);
        // A damaged copy does not count: storing an object again repairs it.
        if self.seen.contains(&hash) || (self.store.has(&hash) && self.store.read(&hash).is_ok()) {
            return Ok(hash);
        }
        let object = encode(kind, bytes)?;
        self.seen.insert(hash);
        self.bytes += object.data.len();
        self.held.push((hash, object));
        if self.held.len() >= PACK_OBJECTS || self.bytes >= PACK_BYTES {
            let store = self.store;

            let new = || PackWriter::new(&store.packs, &store.tmp);
            let packs = self.packs.get_or_insert_with(new);
            for (hash, object) in self.held.drain(..) {
                packs.put(&hash, &object)?;
            }
            self.bytes = 0;
        }
        Ok(hash)
    }

    /// Adds a file's content and returns its blob.
    pub fn put_file(&mut self, content: &[u8]) -> Result<Hash> {
        let mut chunks = Vec::new();
        for piece in chunk::split(content) {
            chunks.push(self.put(Kind::Chunk, piece)?);
        }
        self.put(Kind::Blob, &blob(content, chunks).encode())
    }

    /// Makes every object of the batch visible and durable.
    pub fn finish(mut self) -> Result<()> {
        match self.packs.take() {
            Some(mut packs) => {
                for (hash, object) in &self.held {
                    packs.put(hash, object)?;
                }
                packs.finish()?;
                self.store.reload().map(drop)
            }
            None => self
                .held
                .iter()
                .try_for_each(|(hash, object)| self.store.put_loose(hash, object)),
        }
    }
}

fn zstd_error(e: std::io::Error) -> Error {
    Error::Invalid(format!("zstd: {e}"))
}

fn encode(kind: Kind, bytes: &[u8]) -> Result<Stored> {
    let packed = zstd::bulk::compress(bytes, LEVEL).map_err(zstd_error)?;
    let (encoding, data) = if packed.len() < bytes.len() {
        (ZSTD, packed)
    } else {
        (RAW, bytes.to_vec())
    };
    Ok(Stored {
        kind: kind as u8,
        encoding,
        len: bytes.len() as u64,
        data,
    })
}

/// Unpacks an object and verifies it against its address.
fn decode(hash: &Hash, object: &Stored) -> Result<(Kind, Vec<u8>)> {
    let bad = |why: &str| Error::Corrupt(format!("object {hash}: {why}"));
    let kind = Kind::from_byte(object.kind).ok_or_else(|| bad("unknown type"))?;
    let data = match object.encoding {
        RAW | RAW_BEST => object.data.clone(),
        ZSTD | ZSTD_BEST => {
            // Grow as data arrives, and never past the declared length.
            let mut data = Vec::new();
            zstd::stream::read::Decoder::with_buffer(object.data.as_slice())
                .and_then(|d| d.take(object.len.saturating_add(1)).read_to_end(&mut data))
                .map_err(|_| bad("damaged data"))?;
            data
        }
        _ => return Err(bad("unknown encoding")),
    };
    if data.len() as u64 != object.len {
        return Err(bad("wrong length"));
    }
    if kind.hash(&data) != *hash {
        return Err(bad("content does not match its hash"));
    }
    Ok((kind, data))
}

fn read_dir(dir: &Path) -> Result<Vec<fs::DirEntry>> {
    fs::read_dir(dir)
        .and_then(Iterator::collect)
        .map_err(Error::io(dir))
}

/// Plain BLAKE3 of a file.
pub fn content_hash(content: &[u8]) -> Hash {
    Hash(*blake3::hash(content).as_bytes())
}

/// The blob that `content` is stored as.
pub(crate) fn describe(content: &[u8]) -> Blob {
    blob(
        content,
        chunk::split(content)
            .map(|piece| Kind::Chunk.hash(piece))
            .collect(),
    )
}

fn blob(content: &[u8], chunks: Vec<Hash>) -> Blob {
    let size = content.len() as u64;
    Blob {
        size,
        content: content_hash(content),
        chunks,
        extra: Default::default(),
    }
}

/// Address `content` would have as a blob, without storing it.
pub fn hash_file(content: &[u8]) -> Hash {
    Kind::Blob.hash(&describe(content).encode())
}

/// The pieces that `content` is stored as, in order.
pub fn chunks(content: &[u8]) -> impl Iterator<Item = &[u8]> {
    chunk::split(content)
}
