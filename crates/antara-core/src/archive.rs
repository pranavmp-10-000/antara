//! Takes ZIP archives apart, so that each member is stored on its own.
//!
//! An edit changes a few members of an archive, but the compressed form of a
//! member changes from the first edited byte to its end. Members are therefore
//! stored unpacked, and packed again when the file is read. That only works if
//! the same encoder gives the same bytes, so a member is only unpacked if it
//! does; the others are stored as they are.
//!
//! The result is the content of the members, one after the other, and then
//! the *frame*: everything between them, such as headers and the directory.
//! A list of [`Part`]s says how to put the file together again.

use std::borrow::Cow;
use std::collections::HashMap;

use zlib_rs::{Deflate, DeflateFlush, Inflate, InflateFlush, Status};

/// Members that take less space than this stay in the frame: an object of
/// their own would cost more than it saves.
const MIN: usize = 512;
/// Most bytes that the members of one archive may unpack to. Archives that
/// would exceed it are stored whole.
const MAX: usize = 1 << 30;
/// Deflate cannot pack better than this.
const MAX_RATIO: usize = 1032;

/// The member is stored as it is in the archive.
const AS_IS: u64 = 0;
/// Levels to try, the likeliest first. The first that fits is recorded, so the
/// order is part of the stored format.
const LEVELS: [u64; 9] = [6, 1, 9, 2, 3, 4, 5, 7, 8];
/// The encoder gets its input and gives its output in pieces of these sizes.
/// Where blocks end can depend on them, so they are part of the format too.
const INPUT: usize = 1 << 20;
const OUTPUT: usize = 32 * 1024;

/// How to restore one member and what is before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Part {
    /// Bytes of the frame before the member.
    pub before: u64,
    /// Length of the stored content of the member.
    pub size: u64,
    /// 0 if the member is stored as it is in the archive; 1 to 9 if it has to
    /// be deflated at this level by zlib-rs 0.6.8. Other encoders, and other
    /// versions with other output, need numbers of their own.
    pub encoding: u64,
}

/// An archive that was taken apart.
pub(crate) struct Split<'a> {
    pub parts: Vec<Part>,
    /// The members, then the frame.
    pub pieces: Vec<Cow<'a, [u8]>>,
}

/// Where the data of a member is.
struct Member {
    start: usize,
    end: usize,
    method: usize,
    size: usize,
    crc: usize,
    name: String,
}

fn u16_at(bytes: &[u8], at: usize) -> Option<usize> {
    let raw = bytes.get(at..)?.first_chunk()?;
    Some(u16::from_le_bytes(*raw).into())
}

fn u32_at(bytes: &[u8], at: usize) -> Option<usize> {
    let raw = bytes.get(at..)?.first_chunk()?;
    usize::try_from(u32::from_le_bytes(*raw)).ok()
}

/// What the directory says about a member.
struct Entry {
    header: usize,
    packed: usize,
    method: usize,
    size: usize,
    crc: usize,
    name: String,
}

/// Reads the directory at the end of an archive, or of its frame. In a frame
/// it is not where the archive says, because the members before it are gone.
///
/// Also returns by how many bytes the directory is off its place, and where it
/// is.
fn directory(bytes: &[u8], is_frame: bool) -> Option<(Vec<Entry>, usize, usize)> {
    const END: usize = 22;
    let last = bytes.len().checked_sub(END)?;
    let end = (last.saturating_sub(0xffff)..=last).rev().find(|at| {
        bytes[*at..].starts_with(b"PK\x05\x06")
            && u16_at(bytes, at + 20) == Some(bytes.len() - at - END)
    })?;
    let count = u16_at(bytes, end + 10)?;
    let place = u32_at(bytes, end + 16)?;
    let mut at = match is_frame {
        true => end.checked_sub(u32_at(bytes, end + 12)?)?,
        false => place,
    };
    let off = place.checked_sub(at)?;
    let found = at;
    let mut out = Vec::new();
    for _ in 0..count {
        if !bytes.get(at..)?.starts_with(b"PK\x01\x02") {
            return None;
        }
        let name_end = at + 46 + u16_at(bytes, at + 28)?;
        out.push(Entry {
            header: u32_at(bytes, at + 42)?,
            packed: u32_at(bytes, at + 20)?,
            method: u16_at(bytes, at + 10)?,
            size: u32_at(bytes, at + 24)?,
            crc: u32_at(bytes, at + 16)?,
            name: String::from_utf8_lossy(bytes.get(at + 46..name_end)?).into_owned(),
        });
        at = name_end + u16_at(bytes, at + 30)? + u16_at(bytes, at + 32)?;
    }
    Some((out, off, found))
}

