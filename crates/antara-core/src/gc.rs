//! Packs all objects as small as possible.
//!
//! Objects are handled from the newest to the oldest. Each one can be stored
//! as its difference from one that was handled before it, so the newest
//! version of a file is whole and quick to read, and no two objects can ever
//! need each other.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use crate::delta::{self, Similar, Sketch};
use crate::object::Kind;
use crate::pack::{MAX_PACK, Pack, PackWriter, Stored};
use crate::store::{DELTA, Gc, RAW_FINAL, SLICE, Store, group_hash, read_dir, zstd_error};
use crate::{Error, Hash, Result};

/// Level for the final form: small. Reading is as fast as at any other level.
const BEST: i32 = 19;
/// Level for finding out which base is the best one.
const TRIAL: i32 = 3;
/// Sizes of packs, in bytes. Only tests use others than the default.
struct Sizes {
    /// `gc` does not touch a finished pack of at least this size.
    settled: u64,
    /// It starts a new one from this size on.
    full: u64,
}

const SIZES: Sizes = Sizes {
    settled: 32 * 1024 * 1024,
    full: MAX_PACK,
};
/// Objects handled at a time; each is at most about 1 MB.
const BATCH: usize = 128;
/// Content kept in memory because it may become a base again.
const KEPT_BYTES: usize = 64 * 1024 * 1024;
/// Longest way from an object over its base, and that one's base, to one that
/// is stored whole. Longer ones save little and make old versions slow.
pub(crate) const MAX_DEPTH: u32 = 16;
/// Objects that are stored whole go into groups of about this many bytes. In
/// larger ones they compress better, but reading one means unpacking its group.
const GROUP: usize = 4 * 1024 * 1024;
/// Similar objects to try as a base, beside those from neighbouring versions.
const CANDIDATES: usize = 3;

/// Versions of an object to look through for one that is stored already.
const MAX_VERSIONS: usize = 100;

/// What `gc` needs to know about the history.
#[derive(Default)]
pub(crate) struct Plan {
    /// Objects from the newest to the oldest.
    pub order: Vec<Hash>,
    /// Objects from the same place in the next older and newer version.
    pub near: HashMap<Hash, Vec<Hash>>,
}

impl Plan {
    /// The nearest versions of an object that `usable` accepts, over as many
    /// versions in between as it takes, within reason.
    fn nearest(&self, hash: &Hash, usable: impl Fn(&Hash) -> Option<Hash>) -> Vec<Hash> {
        let mut seen = HashSet::from([*hash]);
        let mut edge = vec![*hash];
        while !edge.is_empty() && seen.len() < MAX_VERSIONS {
            let next = edge.iter().filter_map(|h| self.near.get(h)).flatten();
            edge = next.filter(|h| seen.insert(**h)).copied().collect();
            let found: Vec<Hash> = edge.iter().filter_map(&usable).collect();
            if !found.is_empty() {
                return found;
            }
        }
        vec![]
    }
}

/// Decoded objects, up to a number of bytes; the oldest go first.
pub(crate) struct Recent {
    content: HashMap<Hash, Arc<Vec<u8>>>,
    order: VecDeque<Hash>,
    bytes: usize,
    limit: usize,
}

impl Recent {
    pub fn new(limit: usize) -> Recent {
        Recent {
            content: HashMap::new(),
            order: VecDeque::new(),
            bytes: 0,
            limit,
        }
    }

    pub fn get(&self, hash: &Hash) -> Option<Arc<Vec<u8>>> {
        self.content.get(hash).cloned()
    }

    pub fn add(&mut self, hash: Hash, content: Arc<Vec<u8>>) {
        self.bytes += content.len();
        if let Some(old) = self.content.insert(hash, content) {
            self.bytes -= old.len();
        } else {
            self.order.push_back(hash);
        }
        while self.bytes > self.limit
            && let Some(first) = self.order.pop_front()
        {
            self.bytes -= self.content.remove(&first).map_or(0, |c| c.len());
        }
    }
}

