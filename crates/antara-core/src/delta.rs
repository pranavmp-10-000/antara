//! Finds similar objects and stores one as its difference from another.
//!
//! The difference is a zstd frame that may refer to the base as if it came
//! right before the content.

use std::collections::HashMap;
use std::io::{self, Read, Write};

/// Hash values that describe an object. Similar objects share some of them.
pub(crate) type Sketch = [u64; SKETCH];
const SKETCH: usize = 6;
/// Minima that make up one value of a sketch. More of them mean fewer, but
/// better, matches.
const EACH: usize = 2;

/// One position in 64 is sampled: enough for a chunk, and cheap.
const SAMPLED: u32 = 6;

/// Similar objects that are remembered for one value of a sketch.
const REMEMBERED: usize = 4;

const fn mix(seed: u64) -> u64 {
    let z = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

const GEAR: [u64; 256] = {
    let mut table = [0; 256];
    let mut i = 0;
    while i < 256 {
        table[i] = mix(i as u64 + 1);
        i += 1;
    }
    table
};

/// Describes content by the smallest of several hashes over all short strings
/// in it (sampled). `None` if it is too short to say.
pub(crate) fn sketch(content: &[u8]) -> Option<Sketch> {
    let mut least = [u64::MAX; SKETCH * EACH];
    let mut rolling = 0u64;
    for byte in content {
        // Covers the last 64 bytes; older ones have been shifted out.
        rolling = (rolling << 1).wrapping_add(GEAR[usize::from(*byte)]);
        if rolling >> (64 - SAMPLED) == 0 {
            for (n, least) in least.iter_mut().enumerate() {
                *least = (*least).min(mix(rolling ^ GEAR[n]));
            }
        }
    }
    if least[0] == u64::MAX {
        return None;
    }
    let mut out = [0; SKETCH];
    for (n, value) in out.iter_mut().enumerate() {
        let part = &least[n * EACH..(n + 1) * EACH];
        *value = part.iter().fold(n as u64 + 1, |h, m| mix(h ^ m));
    }
    Some(out)
}

/// Finds objects with a similar sketch.
pub(crate) struct Similar<T> {
    by_value: HashMap<u64, Vec<T>>,
}

impl<T: Copy + Ord + std::hash::Hash> Similar<T> {
    pub fn new() -> Similar<T> {
        Similar {
            by_value: HashMap::new(),
        }
    }

    /// Up to `max` objects, the most similar first.
    pub fn find(&self, sketch: &Sketch, max: usize) -> Vec<T> {
        let mut shared: HashMap<T, usize> = HashMap::new();
        for object in sketch.iter().filter_map(|v| self.by_value.get(v)).flatten() {
            *shared.entry(*object).or_default() += 1;
        }
        let mut found: Vec<(T, usize)> = shared.into_iter().collect();
        found.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        found
            .into_iter()
            .take(max)
            .map(|(object, _)| object)
            .collect()
    }

    pub fn add(&mut self, sketch: &Sketch, object: T) {
        for value in sketch {
            let known = self.by_value.entry(*value).or_default();
            if known.len() == REMEMBERED {
                known.remove(0);
            }
            known.push(object);
        }
    }
}

/// Compresses content as its difference from `base`.
pub(crate) fn compress(content: &[u8], base: &[u8], level: i32) -> io::Result<Vec<u8>> {
    let mut encoder = zstd::stream::write::Encoder::with_ref_prefix(Vec::new(), level, base)?;
    // The window has to reach back over all of the base.
    let reach = (content.len() + base.len())
        .next_power_of_two()
        .trailing_zeros();
    encoder.window_log(reach.clamp(10, 27))?;
    encoder.set_pledged_src_size(Some(content.len() as u64))?;
    // The length is stored beside the data already.
    encoder.include_contentsize(false)?;
    encoder.write_all(content)?;
    encoder.finish()
}

/// Undoes [`compress`]. Stops one byte past `len`, which the caller checks.
pub(crate) fn decompress(data: &[u8], base: &[u8], len: u64) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    zstd::stream::read::Decoder::with_ref_prefix(data, base)?
        .take(len.saturating_add(1))
        .read_to_end(&mut out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Text that never repeats, like coordinates in a design file.
    fn text(seed: u64, lines: u64) -> Vec<u8> {
        let line = |n| {
            format!(
                "(at {} {})\n",
                mix(seed ^ n) % 100_000,
                mix(seed + n) % 100_000
            )
        };
        (0..lines).flat_map(|n| line(n).into_bytes()).collect()
    }

    fn shared(a: &[u8], b: &[u8]) -> usize {
        let (a, b) = (sketch(a).unwrap(), sketch(b).unwrap());
        a.iter().zip(&b).filter(|(a, b)| a == b).count()
    }

    #[test]
    fn similar_content_has_a_similar_sketch() {
        let old = text(1, 4000);
        let mut edited = old.clone();
        edited.splice(20_000..20_010, *b"a changed value");
        assert!(shared(&old, &edited) >= 4);
        // Other cuts of the same file.
        assert!(shared(&old, &old[old.len() / 4..]) >= 1);
        assert_eq!(shared(&old, &text(2, 4000)), 0);
        assert_eq!(sketch(b"short"), None);
    }

    #[test]
    fn differences_are_small_and_exact() {
        let old = text(1, 40_000);
        let mut new = old.clone();
        new.splice(300_000..300_010, *b"a changed value");
        for level in [3, 19] {
            let delta = compress(&new, &old, level).unwrap();
            assert!(delta.len() < 2000, "{level}: {}", delta.len());
            assert_eq!(decompress(&delta, &old, new.len() as u64).unwrap(), new);
        }
        let delta = compress(&new, &old, 3).unwrap();
        assert_ne!(
            decompress(&delta, &new, new.len() as u64).ok(),
            Some(new.clone())
        );
        assert!(decompress(&delta, &old, 10).unwrap().len() <= 11);
        assert_eq!(
            decompress(&compress(b"", b"", 19).unwrap(), b"", 0).unwrap(),
            b""
        );
    }

    #[test]
    fn the_most_similar_comes_first() {
        let mut index = Similar::new();
        index.add(&[1, 2, 3, 4, 5, 6], 'a');
        index.add(&[1, 2, 9, 9, 9, 9], 'b');
        assert_eq!(index.find(&[1, 2, 3, 0, 0, 0], 5), ['a', 'b']);
        assert_eq!(index.find(&[1, 2, 3, 0, 0, 0], 1), ['a']);
        assert!(index.find(&[0; 6], 5).is_empty());
    }
}