/// Where the data of a member starts, if its header is at `header`.
fn data_start(bytes: &[u8], header: usize) -> Option<usize> {
    if !bytes.get(header..)?.starts_with(b"PK\x03\x04") {
        return None;
    }
    Some(header + 30 + u16_at(bytes, header + 26)? + u16_at(bytes, header + 28)?)
}

/// Finds the members through the directory at the end, in the order of their
/// data. For storage, whatever this gets wrong ends up in the frame, or in a
/// part that is stored as it is; it cannot change the restored file.
fn members(content: &[u8]) -> Option<Vec<Member>> {
    if !content.starts_with(b"PK\x03\x04") {
        return None;
    }
    let member = |entry: Entry| {
        let start = data_start(content, entry.header)?;
        let end = start.checked_add(entry.packed)?;
        (end <= content.len()).then_some(Member {
            start,
            end,
            method: entry.method,
            size: entry.size,
            crc: entry.crc,
            name: entry.name,
        })
    };
    let entries = directory(content, false)?.0.into_iter();
    let mut out: Vec<Member> = entries.map(member).collect::<Option<_>>()?;
    out.sort_by_key(|m| (m.start, m.end));
    Some(out)
}

/// The same for an archive that was taken apart, without putting it together.
fn stored_members(parts: &[Part], stored: &[u8]) -> Option<Vec<Member>> {
    let sum = |n: usize, p: &Part| n.checked_add(usize::try_from(p.size).ok()?);
    let frame_at = parts.iter().try_fold(0, sum)?;
    let frame = stored.get(frame_at..)?;
    let (mut entries, off, place) = directory(frame, true)?;
    entries.sort_by_key(|e| e.header);
    let mut parts = parts.iter().peekable();
    // Bytes of the archive that are not in the frame, the place in the frame
    // where the last part was, and the content of the next one.
    let (mut gone, mut last, mut next) = (0, 0, 0);
    // Where the last part ends in the archive.
    let mut busy = 0;
    let mut out = Vec::new();
    for entry in entries {
        // A hostile archive can have members inside others.
        if entry.header < busy {
            return None;
        }
        let start = data_start(frame, entry.header - gone)?;
        let part = parts.next_if(|p| {
            entry.packed >= MIN && usize::try_from(p.before).is_ok_and(|n| last + n == start)
        });
        let (start, end, method) = match part {
            Some(part) => {
                gone += entry.packed;
                busy = start + gone;
                last = start;
                let start = next;
                next += part.size as usize;
                let as_is = part.encoding == AS_IS;
                (start, next, if as_is { entry.method } else { 0 })
            }
            None => {
                let end = start.checked_add(entry.packed)?;
                let next = parts.peek().map(|p| usize::try_from(p.before));
                if next.is_some_and(|n| n.is_ok_and(|n| end > last + n)) {
                    return None;
                }
                (frame_at + start, frame_at + end, entry.method)
            }
        };
        if end > stored.len() {
            return None;
        }
        out.push(Member {
            start,
            end,
            method,
            size: entry.size,
            crc: entry.crc,
            name: entry.name,
        });
    }
    // Otherwise it is another directory than the one the archive names. If a
    // part were behind it, the end of the frame would not be that of the file,
    // and another directory could look like the last one.
    (parts.next().is_none() && off == gone && last <= place).then_some(out)
}

/// The content of a file; an archive can still be in pieces.
pub struct Content {
    /// The file, or the content of all pieces.
    pub(crate) bytes: Vec<u8>,
    pub(crate) parts: Vec<Part>,
}