/// Groups compressed at the same time. Each needs about 70 MB for that.
const GROUPS_AT_ONCE: usize = 4;

fn processors() -> usize {
    std::thread::available_parallelism().map_or(1, usize::from)
}

/// Runs `work` on every item, on all processors, and keeps the order.
fn parallel<T: Sync, R: Send>(
    items: &[T],
    work: impl Fn(&T) -> Result<R> + Sync,
) -> Result<Vec<R>> {
    let threads = processors();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let run = || {
        let mut out = Vec::new();
        loop {
            let n = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let Some(item) = items.get(n) else {
                return Ok(out);
            };
            out.push((n, work(item)?));
        }
    };
    let mut done = std::thread::scope(|scope| {
        let running: Vec<_> = (0..threads.min(items.len()))
            .map(|_| scope.spawn(run))
            .collect();
        let mut done = Vec::with_capacity(items.len());
        for thread in running {
            let failed = |_| Error::Invalid("a gc thread stopped unexpectedly".into());
            done.extend(thread.join().map_err(failed)??);
        }
        Ok::<_, Error>(done)
    })?;
    done.sort_unstable_by_key(|(n, _)| *n);
    Ok(done.into_iter().map(|(_, r)| r).collect())
}

/// An object on its way into a new pack.
struct Loaded {
    hash: Hash,
    kind: Kind,
    content: Arc<Vec<u8>>,
    sketch: Option<Sketch>,
}

/// Objects that have their final form.
#[derive(Default)]
struct Finished {
    /// How far each is from one that is stored whole.
    depth: HashMap<Hash, u32>,
    base: HashMap<Hash, Hash>,
}

impl Finished {
    /// The object itself, or the nearest one below it that can still be a
    /// base; `None` if it is not finished.
    fn usable(&self, mut hash: Hash) -> Option<Hash> {
        while *self.depth.get(&hash)? >= MAX_DEPTH {
            hash = *self.base.get(&hash)?;
        }
        Some(hash)
    }

    fn add(&mut self, hash: Hash, base: Option<Hash>) {
        let depth = base.and_then(|b| self.depth.get(&b)).map_or(0, |d| d + 1);
        self.depth.insert(hash, depth);
        if let Some(base) = base {
            self.base.insert(hash, base);
        }
    }
}

impl Store {
    /// Moves every object that `keep` accepts into new packs and deletes the
    /// rest. The caller holds the repository lock.
    pub(crate) fn gc(&self, plan: &Plan, keep: impl Fn(&Hash) -> bool) -> Result<Gc> {
        self.gc_with(plan, keep, &SIZES)
    }

