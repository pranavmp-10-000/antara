//! Content-addressed object storage.
//!
//! An object is either loose, in a file `objects/<2 hex>/<62 hex>` of its own,
//! or in a pack (see `pack.rs`). A loose file has one byte for the type, one
//! for the encoding, the length as `u64` little-endian, then the data. Files
//! appear by rename, so a crash never leaves a partial object.
//!
//! | Encoding | Data |
//! | --- | --- |
//! | 0 | the content |
//! | 1 | zstd |
//! | 2, 3 | like 1 and 0, compressed as well as possible by a `gc` that did not know 4 |
//! | 4 | address of a base, then a zstd frame that continues from the content of the base |
//! | 5 | like 0, where `gc` found no form that is smaller |
//! | 6 | a slice of a group, only in packs |

use std::borrow::Cow;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use crate::archive::{Content, Part, Split};
use crate::gc::Recent;
use crate::object::{Blob, Commit, Kind, Tree};
use crate::pack::{MAX_PACK, Pack, PackWriter, Stored};
use crate::{Error, Hash, Result, archive, chunk, delta, fsutil};

const HEADER: usize = 10;
pub(crate) const RAW: u8 = 0;
pub(crate) const ZSTD: u8 = 1;
pub(crate) const ZSTD_BEST: u8 = 2;
pub(crate) const RAW_BEST: u8 = 3;
pub(crate) const DELTA: u8 = 4;
pub(crate) const RAW_FINAL: u8 = 5;
pub(crate) const SLICE: u8 = 6;
/// Level for new objects: fast.
const LEVEL: i32 = 3;
/// Bases kept in memory: neighbouring chunks often share one.
const BASES: usize = 64 * 1024 * 1024;
/// Records read to get at one object. `gc` needs far fewer; damaged or hostile
/// stores could go on for ever.
const MAX_READS: usize = 1000;

/// A batch at least this large, in objects or bytes, becomes a pack: one file
/// to sync instead of many.
const PACK_OBJECTS: usize = 8;
const PACK_BYTES: usize = 4 * 1024 * 1024;

/// The object store of one repository.
pub struct Store {
    pub(crate) objects: PathBuf,
    pub(crate) packs: PathBuf,
    pub(crate) tmp: PathBuf,
    /// Open packs; `None` until first needed.
    open: RwLock<Option<Packs>>,
    bases: Mutex<Recent>,
}

type Packs = Arc<Vec<Arc<Pack>>>;