impl Content {
    /// The archive in the file; `None` if it is something else.
    pub fn archive(&self) -> Option<Archive<'_>> {
        if self.parts.is_empty() {
            return Archive::open(&self.bytes);
        }
        Some(Archive::new(
            &self.bytes,
            stored_members(&self.parts, &self.bytes)?,
        ))
    }

    /// The bytes of a file that is not an archive, or was not taken apart.
    pub fn whole(&self) -> Option<&[u8]> {
        self.parts.is_empty().then_some(&self.bytes)
    }
}

/// An archive to read members from.
pub struct Archive<'a> {
    content: &'a [u8],
    members: Vec<Member>,
    /// Place of each member; `None` for names that are there twice.
    names: HashMap<String, Option<usize>>,
}

impl<'a> Archive<'a> {
    /// Opens a ZIP archive; `None` if the content is not one, or a kind that
    /// design tools do not write, such as ZIP64.
    pub fn open(content: &'a [u8]) -> Option<Archive<'a>> {
        Some(Archive::new(content, members(content)?))
    }

    fn new(content: &'a [u8], members: Vec<Member>) -> Archive<'a> {
        let mut names = HashMap::new();
        for (n, member) in members.iter().enumerate() {
            let entry = names.entry(member.name.clone());
            entry.and_modify(|e| *e = None).or_insert(Some(n));
        }
        Archive {
            content,
            members,
            names,
        }
    }

    /// Names of the members, in the order of their data.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.members.iter().map(|m| m.name.as_str())
    }

    /// Unpacks the only member with this name; `None` if there is not exactly
    /// one, or if it is damaged or larger than `limit`.
    pub fn read(&self, name: &str, limit: usize) -> Option<Vec<u8>> {
        let member = &self.members[(*self.names.get(name)?)?];
        let packed = &self.content[member.start..member.end];
        let content = match member.method {
            0 if packed.len() == member.size && member.size <= limit => packed.to_vec(),
            8 => inflate(packed, member.size, limit)?,
            _ => return None,
        };
        (zlib_rs::crc32::crc32(0, &content) as usize == member.crc).then_some(content)
    }
}

/// Takes an archive apart; `None` if there is nothing to gain or the content
/// is not an archive.
pub(crate) fn split(content: &[u8]) -> Option<Split<'_>> {
    let mut parts = Vec::new();
    let mut pieces = Vec::new();
    let mut frame = Vec::new();
    let (mut done, mut total) = (0, 0);
    for member in members(content)? {
        if member.start < done || member.end - member.start < MIN {
            continue;
        }
        let packed = &content[member.start..member.end];
        let unpacked = (member.method == 8).then(|| {
            let raw = inflate(packed, member.size, MAX.checked_sub(total)?)?;
            let level = LEVELS.into_iter().find(|l| is_deflated(&raw, *l, packed))?;
            Some((level, Cow::Owned(raw)))
        });
        let (encoding, piece) = unpacked.flatten().unwrap_or((AS_IS, Cow::Borrowed(packed)));
        total += piece.len();
        parts.push(Part {
            before: (member.start - done) as u64,
            size: piece.len() as u64,
            encoding,
        });
        pieces.push(piece);
        frame.extend_from_slice(&content[done..member.start]);
        done = member.end;
    }
    if parts.is_empty() || total > MAX.max(content.len()) {
        return None;
    }
    frame.extend_from_slice(&content[done..]);
    pieces.push(Cow::Owned(frame));
    Some(Split { parts, pieces })
}