    fn gc_with(&self, plan: &Plan, keep: impl Fn(&Hash) -> bool, sizes: &Sizes) -> Result<Gc> {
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
        let mut finished = Finished::default();
        let stay = self.settled(&packs, &loose, &keep, sizes.settled, &mut finished)?;
        let mut old = [paths, self.pack_files("idx")?].concat();
        old.retain(|path| !stay.contains(&path.with_extension("pack")));

        let mut kept = self.list()?;
        let all = kept.len();
        kept.retain(|hash| keep(hash));
        gc.kept = kept.len();
        gc.removed = all - kept.len();
        // The planned ones first, each once, then whatever nothing leads to.
        let mut left: HashSet<Hash> = kept.iter().copied().collect();
        left.retain(|hash| !finished.depth.contains_key(hash));
        let order = plan.order.iter().chain(&kept).copied();
        let order: Vec<Hash> = order.filter(|hash| left.remove(hash)).collect();

        let mut writer = PackWriter::new(&self.packs, &self.tmp);
        self.repack(&order, plan, sizes.full, &mut finished, &mut writer)?;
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

    /// Large packs that are as good as they can be stay as they are. Notes
    /// their objects as finished.
    fn settled(
        &self,
        packs: &[Pack],
        loose: &HashSet<Hash>,
        keep: &impl Fn(&Hash) -> bool,
        least: u64,
        finished: &mut Finished,
    ) -> Result<HashSet<PathBuf>> {
        let mut good: Vec<(usize, HashMap<Hash, Option<Hash>>)> = Vec::new();
        let mut taken: HashSet<Hash> = HashSet::new();
        for (n, pack) in packs.iter().enumerate() {
            if pack.size() < least
                || pack.scanned
                || !pack.hashes().all(|h| keep(&h) && !taken.contains(&h))
            {
                continue;
            }
            let Some(bases) = pack.bases(DELTA, &[RAW_FINAL, SLICE])? else {
                continue;
            };
            // Before another copy goes, this one must be good.
            let elsewhere = |hash: &Hash| {
                loose.contains(hash) || packs.iter().enumerate().any(|(m, p)| m != n && p.has(hash))
            };
            let twice: Vec<Hash> = pack.hashes().filter(elsewhere).collect();
            if parallel(&twice, |h| self.is_good(h, pack))?
                .into_iter()
                .all(|fine| fine)
            {
                taken.extend(bases.keys());
                good.push((n, bases));
            }
        }
        // They must not need anything that is about to be packed again: that
        // could in turn come to need them.
        loop {
            let all: HashSet<Hash> = good.iter().flat_map(|(_, b)| b.keys().copied()).collect();
            let before = good.len();
            good.retain(|(_, b)| b.values().flatten().all(|base| all.contains(base)));
            if good.len() == before {
                break;
            }
        }
        let stay = good.iter().map(|(n, _)| packs[*n].path.clone()).collect();
        let bases: HashMap<Hash, Option<Hash>> = good.into_iter().flat_map(|(_, b)| b).collect();
        for hash in bases.keys() {
            // From the object down to one that is finished, then back up.
            let mut chain = vec![*hash];
            while let Some(Some(base)) = chain.last().and_then(|h| bases.get(h))
                && !finished.depth.contains_key(base)
            {
                if chain.len() > bases.len() {
                    return Err(Error::Corrupt(format!("object {hash} needs itself")));
                }
                chain.push(*base);
            }
            for hash in chain.into_iter().rev() {
                if !finished.depth.contains_key(&hash) {
                    finished.add(hash, bases[&hash]);
                }
            }
        }
        Ok(stay)
    }

    /// Reads and verifies objects and writes each in its smallest form.
    fn repack(
        &self,
        order: &[Hash],
        plan: &Plan,
        full: u64,
        finished: &mut Finished,
        writer: &mut PackWriter,
    ) -> Result<()> {
        let mut recent = Recent::new(KEPT_BYTES);
        let mut similar = Similar::new();
        // Apart, because they have nothing in common: text and geometry, data
        // that is compressed already, and lists of hashes.
        let mut groups = [(); 3].map(|()| Groups::default());
        for batch in order.chunks(BATCH) {
            // Verifies each one too: the original is about to be deleted.
            let loaded = parallel(batch, |hash| {
                let (_, kind, content) = self.find(hash)?;
                let sketch = delta::sketch(&content).filter(|_| kind == Kind::Chunk);
                Ok(Loaded {
                    hash: *hash,
                    kind,
                    content,
                    sketch,
                })
            })?;

            // Which objects could be the base of which.
            let mut work: Vec<(&Loaded, Vec<Hash>)> = Vec::new();
            let mut here: HashMap<Hash, Arc<Vec<u8>>> = HashMap::new();
            for object in &loaded {
                let usable = |hash: &Hash| match here.contains_key(hash) {
                    true => Some(*hash),
                    false => finished.usable(*hash),
                };
                let near = plan.nearest(&object.hash, usable);
                let alike = object.sketch.map(|s| similar.find(&s, CANDIDATES));
                let mut bases: Vec<Hash> = Vec::new();
                let alike = alike.iter().flatten().filter_map(usable);
                for hash in near.into_iter().chain(alike) {
                    if object.kind != Kind::Commit && !bases.contains(&hash) {
                        bases.push(hash);
                    }
                }
                work.push((object, bases));
                here.insert(object.hash, object.content.clone());
                if let Some(sketch) = &object.sketch {
                    similar.add(sketch, object.hash);
                }
            }
            let mut wanted: Vec<Hash> = work.iter().flat_map(|(_, b)| b).copied().collect();
            wanted.sort_unstable();
            wanted.dedup();
            wanted.retain(|hash| !here.contains_key(hash));
            let found = parallel(&wanted, |hash| match recent.get(hash) {
                Some(content) => Ok(content),
                None => Ok(self.find(hash)?.2),
            })?;
            for (hash, content) in wanted.into_iter().zip(found) {
                recent.add(hash, content.clone());
                here.insert(hash, content);
            }

            let mut best = parallel(&work, |(object, bases)| smallest(object, bases, &here))?;
            // Only now is it known how far a base in the same batch is from a
            // whole object. Where that is too far, take one that is nearer.
            let mut again: Vec<(usize, Hash)> = Vec::new();
            for (n, ((object, _), form)) in work.iter().zip(&best).enumerate() {
                let mut base = match form {
                    Form::Delta(_, base) => Some(*base),
                    _ => None,
                };
                if let Some(first) = base {
                    let nearer = finished.usable(first);
                    if nearer != Some(first) {
                        again.extend(nearer.map(|nearer| (n, nearer)));
                        base = nearer;
                    }
                }
                finished.add(object.hash, base);
            }
            let redone = parallel(&again, |(n, nearer)| {
                let content = match here.get(nearer).cloned().or_else(|| recent.get(nearer)) {
                    Some(content) => content,
                    None => self.find(nearer)?.2,
                };
                difference(work[*n].0, nearer, &content)
            })?;
            for ((n, nearer), stored) in again.into_iter().zip(redone) {
                best[n] = Form::Delta(stored, nearer);
            }
            for ((object, _), form) in work.into_iter().zip(best) {
                match form {
                    Form::Delta(stored, _) => writer.put(&object.hash, &stored)?,
                    Form::Raw => {
                        let (kind, data) = (object.kind as u8, object.content.to_vec());
                        let len = data.len() as u64;
                        writer.put(
                            &object.hash,
                            &Stored {
                                kind,
                                encoding: RAW_FINAL,
                                len,
                                data,
                            },
                        )?;
                    }
                    Form::Grouped(group) => groups[group as usize].add(object, writer)?,
                }
                recent.add(object.hash, object.content.clone());
            }
            if writer.size() >= full {
                // With its groups, so that no pack needs a later one.
                groups.iter_mut().try_for_each(|g| g.finish(writer))?;
                writer.finish()?;
            }
        }
        groups.iter_mut().try_for_each(|g| g.finish(writer))
    }
}

/// Stores an object as its difference from `base`.
fn difference(object: &Loaded, hash: &Hash, base: &[u8]) -> Result<Stored> {
    let content = &object.content;
    let packed = delta::compress(content, base, BEST).map_err(zstd_error)?;
    let len = content.len() as u64;
    // Nothing else checks this before the original goes.
    if delta::decompress(&packed, base, len).map_err(zstd_error)? != **content {
        return Err(Error::Invalid(format!(
            "zstd did not give object {} back",
            object.hash
        )));
    }
    let data = [&hash.0[..], &packed].concat();
    Ok(Stored {
        kind: object.kind as u8,
        encoding: DELTA,
        len,
        data,
    })
}

/// What a group is made of.
#[derive(Clone, Copy)]
enum Sort {
    /// Text and geometry.
    Plain,
    /// Data that barely compresses, such as images.
    Dense,
    /// Trees and blobs, which mostly hold hashes.
    List,
}

/// How to store an object.
enum Form {
    /// As its difference from a base.
    Delta(Stored, Hash),
    /// In a group with others like it.
    Grouped(Sort),
    /// As it is, because it does not compress.
    Raw,
}

/// Finds the smallest form of an object.
fn smallest(
    object: &Loaded,
    bases: &[Hash],
    contents: &HashMap<Hash, Arc<Vec<u8>>>,
) -> Result<Form> {
    let content = &object.content;
    let mut best: Option<(usize, Hash)> = None;
    for hash in bases {
        let size = delta::compress(content, &contents[hash], TRIAL)
            .map_err(zstd_error)?
            .len();
        if best.is_none_or(|(least, _)| size < least) {
            best = Some((size, *hash));
        }
    }
    let alone = zstd::bulk::compress(content, TRIAL)
        .map_err(zstd_error)?
        .len();
    // Reading a difference takes longer, and a group saves something too, so
    // it has to be worth it.
    if let Some((size, base)) = best
        && size + 32 < alone - alone / 8
    {
        return difference(object, &base, &contents[&base]).map(|delta| Form::Delta(delta, base));
    }
    Ok(match object.kind {
        Kind::Chunk if alone >= content.len() => Form::Raw,
        Kind::Chunk if alone > content.len() - content.len() / 10 => Form::Grouped(Sort::Dense),
        Kind::Chunk => Form::Grouped(Sort::Plain),
        _ => Form::Grouped(Sort::List),
    })
}

/// Objects that are compressed together.
#[derive(Default)]
struct Groups {
    /// The one that takes the next object.
    open: Group,
    /// Those that wait to be compressed, all at the same time.
    full: Vec<Group>,
}

#[derive(Default)]
struct Group {
    content: Vec<u8>,
    slices: Vec<(Hash, Stored)>,
}

impl Groups {
    fn add(&mut self, object: &Loaded, writer: &mut PackWriter) -> Result<()> {
        let start = self.open.content.len() as u64;
        self.open.content.extend_from_slice(&object.content);
        let len = object.content.len() as u64;
        let data = start.to_le_bytes().to_vec();
        self.open.slices.push((
            object.hash,
            Stored {
                kind: object.kind as u8,
                encoding: SLICE,
                len,
                data,
            },
        ));
        if self.open.content.len() >= GROUP {
            self.full.push(std::mem::take(&mut self.open));
        }
        if self.full.len() >= processors().min(GROUPS_AT_ONCE) {
            self.write(writer)
        } else {
            Ok(())
        }
    }