/// A stored copy of an object, and the pack it is in.
type Copy = (Stored, Option<Arc<Pack>>);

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
            bases: Mutex::new(Recent::new(BASES)),
        }
    }

    pub(crate) fn path(&self, hash: &Hash) -> PathBuf {
        let hex = hash.to_string();
        self.objects.join(&hex[..2]).join(&hex[2..])
    }

    fn packs(&self) -> Result<Packs> {
        let open = self.open.read().unwrap_or_else(|e| e.into_inner()).clone();
        open.map_or_else(|| self.reload(), Ok)
    }

    pub(crate) fn reload(&self) -> Result<Packs> {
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

    pub(crate) fn pack_files(&self, extension: &str) -> Result<Vec<PathBuf>> {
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
    fn copies(&self, packs: &Packs, hash: &Hash) -> Vec<Result<Copy>> {
        let packed = packs.iter().filter_map(|p| {
            let copy = p.read(hash).transpose()?;
            Some(copy.map(|copy| (copy, Some(p.clone()))))
        });
        let loose = self.read_loose(hash).transpose();
        packed
            .chain(loose.map(|copy| copy.map(|copy| (copy, None))))
            .collect()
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
                .find_map(|(object, _)| Kind::from_byte(object.kind))
        };
        // Like `find`, look again before saying that it is missing.
        kind(self.packs().ok()?).or_else(|| kind(self.reload().ok()?))
    }

    /// Finds and verifies an object; any undamaged copy will do. `gc` moves
    /// objects while others read, so a miss is only final after looking at a
    /// fresh list of packs.
    pub(crate) fn find(&self, hash: &Hash) -> Result<(Stored, Kind, Arc<Vec<u8>>)> {
        self.load(&self.packs()?, hash, &mut Way::default())
            .or_else(|_| self.load(&self.reload()?, hash, &mut Way::default()))
    }

    /// Reads an object and the bases it needs. `way` holds the objects that
    /// need this one.
    fn load(
        &self,
        packs: &Packs,
        hash: &Hash,
        way: &mut Way,
    ) -> Result<(Stored, Kind, Arc<Vec<u8>>)> {
        way.reads += 1;
        // After an interrupted `gc`, two objects can have copies that need
        // each other. Then another copy of one of them is whole.
        if way.reads > MAX_READS || way.above.contains(hash) {
            return Err(Error::Corrupt(format!(
                "object {hash} cannot be put together"
            )));
        }
        let mut first = None;
        for copy in self.copies(packs, hash) {
            let read = copy.and_then(|(copy, pack)| {
                way.above.push(*hash);
                let found = self.unpack(packs, hash, &copy, pack.as_deref(), way);
                way.above.pop();
                found.map(|(kind, content)| (copy, kind, Arc::new(content)))
            });
            match read {
                Ok(found) => return Ok(found),
                Err(e) => first = first.or(Some(e)),
            }
        }
        Err(first.unwrap_or_else(|| Error::NotFound(format!("object {hash} is missing"))))
    }

    /// Content of an object that another one is based on.
    fn base(&self, packs: &Packs, hash: &Hash, way: &mut Way) -> Result<Arc<Vec<u8>>> {
        let recent = || self.bases.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(content) = recent().get(hash) {
            return Ok(content);
        }
        let content = self.load(packs, hash, way)?.2;
        recent().add(*hash, content.clone());
        Ok(content)
    }

    /// Unpacks one copy of an object and verifies it.
    fn unpack(
        &self,
        packs: &Packs,
        hash: &Hash,
        copy: &Stored,
        pack: Option<&Pack>,
        way: &mut Way,
    ) -> Result<(Kind, Vec<u8>)> {
        let bad = |why: &str| Error::Corrupt(format!("object {hash}: {why}"));
        let content = match (copy.encoding, pack) {
            (RAW | RAW_BEST | RAW_FINAL, _) => copy.data.clone(),
            (ZSTD | ZSTD_BEST, _) => {
                delta::decompress(&copy.data, &[], copy.len).map_err(|_| bad("damaged data"))?
            }
            (DELTA, _) => {
                let (base, data) = copy
                    .data
                    .split_first_chunk()
                    .ok_or_else(|| bad("truncated"))?;
                let base = self.base(packs, &Hash(*base), way)?;
                delta::decompress(data, &base, copy.len).map_err(|_| bad("damaged data"))?
            }
            (SLICE, Some(pack)) => {
                let ([offset, start], []) = copy.data.as_chunks::<8>() else {
                    return Err(bad("truncated"));
                };
                let group = self.group(pack, u64::from_le_bytes(*offset))?;
                let start = u64::from_le_bytes(*start);
                let end = start
                    .checked_add(copy.len)
                    .filter(|end| *end <= group.len() as u64);
                let end = end.ok_or_else(|| bad("not inside its group"))?;
                group[start as usize..end as usize].to_vec()
            }
            _ => return Err(bad("unknown encoding")),
        };
        if content.len() as u64 != copy.len {
            return Err(bad("wrong length"));
        }
        let kind = Kind::from_byte(copy.kind).ok_or_else(|| bad("unknown type"))?;
        if kind.hash(&content) != *hash {
            return Err(bad("content does not match its hash"));
        }
        Ok((kind, content))
    }

    /// Content of a group in a pack.
    fn group(&self, pack: &Pack, offset: u64) -> Result<Arc<Vec<u8>>> {
        let gone = || Error::NotFound(format!("{} is gone", pack.path.display()));
        let (hash, len, stored) = pack.group(offset)?.ok_or_else(gone)?;
        // Kept by its place, not by its address: a good copy in another pack
        // says nothing about this one.
        let place = blake3::Hasher::new_derive_key("antara cache v1 group")
            .update(pack.path.as_os_str().as_encoded_bytes())
            .update(&offset.to_le_bytes())
            .finalize();
        let place = Hash(*place.as_bytes());
        let recent = || self.bases.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(content) = recent().get(&place) {
            return Ok(content);
        }
        let bad = || Error::Corrupt(format!("{}: group {hash} is damaged", pack.path.display()));

        let data = pack.group_data(offset, stored)?.ok_or_else(gone)?;
        let content = delta::decompress(&data, &[], len).map_err(|_| bad())?;
        if group_hash(&content) != hash {
            return Err(bad());
        }
        let content = Arc::new(content);
        recent().add(place, content.clone());
        Ok(content)
    }

    /// Whether the copy of an object in this pack is good.
    pub(crate) fn is_good(&self, hash: &Hash, pack: &Pack) -> Result<bool> {
        let Some(copy) = pack.read(hash)? else {
            return Ok(false);
        };
        let mut way = Way {
            above: vec![*hash],
            reads: 0,
        };
        Ok(self
            .unpack(&self.packs()?, hash, &copy, Some(pack), &mut way)
            .is_ok())
    }

    /// What is wrong with the copies of an object, even if another is good.
    pub(crate) fn damage(&self, hash: &Hash) -> Result<Vec<Error>> {
        let packs = self.packs()?;
        let check = |copy: Result<Copy>| {
            let mut way = Way {
                above: vec![*hash],
                reads: 0,
            };
            copy.and_then(|(copy, pack)| {
                self.unpack(&packs, hash, &copy, pack.as_deref(), &mut way)
            })
            .err()
        };
        Ok(self
            .copies(&packs, hash)
            .into_iter()
            .filter_map(check)
            .collect())
    }

    /// Whether a blob and all its chunks are present, with all that they are
    /// based on. Does not verify them.
    pub(crate) fn has_file(&self, hash: &Hash) -> bool {
        let Ok(packs) = self.packs() else {
            return false;
        };
        let mut known = HashSet::new();
        self.blob(hash).is_ok_and(|blob| {
            blob.chunks
                .iter()
                .all(|c| self.has_whole(&packs, c, &mut known, &mut vec![]))
        })
    }

    /// Whether an object and its bases are present. `known` holds those that
    /// are, `above` those that need this one.
    fn has_whole(
        &self,
        packs: &Packs,
        hash: &Hash,
        known: &mut HashSet<Hash>,
        above: &mut Vec<Hash>,
    ) -> bool {
        if known.contains(hash) || self.path(hash).is_file() {
            return true;
        }
        if above.contains(hash) || above.len() > MAX_READS {
            return false;
        }
        above.push(*hash);
        let whole = packs.iter().any(|pack| match pack.base(hash, DELTA) {
            Ok(Some(None)) => true,
            Ok(Some(Some(base))) => self.has_whole(packs, &base, known, above),
            _ => false,
        });
        above.pop();
        if whole {
            known.insert(*hash);
        }
        whole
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
        Ok((kind, Arc::unwrap_or_clone(data)))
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
        self.join(hash, &blob, self.pieces(&blob)?)
    }

    /// Reads a file to look into it. An archive stays in pieces, because
    /// packing its members again takes most of the time.
    pub fn read_content(&self, hash: &Hash) -> Result<Content> {
        let blob = self.blob(hash)?;
        let (bytes, parts) = (self.pieces(&blob)?, blob.parts.clone());
        let content = Content { bytes, parts };
        if !blob.parts.is_empty() && content.archive().is_some() {
            return Ok(content);
        }
        let (bytes, parts) = (self.join(hash, &blob, content.bytes)?, vec![]);
        Ok(Content { bytes, parts })
    }

    /// The content of all chunks.
    fn pieces(&self, blob: &Blob) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        for chunk in &blob.chunks {
            out.extend_from_slice(&self.get(Kind::Chunk, chunk)?);
        }
        Ok(out)
    }

    fn join(&self, hash: &Hash, blob: &Blob, mut out: Vec<u8>) -> Result<Vec<u8>> {
        let bad = || Error::Corrupt(format!("blob {hash}: chunks do not match the file"));
        if !blob.parts.is_empty() {
            out = archive::join(&blob.parts, &out, blob.size).ok_or_else(bad)?;
        }
        if out.len() as u64 != blob.size || content_hash(&out) != blob.content {
            return Err(bad());
        }
        Ok(out)
    }

    pub(crate) fn list_loose(&self) -> Result<Vec<Hash>> {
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

    /// Lists every stored address once, neighbours in a pack together, which is
    /// the quickest order to read them all in.
    pub(crate) fn list_in_place(&self) -> Result<Vec<Hash>> {
        let mut out = self.list_loose()?;
        for pack in self.reload()?.iter() {
            out.extend(pack.in_place());
        }
        let mut seen = HashSet::new();
        out.retain(|hash| seen.insert(*hash));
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
    pub(crate) fn disk_size(&self) -> Result<u64> {
        let loose = self.list_loose()?.iter().map(|h| self.path(h)).collect();
        let files = [loose, self.pack_files("pack")?, self.pack_files("idx")?].concat();
        Ok(files
            .iter()
            .filter_map(|p| p.metadata().ok())
            .map(|m| m.len())
            .sum())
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
            if packs.size() >= MAX_PACK {
                packs.finish()?;
            }
            self.bytes = 0;
        }
        Ok(hash)
    }

    /// Adds a file's content and returns its blob.
    pub fn put_file(&mut self, content: &[u8]) -> Result<Hash> {
        self.put_layout(content, &Layout::of(content))
    }

    /// Like [`Batch::put_file`], but keeps the blob of a version in `known` if
    /// that has the same content. Older versions of Antara stored archives
    /// whole; taking them apart now would look like a change.
    pub(crate) fn put_file_like(&mut self, content: &[u8], known: &[Hash]) -> Result<Hash> {
        let layout = Layout::of(content);
        let whole = Layout::whole(content);
        // Compares addresses, so that this also restores a blob that is lost.
        let was_whole = !layout.parts.is_empty() && known.contains(&whole.hash(content));
        self.put_layout(content, if was_whole { &whole } else { &layout })
    }

    fn put_layout(&mut self, content: &[u8], layout: &Layout) -> Result<Hash> {
        let mut chunks = Vec::new();
        for piece in layout.chunks() {
            chunks.push(self.put(Kind::Chunk, piece)?);
        }
        self.put(Kind::Blob, &layout.blob(content, chunks).encode())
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

pub(crate) fn zstd_error(e: std::io::Error) -> Error {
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

/// The objects on the way to a base, and how many were read so far.
#[derive(Default)]
struct Way {
    above: Vec<Hash>,
    reads: usize,
}

/// Address of a group. A domain of its own keeps it from ever being taken for
/// an object.
pub(crate) fn group_hash(content: &[u8]) -> Hash {
    let mut hasher = blake3::Hasher::new_derive_key("antara pack v1 group");
    Hash(*hasher.update(content).finalize().as_bytes())
}

pub(crate) fn read_dir(dir: &Path) -> Result<Vec<fs::DirEntry>> {
    fs::read_dir(dir)
        .and_then(Iterator::collect)
        .map_err(Error::io(dir))
}

/// Plain BLAKE3 of a file.
pub fn content_hash(content: &[u8]) -> Hash {
    Hash(*blake3::hash(content).as_bytes())
}

/// How the content of a file is stored.
struct Layout<'a> {
    /// How to put an archive together; empty for other files.
    parts: Vec<Part>,
    /// What is cut into chunks, each piece on its own.
    pieces: Vec<Cow<'a, [u8]>>,
}

impl<'a> Layout<'a> {
    fn whole(content: &'a [u8]) -> Layout<'a> {
        Layout {
            parts: vec![],
            pieces: vec![Cow::Borrowed(content)],
        }
    }

    fn of(content: &'a [u8]) -> Layout<'a> {
        match archive::split(content) {
            Some(Split { parts, pieces }) => Layout { parts, pieces },
            None => Layout::whole(content),
        }
    }

    fn chunks(&self) -> impl Iterator<Item = &[u8]> {
        self.pieces.iter().flat_map(|piece| chunk::split(piece))
    }

    fn blob(&self, content: &[u8], chunks: Vec<Hash>) -> Blob {
        Blob {
            size: content.len() as u64,
            content: content_hash(content),
            chunks,
            parts: self.parts.clone(),
            extra: Default::default(),
        }
    }

    fn describe(&self, content: &[u8]) -> Blob {
        self.blob(
            content,
            self.chunks().map(|c| Kind::Chunk.hash(c)).collect(),
        )
    }

    fn hash(&self, content: &[u8]) -> Hash {
        Kind::Blob.hash(&self.describe(content).encode())
    }
}

/// The blob that `content` is stored as.
#[cfg(test)]
pub(crate) fn describe(content: &[u8]) -> Blob {
    Layout::of(content).describe(content)
}

/// Address `content` would have as a blob, without storing it.
pub fn hash_file(content: &[u8]) -> Hash {
    Layout::of(content).hash(content)
}

/// Address and length of each chunk that `content` is stored as.
pub fn chunks(content: &[u8]) -> Vec<(Hash, usize)> {
    let layout = Layout::of(content);
    let chunks = layout.chunks().map(|c| (Kind::Chunk.hash(c), c.len()));
    chunks.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::tests::design;
    use crate::{IndexEntry, Repo, object::Mode};

    /// Archives that an older Antara stored whole must not look changed.
    #[test]
    fn an_archive_that_was_stored_whole_keeps_its_address() {
        let dir = tempfile::tempdir().unwrap();
        Repo::init(dir.path()).unwrap();
        let repo = Repo::discover(dir.path()).unwrap();
        let content = design(1);
        std::fs::write(dir.path().join("a.sc"), &content).unwrap();
        repo.add(&["a.sc".into()], false).unwrap();
        let new = repo.index().unwrap().entries["a.sc"].hash;

        let mut batch = repo.store.batch();
        let old = batch
            .put_layout(&content, &Layout::whole(&content))
            .unwrap();
        batch.finish().unwrap();
        assert_ne!(old, new);
        assert_eq!(repo.store.read_file(&old).unwrap(), content);
        let mut index = repo.index().unwrap();
        let (mode, hash) = (Mode::File, old);
        index.insert("a.sc", IndexEntry { mode, hash });
        let path = dir.path().join(".antara/index");
        index.save(&dir.path().join(".antara/tmp"), &path).unwrap();
        repo.commit("a", 1, "old").unwrap();

        // Saved again with the same bytes, then edited and put back.
        std::fs::write(dir.path().join("a.sc"), &content).unwrap();
        let clean = |repo: &Repo| {
            let status = repo.status().unwrap();
            status.staged.is_empty() && status.unstaged.is_empty()
        };
        assert!(clean(&repo));
        repo.add(&["a.sc".into()], false).unwrap();
        assert!(clean(&repo));
        std::fs::write(dir.path().join("a.sc"), design(2)).unwrap();
        repo.add(&["a.sc".into()], false).unwrap();
        assert!(!clean(&repo));
        std::fs::write(dir.path().join("a.sc"), &content).unwrap();
        repo.add(&["a.sc".into()], false).unwrap();
        assert!(clean(&repo));

        // Both forms in one history are the same file.
        std::fs::write(dir.path().join("a.sc"), design(2)).unwrap();
        repo.add(&["a.sc".into()], false).unwrap();
        repo.commit("a", 2, "edit").unwrap();
        std::fs::write(dir.path().join("a.sc"), &content).unwrap();
        let snapshot = |rev: &str| {
            let commit = repo.resolve(rev).unwrap();
            repo.snapshot_commit(Some(&commit)).unwrap()
        };
        let working = repo.snapshot_working().unwrap();
        assert!(repo.changes(&snapshot("HEAD~1"), &working).is_empty());
        repo.add(&["a.sc".into()], false).unwrap();
        repo.commit("a", 3, "back").unwrap();
        assert_eq!(repo.index().unwrap().entries["a.sc"].hash, new);
        assert!(
            repo.changes(&snapshot("HEAD~2"), &snapshot("HEAD"))
                .is_empty()
        );
        assert_eq!(
            repo.changes(&snapshot("HEAD~1"), &snapshot("HEAD")).len(),
            1
        );
        repo.unstage(&["a.sc".into()], Some(&repo.resolve("HEAD~2").unwrap()))
            .unwrap();

        // Adding it again also restores it.
        std::fs::remove_file(repo.store.path(&old)).ok();
        std::fs::remove_dir_all(dir.path().join(".antara/packs")).unwrap();
        std::fs::create_dir(dir.path().join(".antara/packs")).unwrap();
        let repo = Repo::discover(dir.path()).unwrap();
        assert!(!repo.store.has(&old));
        repo.add(&["a.sc".into()], false).unwrap();
        assert_eq!(repo.store.read_file(&old).unwrap(), content);
    }
}