/// Puts a file together from its parts and the content of all pieces; `None`
/// if they do not belong together. The caller verifies the result.
pub(crate) fn join(parts: &[Part], stored: &[u8], size: u64) -> Option<Vec<u8>> {
    let limit = usize::try_from(size).ok()?;
    let sum = |n: usize, p: &Part| n.checked_add(usize::try_from(p.size).ok()?);
    let (mut members, mut frame) = stored.split_at_checked(parts.iter().try_fold(0, sum)?)?;
    let mut out = Vec::new();
    for part in parts {
        let (before, rest) = frame.split_at_checked(usize::try_from(part.before).ok()?)?;
        let (member, others) = members.split_at_checked(part.size as usize)?;
        (frame, members) = (rest, others);
        out.extend_from_slice(before);
        match part.encoding {
            AS_IS => out.extend_from_slice(member),
            level => {
                let fits = |piece: &[u8]| {
                    out.extend_from_slice(piece);
                    out.len() <= limit
                };
                deflate(member, level, fits)?.then_some(())?;
            }
        }
        if out.len() > limit {
            return None;
        }
    }
    out.extend_from_slice(frame);
    Some(out)
}

/// Unpacks a member that says it has `size` bytes.
fn inflate(packed: &[u8], size: usize, limit: usize) -> Option<Vec<u8>> {
    if size > limit || size / MAX_RATIO > packed.len() {
        return None;
    }
    let mut state = Inflate::new(false, 15);
    // One more, to see that nothing follows.
    let mut out = vec![0; size + 1];
    loop {
        let (read, written) = (state.total_in() as usize, state.total_out() as usize);
        let status = state.decompress(
            packed.get(read..)?,
            out.get_mut(written..)?,
            InflateFlush::NoFlush,
        );
        match status.ok()? {
            Status::StreamEnd => break,
            _ if (state.total_in() as usize, state.total_out() as usize) == (read, written) => {
                return None;
            }
            _ => {}
        }
    }
    out.truncate(size);
    (state.total_out() as usize == size).then_some(out)
}

/// Whether deflating `raw` gives exactly `packed`. Stops at the first
/// difference.
fn is_deflated(raw: &[u8], level: u64, packed: &[u8]) -> bool {
    let mut rest = packed;
    let same = deflate(raw, level, |piece| match rest.strip_prefix(piece) {
        Some(tail) => {
            rest = tail;
            true
        }
        None => false,
    });
    same == Some(true) && rest.is_empty()
}