    fn finish(&mut self, writer: &mut PackWriter) -> Result<()> {
        if !self.open.slices.is_empty() {
            self.full.push(std::mem::take(&mut self.open));
        }
        self.write(writer)
    }

    fn write(&mut self, writer: &mut PackWriter) -> Result<()> {
        let full = std::mem::take(&mut self.full);
        let packed = parallel(&full, |group| {
            let content = &group.content;
            let data = delta::compress(content, &[], BEST).map_err(zstd_error)?;
            // Nothing else checks this before the originals go.
            let back = delta::decompress(&data, &[], content.len() as u64);
            if back.map_err(zstd_error)? != *content {
                return Err(Error::Invalid("zstd did not give a group back".into()));
            }
            Ok((group_hash(content), data))
        })?;
        for (group, (hash, data)) in full.into_iter().zip(packed) {
            writer.put_group(&hash, group.content.len() as u64, data, group.slices)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Sandbox {
        store: Store,
        _dir: tempfile::TempDir,
    }

    fn sandbox() -> Sandbox {
        let dir = tempfile::tempdir().unwrap();
        for sub in ["objects", "packs", "tmp"] {
            fs::create_dir(dir.path().join(sub)).unwrap();
        }
        Sandbox {
            store: Store::open(dir.path()),
            _dir: dir,
        }
    }

    /// Text that never repeats.
    fn text(seed: u64) -> Vec<u8> {
        let mut state = seed;
        let line = |_| {
            state = state
                .wrapping_mul(0x5851_f42d_4c95_7f2d)
                .wrapping_add(0x1405_7b7e_f767_814f);
            format!("(at {} {})\n", state >> 44, state >> 20 & 0xf_ffff)
        };
        (0..2000).map(line).collect::<String>().into_bytes()
    }

    fn versions(count: usize) -> Vec<Vec<u8>> {
        let mut content = text(1);
        let edit = |n| {
            content.splice(n * 100..n * 100 + 4, *b"edit");
            content.clone()
        };
        (0..count).map(edit).collect()
    }

    fn whole(content: &[u8]) -> Stored {
        let (kind, len) = (Kind::Chunk as u8, content.len() as u64);
        Stored {
            kind,
            encoding: RAW_FINAL,
            len,
            data: content.to_vec(),
        }
    }

    fn based_on(content: &[u8], base: &[u8]) -> Stored {
        let delta = delta::compress(content, base, 3).unwrap();
        let data = [&Kind::Chunk.hash(base).0[..], &delta].concat();
        Stored {
            encoding: DELTA,
            data,
            ..whole(content)
        }
    }

    fn pack(store: &Store, objects: Vec<(&[u8], Stored)>) {
        let mut writer = PackWriter::new(&store.packs, &store.tmp);
        for (content, stored) in objects {
            writer.put(&Kind::Chunk.hash(content), &stored).unwrap();
        }
        writer.finish().unwrap();
        store.reload().unwrap();
    }

    #[test]
    fn versions_become_differences_with_a_bounded_depth() {
        let s = sandbox();
        let all = versions(60);
        let mut plan = Plan::default();
        for (n, content) in all.iter().enumerate() {
            let hash = s.store.put(Kind::Chunk, content).unwrap();
            plan.order.insert(0, hash);
            if n > 0 {
                let before = Kind::Chunk.hash(&all[n - 1]);
                plan.near.entry(hash).or_default().push(before);
                plan.near.entry(before).or_default().push(hash);
            }
            if n % 7 == 6 {
                s.store.gc(&plan, |_| true).unwrap();
            }
        }
        let gc = s.store.gc(&plan, |_| true).unwrap();
        assert!(gc.after < 3 * all[0].len() as u64 / 4, "{}", gc.after);

        let path = s.store.pack_files("pack").unwrap().remove(0);
        let bases = Pack::open(&path)
            .unwrap()
            .bases(DELTA, &[RAW_FINAL, SLICE])
            .unwrap()
            .unwrap();
        let depth = |hash: Hash| std::iter::successors(Some(hash), |h| bases[h]).count() - 1;
        let deepest = bases.keys().map(|h| depth(*h)).max().unwrap();
        assert!((2..=MAX_DEPTH as usize).contains(&deepest), "{deepest}");
        assert_eq!(depth(plan.order[0]), 0, "the newest version is whole");
        for content in &all {
            let read = s
                .store
                .get(Kind::Chunk, &Kind::Chunk.hash(content))
                .unwrap();
            assert_eq!(&read, content);
        }
    }

    /// Without any history, the sketches have to find what is alike.
    #[test]
    fn similar_objects_are_found_without_a_plan() {
        let s = sandbox();
        for content in versions(20) {
            s.store.put(Kind::Chunk, &content).unwrap();
        }
        let gc = s.store.gc(&Plan::default(), |_| true).unwrap();
        assert!(gc.after < gc.before / 8, "{} of {}", gc.after, gc.before);
    }

    /// Two runs of `gc`, the second of them interrupted, can leave this.
    #[test]
    fn copies_that_need_each_other() {
        let all = versions(2);
        let (a, b) = (&all[0][..], &all[1][..]);
        let s = sandbox();
        pack(&s.store, vec![(a, based_on(a, b)), (b, whole(b))]);
        pack(&s.store, vec![(b, based_on(b, a)), (a, whole(a))]);
        for content in [a, b] {
            assert_eq!(
                s.store
                    .get(Kind::Chunk, &Kind::Chunk.hash(content))
                    .unwrap(),
                content
            );
            assert!(
                s.store
                    .damage(&Kind::Chunk.hash(content))
                    .unwrap()
                    .is_empty()
            );
        }
        s.store.gc(&Plan::default(), |_| true).unwrap();
        for content in [a, b] {
            assert_eq!(
                s.store
                    .get(Kind::Chunk, &Kind::Chunk.hash(content))
                    .unwrap(),
                content
            );
        }
    }

    #[test]
    fn circles_and_missing_bases_are_errors() {
        let all = versions(3);
        let (a, b, c) = (&all[0][..], &all[1][..], &all[2][..]);
        let s = sandbox();
        pack(
            &s.store,
            vec![
                (a, based_on(a, b)),
                (b, based_on(b, a)),
                (c, based_on(c, c)),
            ],
        );
        for content in [a, b, c] {
            let hash = Kind::Chunk.hash(content);
            assert!(s.store.get(Kind::Chunk, &hash).is_err());
            assert!(!s.store.damage(&hash).unwrap().is_empty());
        }
        assert!(s.store.gc(&Plan::default(), |_| true).is_err());
        let s = sandbox();
        pack(&s.store, vec![(a, based_on(a, b))]);
        let error = s
            .store
            .get(Kind::Chunk, &Kind::Chunk.hash(a))
            .unwrap_err()
            .to_string();
        assert!(error.contains(&Kind::Chunk.hash(b).to_string()), "{error}");
    }

    /// The packs of one `gc` only need earlier ones, so all but the last stay.
    #[test]
    fn several_packs_settle() {
        let s = sandbox();
        for n in 0..12 {
            for mut content in [text(n), text(100 + n)] {
                s.store.put(Kind::Chunk, &content).unwrap();
                for edit in 0..15 {
                    content.splice(edit * 50..edit * 50 + 3, *b"new");
                    s.store.put(Kind::Chunk, &content).unwrap();
                }
            }
        }
        let sizes = Sizes {
            settled: 5_000,
            full: 5_000,
        };
        s.store.gc_with(&Plan::default(), |_| true, &sizes).unwrap();
        let first = s.store.pack_files("pack").unwrap();
        assert!(first.len() >= 3, "{}", first.len());
        // In the order in which they were written.
        let mut written = first.clone();
        written.sort_by_key(|p| fs::metadata(p).unwrap().modified().unwrap());
        let mut before: HashSet<Hash> = HashSet::new();
        for path in &written {
            let pack = Pack::open(path).unwrap();
            let bases = pack.bases(DELTA, &[RAW_FINAL, SLICE]).unwrap().unwrap();
            before.extend(bases.keys());
            assert!(
                bases.values().flatten().all(|base| before.contains(base)),
                "needs a later one"
            );
        }
        let new = s.store.put(Kind::Chunk, &text(999)).unwrap();
        s.store.gc_with(&Plan::default(), |_| true, &sizes).unwrap();
        let second = s.store.pack_files("pack").unwrap();
        let stayed = first.iter().filter(|p| second.contains(p)).count();
        assert!(stayed >= first.len() - 1, "{stayed} of {}", first.len());
        assert_eq!(s.store.get(Kind::Chunk, &new).unwrap(), text(999));
        for hash in s.store.list().unwrap() {
            assert!(s.store.damage(&hash).unwrap().is_empty());
        }
    }

    /// Repositories from before chunking have files as a single chunk.
    #[test]
    fn an_object_larger_than_any_group() {
        let s = sandbox();
        let content = b"(line of a design file that repeats)\n".repeat(2_000_000);
        let hash = s.store.put(Kind::Chunk, &content).unwrap();
        s.store.gc(&Plan::default(), |_| true).unwrap();
        let store = Store::open(s._dir.path());
        assert!(store.get(Kind::Chunk, &hash).unwrap() == content);
    }

    /// The same group in two packs, damaged in one of them.
    #[test]
    fn a_good_copy_does_not_vouch_for_another() {
        let s = sandbox();
        let content = text(1);
        let hash = s.store.put(Kind::Chunk, &content).unwrap();
        s.store.gc(&Plan::default(), |_| true).unwrap();
        let good = s.store.pack_files("pack").unwrap().remove(0);
        let mut bytes = fs::read(&good).unwrap();
        bytes[200] ^= 1;
        // Read last, so that the good one is in memory by then.
        let bad = good.with_file_name("zz.pack");
        fs::write(&bad, bytes).unwrap();
        fs::copy(good.with_extension("idx"), bad.with_extension("idx")).unwrap();
        s.store.reload().unwrap();
        assert_eq!(s.store.get(Kind::Chunk, &hash).unwrap(), content);
        assert_eq!(s.store.damage(&hash).unwrap().len(), 1);
        assert!(!s.store.is_good(&hash, &Pack::open(&bad).unwrap()).unwrap());
        s.store
            .gc_with(
                &Plan::default(),
                |_| true,
                &Sizes {
                    settled: 1,
                    full: MAX_PACK,
                },
            )
            .unwrap();
        assert!(!bad.exists());
        let store = Store::open(s._dir.path());
        assert_eq!(store.get(Kind::Chunk, &hash).unwrap(), content);
    }

    #[test]
    fn a_file_without_its_base_is_not_complete() {
        let all = versions(2);
        let (a, b) = (&all[0][..], &all[1][..]);
        let s = sandbox();
        let mut batch = s.store.batch();
        let blob = batch.put_file(a).unwrap();
        batch.finish().unwrap();
        assert!(s.store.has_file(&blob));
        for chunk in s.store.blob(&blob).unwrap().chunks {
            fs::remove_file(s.store.path(&chunk)).unwrap();
        }
        assert!(!s.store.has_file(&blob));
        assert_eq!(
            crate::store::chunks(a).count(),
            1,
            "one chunk, so that the next line fits"
        );
        pack(&s.store, vec![(a, based_on(a, b))]);
        assert!(s.store.has(&Kind::Chunk.hash(a)) && !s.store.has_file(&blob));
        pack(&s.store, vec![(b, whole(b))]);
        assert!(s.store.has_file(&blob));
    }

    #[test]
    fn offsets_past_the_end_are_errors() {
        let all = versions(1);
        let s = sandbox();
        pack(&s.store, vec![(&all[0], whole(&all[0]))]);
        let path = s.store.pack_files("pack").unwrap().remove(0);
        let mut index = fs::read(path.with_extension("idx")).unwrap();
        index.truncate(index.len() - 32);
        let at = index.len() - 16;
        index[at..at + 8].copy_from_slice(&(u64::MAX - 10).to_le_bytes());
        let sum = *blake3::hash(&index).as_bytes();
        fs::write(path.with_extension("idx"), [&index[..], &sum].concat()).unwrap();
        s.store.reload().unwrap();
        assert!(
            Pack::open(&path)
                .unwrap()
                .bases(DELTA, &[RAW_FINAL])
                .is_err()
        );
        assert!(
            s.store
                .get(Kind::Chunk, &Kind::Chunk.hash(&all[0]))
                .is_err()
        );
    }

    /// Every bit of a pack matters, or changes nothing.
    #[test]
    fn damage_is_never_returned_as_content() {
        let s = sandbox();
        let all = versions(12);
        for content in &all {
            s.store.put(Kind::Chunk, content).unwrap();
        }
        s.store.gc(&Plan::default(), |_| true).unwrap();
        let path = s.store.pack_files("pack").unwrap().remove(0);
        let good = fs::read(&path).unwrap();
        for n in 0..300 {
            let mut bad = good.clone();
            bad[8 + n * (good.len() - 8) / 300] ^= 1 << (n % 8);
            fs::write(&path, bad).unwrap();
            // Without what an earlier round kept in memory.
            let store = Store::open(s._dir.path());
            for content in &all {
                if let Ok(read) = store.get(Kind::Chunk, &Kind::Chunk.hash(content)) {
                    assert_eq!(&read, content);
                }
            }
        }
    }
}
