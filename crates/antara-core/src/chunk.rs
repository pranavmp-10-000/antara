//! Splits files into content-defined chunks.

use fastcdc::v2020::FastCDC;

// These sizes are part of the stored format: other values would give the same
// file other chunks. A golden test pins the result.
const MIN: usize = 16 * 1024;
const AVERAGE: usize = 64 * 1024;
const MAX: usize = 1024 * 1024;

/// The pieces of `content` in order. Because the cuts follow the content, an
/// edit changes only the chunks around it.
pub(crate) fn split(content: &[u8]) -> impl Iterator<Item = &[u8]> {
    FastCDC::new(content, MIN, AVERAGE, MAX)
        .map(|chunk| &content[chunk.offset..chunk.offset + chunk.length])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::describe;

    /// Fixed pseudo-random bytes (SplitMix64).
    fn noise(len: usize) -> Vec<u8> {
        let mut state = 0u64;
        let next = || {
            state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let z = (state ^ (state >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            Some((z ^ (z >> 31)).to_le_bytes())
        };
        std::iter::from_fn(next).flatten().take(len).collect()
    }

    /// If this fails, the chunker changed and every large file would be
    /// stored again. Do not update the value to make it pass.
    #[test]
    fn golden_chunks() {
        let blob = describe(&noise(1_000_000));
        let hash = crate::object::Kind::Blob.hash(&blob.encode());
        assert_eq!(
            hash.to_string(),
            "1d83ca22dce59ba089fc8f8f3997986f53fac0cf5d24668f1929aa17f55a5f3f"
        );
    }

    #[test]
    fn an_insertion_changes_few_chunks() {
        let old = noise(8_000_000);
        let mut new = old.clone();
        new.splice(4_000_000..4_000_000, *b"inserted");
        assert_eq!(split(&new).collect::<Vec<_>>().concat(), new);
        let before = describe(&old).chunks;
        let after = describe(&new).chunks;
        assert!(before.len() > 60, "{}", before.len());
        let fresh = after.iter().filter(|c| !before.contains(c)).count();
        assert!((1..=3).contains(&fresh), "{fresh}");
        assert_eq!(split(b"").count(), 0);
    }
}