/// Deflates `raw` and hands the result to `sink` piece by piece. Returns
/// whether `sink` took them all; `None` if the encoder is unknown or fails.
fn deflate(raw: &[u8], level: u64, mut sink: impl FnMut(&[u8]) -> bool) -> Option<bool> {
    let level = i32::try_from(level).ok().filter(|l| (1..=9).contains(l))?;
    let mut state = Deflate::new(level, false, 15);
    let mut buffer = vec![0; OUTPUT];
    let mut step = |state: &mut Deflate, input: &[u8], flush| {
        let (read, written) = (state.total_in(), state.total_out());
        let status = state.compress(input, &mut buffer, flush).ok()?;
        let read = (state.total_in() - read) as usize;
        let written = (state.total_out() - written) as usize;
        let taken = sink(&buffer[..written]);
        Some((read, written, status, taken))
    };
    for mut piece in raw.chunks(INPUT) {
        while !piece.is_empty() {
            let (read, written, _, taken) = step(&mut state, piece, DeflateFlush::NoFlush)?;
            if !taken {
                return Some(false);
            }
            if read == 0 && written == 0 {
                return None;
            }
            piece = &piece[read..];
        }
    }
    loop {
        let (_, written, status, taken) = step(&mut state, &[], DeflateFlush::Finish)?;
        if !taken {
            return Some(false);
        }
        match status {
            Status::StreamEnd => return Some(true),
            _ if written == 0 => return None,
            _ => {}
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::store::describe;

    /// Text that compresses, with some of it changed by `seed`.
    fn text(lines: usize, seed: usize) -> Vec<u8> {
        let line = |n: usize| {
            format!(
                "line {n} has {} and {seed}\n",
                n.wrapping_mul(2_654_435_761)
            )
        };
        (0..lines).map(line).collect::<String>().into_bytes()
    }

    fn packed(raw: &[u8], level: u64) -> Vec<u8> {
        let mut out = Vec::new();
        let done = deflate(raw, level, |piece| {
            out.extend_from_slice(piece);
            true
        });
        assert_eq!(done, Some(true));
        out
    }

    /// An archive of members with name, content, method and packed bytes.
    pub(crate) fn zip(members: &[(&str, &[u8], u16, Vec<u8>)]) -> Vec<u8> {
        let (mut out, mut directory) = (Vec::new(), Vec::new());
        for (name, raw, method, packed) in members {
            let at = out.len() as u32;
            let mut common = vec![20, 0, 0, 0];
            common.extend(method.to_le_bytes());
            common.extend([0, 0, 33, 0]);
            common.extend(zlib_rs::crc32::crc32(0, raw).to_le_bytes());
            common.extend((packed.len() as u32).to_le_bytes());
            common.extend((raw.len() as u32).to_le_bytes());
            common.extend((name.len() as u16).to_le_bytes());
            common.extend([0, 0]);
            out.extend(b"PK\x03\x04");
            out.extend(&common);
            out.extend(name.as_bytes());
            out.extend(packed);
            directory.extend(b"PK\x01\x02\x14\x00");
            directory.extend(&common);
            directory.extend([0; 10]);
            directory.extend(at.to_le_bytes());
            directory.extend(name.as_bytes());
        }
        let (at, count) = (out.len() as u32, members.len() as u16);
        out.extend(&directory);
        out.extend(b"PK\x05\x06\0\0\0\0");
        out.extend([count.to_le_bytes(), count.to_le_bytes()].concat());
        out.extend((directory.len() as u32).to_le_bytes());
        out.extend(at.to_le_bytes());
        out.extend([0, 0]);
        out
    }

    /// Like a design: a deflated document, a cache at another level, and a
    /// picture that is stored.
    pub(crate) fn design(seed: usize) -> Vec<u8> {
        design_of(3000, seed)
    }

    fn design_of(lines: usize, seed: usize) -> Vec<u8> {
        let (document, cache) = (text(lines, seed), text(3 * lines, 0));
        let picture: Vec<u8> = blake3::hash(b"picture").as_bytes().repeat(40);
        zip(&[
            ("document.json", &document, 8, packed(&document, 1)),
            ("container.json", b"{}", 0, b"{}".to_vec()),
            ("cache/bodies.bin", &cache, 8, packed(&cache, 6)),
            ("cache/thumbnail.png", &picture, 0, picture.clone()),
        ])
    }

    /// Everything that can be read from an archive.
    fn all(archive: Option<Archive>) -> Option<Vec<(String, Option<Vec<u8>>)>> {
        let archive = archive?;
        let read = |name: &str| (name.to_owned(), archive.read(name, 1 << 20));
        Some(archive.names().map(read).collect())
    }

    fn restore(content: &[u8]) -> Option<Vec<u8>> {
        let split = split(content)?;
        let stored = split.pieces.concat();
        // In pieces, it either reads the same, or not at all.
        let pieces = Content {
            bytes: stored.clone(),
            parts: split.parts.clone(),
        };
        if let Some(found) = all(pieces.archive()) {
            assert_eq!(Some(found), all(Archive::open(content)));
        }
        Some(join(&split.parts, &stored, content.len() as u64).unwrap())
    }

    /// If this fails, archives that are stored already cannot be restored any
    /// more. Do not update the values to make it pass: give the new encoder
    /// its own numbers, and keep the old one.
    #[test]
    fn golden_encoder() {
        let raw = [text(20_000, 1), vec![0; 300_000], text(20_000, 2)].concat();
        let all: Vec<u8> = (1..=9).flat_map(|level| packed(&raw, level)).collect();
        assert_eq!(all.len(), GOLDEN_LEN);
        assert_eq!(blake3::hash(&all).to_string(), GOLDEN_ENCODER);
    }

    /// If this fails, archives are stored in another way, and the same file
    /// gets another address.
    #[test]
    fn golden_archive() {
        let blob = describe(&design(1));
        let encodings: Vec<u64> = blob.parts.iter().map(|p| p.encoding).collect();
        assert_eq!(encodings, [1, 6, 0]);
        let hash = crate::object::Kind::Blob.hash(&blob.encode());
        assert_eq!(hash.to_string(), GOLDEN_ARCHIVE);
        let back = crate::object::Blob::decode(&blob.encode()).unwrap();
        assert_eq!(back, blob);
    }

    const GOLDEN_LEN: usize = 3_837_797;
    const GOLDEN_ENCODER: &str = "668aee8d4b4e902cb3787db8043c48cfe01c054bf9165bacde9448777572630c";
    const GOLDEN_ARCHIVE: &str = "ef6641e896c7e5a28ef3ca2e76cf7d9a99296ee8d2936baf32d7422f1fe3cca7";

    #[test]
    fn an_edit_of_one_member_keeps_the_others() {
        let (a, b) = (design(1), design(2));
        assert_eq!(restore(&a).unwrap(), a);
        let split = split(&a).unwrap();
        let (bytes, parts) = (split.pieces.concat(), split.parts);
        let pieces = Content { bytes, parts };
        assert_eq!(all(pieces.archive()).unwrap().len(), 4);
        let (a, b) = (describe(&a), describe(&b));
        let kept = b.chunks.iter().filter(|c| a.chunks.contains(c)).count();
        // The cache and the picture; not the document and the frame.
        assert!(kept >= b.chunks.len() - 4, "{kept} of {}", b.chunks.len());
    }

    #[test]
    fn members_from_other_encoders_are_kept_as_they_are() {
        let raw = text(3000, 1);
        // Two streams that no level gives: cut into blocks elsewhere.
        let mut state = Deflate::new(6, false, 15);
        let mut foreign = vec![0; raw.len()];
        state
            .compress(&raw[..5000], &mut foreign, DeflateFlush::FullFlush)
            .unwrap();
        let at = state.total_out() as usize;
        state
            .compress(&raw[5000..], &mut foreign[at..], DeflateFlush::Finish)
            .unwrap();
        foreign.truncate(state.total_out() as usize);
        let good = packed(&raw, 6);
        let content = zip(&[("a", &raw, 8, foreign), ("b", &raw, 8, good)]);
        let encodings: Vec<u64> = split(&content)
            .unwrap()
            .parts
            .iter()
            .map(|p| p.encoding)
            .collect();
        assert_eq!(encodings, [AS_IS, 6]);
        assert_eq!(restore(&content).unwrap(), content);
        assert_eq!(
            Archive::open(&content)
                .unwrap()
                .read("a", raw.len())
                .unwrap(),
            raw
        );
    }

    #[test]
    fn damaged_archives_come_back_as_they_were() {
        let content = design_of(60, 1);
        for cut in (0..content.len()).step_by(97) {
            let cut = &content[..cut];
            assert!(restore(cut).is_none_or(|back| back == cut));
        }
        // Every byte of the directory, and some of the data.
        let directory = content.len() - 300..content.len();
        for at in directory.chain((0..content.len()).step_by(499)) {
            for value in [0, 1, 0x7f, 0xff] {
                let mut bad = content.clone();
                bad[at] = value;
                assert!(restore(&bad).is_none_or(|back| back == bad), "{at}");
                if let Some(archive) = Archive::open(&bad) {
                    let names: Vec<String> = archive.names().map(str::to_owned).collect();
                    for name in names {
                        archive.read(&name, 1 << 20);
                    }
                }
            }
        }
        for text in ["", "PK\x03\x04", "PK\x05\x06"] {
            assert!(split(text.as_bytes()).is_none());
        }
    }

    /// The place of the directory and its size can lead to different ones.
    #[test]
    fn an_archive_with_two_directories_reads_the_same_in_pieces() {
        let (a, b) = (text(300, 1), text(300, 2));
        let normal = |x: &'static str, y: &'static str| {
            zip(&[(x, &a, 8, packed(&a, 6)), (y, &b, 8, packed(&b, 6))])
        };
        let (one, two) = (normal("a", "b"), normal("b", "a"));
        let end = one.len() - 22;
        let at = u32_at(&one, end + 16).unwrap();
        // The second directory, with the names swapped, before the end.
        let both = [&one[..end], &two[at..end], &one[end..]].concat();
        let first = Archive::open(&both).unwrap().read("a", 1 << 20).unwrap();
        assert!(first == a);
        assert_eq!(restore(&both).unwrap(), both);
        let split = split(&both).unwrap();
        let (bytes, parts) = (split.pieces.concat(), split.parts);
        assert!(Content { bytes, parts }.archive().is_none());
    }

    /// With the data of the last member the first end record is valid, without
    /// it the second.
    #[test]
    fn a_member_behind_the_directory_cannot_choose_another_one() {
        let (a, b, c) = (text(300, 1), text(300, 2), text(300, 3));
        let alone = |name: &str, raw: &[u8]| {
            let whole = zip(&[(name, raw, 8, packed(raw, 6))]);
            let at = u32_at(&whole, whole.len() - 6).unwrap();
            let entry = whole[at..whole.len() - 22].to_vec();
            (whole[..at].to_vec(), entry)
        };
        let ((one, d1), (two, d2), (three, d3)) = (alone("a", &a), alone("b", &b), alone("c", &c));
        let size = d1.len() + d2.len() + d3.len();
        let first = one.len() + two.len();
        let second = first + size + 22;
        let third = second + size + 22;
        let entries = |names: [&[u8]; 2]| {
            let mut out = Vec::new();
            for (entry, at, name) in [
                (&d1, 0, names[0]),
                (&d2, one.len(), names[1]),
                (&d3, third, b"c"),
            ] {
                let mut entry = entry.clone();
                entry[42..46].copy_from_slice(&(at as u32).to_le_bytes());
                entry[46..47].copy_from_slice(name);
                out.extend(entry);
            }
            out
        };
        let end = |at: usize, comment: usize| {
            let mut out = b"PK\x05\x06\0\0\0\0\x03\0\x03\0".to_vec();
            out.extend((size as u32).to_le_bytes());
            out.extend((at as u32).to_le_bytes());
            out.extend((comment as u16).to_le_bytes());
            out
        };
        let (hidden, header) = (packed(&c, 6).len(), three.len() - packed(&c, 6).len());
        let file = [
            one.clone(),
            two.clone(),
            entries([b"a", b"b"]),
            end(first, size + 22 + three.len()),
            entries([b"b", b"a"]),
            end(second + hidden, header),
            three,
        ]
        .concat();
        assert!(Archive::open(&file).unwrap().read("a", 1 << 20).unwrap() == a);
        assert_eq!(restore(&file).unwrap(), file);
    }

    #[test]
    fn a_member_must_be_what_the_archive_says() {
        let raw = text(300, 1);
        let mut content = zip(&[
            ("a", &raw, 8, packed(&raw, 6)),
            ("a", &raw, 8, packed(&raw, 6)),
        ]);
        // Which of two would a design tool read?
        assert!(
            Archive::open(&content)
                .unwrap()
                .read("a", raw.len())
                .is_none()
        );
        content = zip(&[("a", &raw, 8, packed(&raw, 6))]);
        let read = |content: &[u8], limit| Archive::open(content).unwrap().read("a", limit);
        assert!(read(&content, raw.len()).is_some());
        assert!(read(&content, raw.len() - 1).is_none());
        let other = text(300, 2);
        let wrong = zip(&[("a", &other, 8, packed(&raw, 6))]);
        assert!(read(&wrong, raw.len()).is_none(), "checksum");
    }

    #[test]
    fn hostile_parts_do_not_panic() {
        let stored = [1; 100];
        let part = |before, size, encoding| Part {
            before,
            size,
            encoding,
        };
        for parts in [
            vec![part(u64::MAX, 1, 0)],
            vec![part(0, u64::MAX, 0), part(0, 2, 0)],
            vec![part(0, 101, 0)],
            vec![part(0, 10, 10)],
            vec![part(0, 10, u64::MAX)],
            vec![part(95, 10, 0)],
        ] {
            assert_eq!(join(&parts, &stored, 100), None);
        }
        assert_eq!(join(&[part(0, 100, 0)], &stored, 50), None);
        assert_eq!(join(&[part(0, 100, 0)], &stored, 100).unwrap(), stored);
    }
}
