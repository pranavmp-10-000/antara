//! Deterministic CBOR (RFC 8949, section 4.2) limited to what Antara stores.
//!
//! One value has exactly one encoding: integers and lengths use the shortest
//! form, maps have ascending integer keys, and nothing is indefinite-length.
//! The decoder rejects every other encoding, so decoding and encoding again
//! always gives the same bytes and therefore the same hash.

use std::collections::BTreeMap;

use crate::{Error, Hash, Result};

/// Nesting limit when decoding.
const MAX_DEPTH: usize = 32;

/// Integer-keyed map. Keys a reader does not know stay in the map.
pub type Map = BTreeMap<u64, Value>;

/// A CBOR data item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    /// Any integer that fits `i64`.
    Int(i64),
    /// Byte string.
    Bytes(Vec<u8>),
    /// UTF-8 string.
    Text(String),
    /// List of items.
    Array(Vec<Value>),
    /// Map with integer keys.
    Map(Map),
    /// `true` or `false`.
    Bool(bool),
    /// Absent value.
    Null,
}

impl Value {
    /// The integer, if this is one.
    pub fn as_int(&self) -> Option<i64> {
        match self {
            Value::Int(n) => Some(*n),
            _ => None,
        }
    }

    /// The integer, if this is one and it is not negative.
    pub fn as_u64(&self) -> Option<u64> {
        self.as_int().and_then(|n| n.try_into().ok())
    }

    /// The text, if this is a text string.
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Value::Text(s) => Some(s),
            _ => None,
        }
    }

    /// The bytes, if this is a byte string.
    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Value::Bytes(b) => Some(b),
            _ => None,
        }
    }

    /// The items, if this is an array.
    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(a) => Some(a),
            _ => None,
        }
    }

    /// The hash, if this is a 32-byte string.
    pub fn as_hash(&self) -> Option<Hash> {
        self.as_bytes().and_then(Hash::from_slice)
    }

    /// Encodes the value.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.write(&mut out);
        out
    }

    fn write(&self, out: &mut Vec<u8>) {
        match self {
            Value::Int(n) if *n >= 0 => head(out, 0, *n as u64),
            Value::Int(n) => head(out, 1, !*n as u64),
            Value::Bytes(b) => {
                head(out, 2, b.len() as u64);
                out.extend_from_slice(b);
            }
            Value::Text(s) => {
                head(out, 3, s.len() as u64);
                out.extend_from_slice(s.as_bytes());
            }
            Value::Array(items) => {
                head(out, 4, items.len() as u64);
                items.iter().for_each(|v| v.write(out));
            }
            Value::Map(map) => {
                head(out, 5, map.len() as u64);
                for (k, v) in map {
                    head(out, 0, *k);
                    v.write(out);
                }
            }
            Value::Bool(b) => out.push(if *b { 0xf5 } else { 0xf4 }),
            Value::Null => out.push(0xf6),
        }
    }

    /// Decodes one value that must fill `bytes` exactly.
    pub fn decode(bytes: &[u8]) -> Result<Value> {
        let mut r = Reader { bytes, pos: 0 };
        let value = r.value(0)?;
        if r.pos != bytes.len() {
            return Err(corrupt("trailing bytes"));
        }
        Ok(value)
    }

    /// Decodes a value that must be a map.
    pub fn decode_map(bytes: &[u8]) -> Result<Map> {
        match Value::decode(bytes)? {
            Value::Map(map) => Ok(map),
            _ => Err(corrupt("expected a map")),
        }
    }
}

impl From<Hash> for Value {
    fn from(h: Hash) -> Value {
        Value::Bytes(h.0.to_vec())
    }
}

impl From<&str> for Value {
    fn from(s: &str) -> Value {
        Value::Text(s.to_owned())
    }
}

fn corrupt(what: &str) -> Error {
    Error::Corrupt(format!("CBOR: {what}"))
}

fn head(out: &mut Vec<u8>, major: u8, n: u64) {
    let m = major << 5;
    match n {
        0..=23 => out.push(m | n as u8),
        24..=0xff => out.extend_from_slice(&[m | 24, n as u8]),
        0x100..=0xffff => {
            out.push(m | 25);
            out.extend_from_slice(&(n as u16).to_be_bytes());
        }
        0x1_0000..=0xffff_ffff => {
            out.push(m | 26);
            out.extend_from_slice(&(n as u32).to_be_bytes());
        }
        _ => {
            out.push(m | 27);
            out.extend_from_slice(&n.to_be_bytes());
        }
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: u64) -> Result<&'a [u8]> {
        let rest = &self.bytes[self.pos..];
        let n = usize::try_from(n).ok().filter(|n| *n <= rest.len());
        let n = n.ok_or_else(|| corrupt("truncated"))?;
        self.pos += n;
        Ok(&rest[..n])
    }

    fn head(&mut self) -> Result<(u8, u8, u64)> {
        let first = self.take(1)?[0];
        let (major, info) = (first >> 5, first & 31);
        let (n, least) = match info {
            0..=23 => (u64::from(info), 0),
            24..=27 => {
                let raw = self.take(1 << (info - 24))?;
                let n = raw.iter().fold(0, |n, b| n << 8 | u64::from(*b));
                (
                    n,
                    [24, 0x100, 0x1_0000, 0x1_0000_0000][usize::from(info - 24)],
                )
            }
            _ => return Err(corrupt("unsupported length")),
        };
        if n < least {
            return Err(corrupt("integer is not in shortest form"));
        }
        Ok((major, info, n))
    }

    fn value(&mut self, depth: usize) -> Result<Value> {
        if depth > MAX_DEPTH {
            return Err(corrupt("nested too deeply"));
        }
        let (major, info, n) = self.head()?;
        let int = || i64::try_from(n).map_err(|_| corrupt("integer out of range"));
        Ok(match major {
            0 => Value::Int(int()?),
            1 => Value::Int(!int()?),
            2 => Value::Bytes(self.take(n)?.to_vec()),
            3 => {
                let text = std::str::from_utf8(self.take(n)?);
                Value::Text(text.map_err(|_| corrupt("text is not UTF-8"))?.to_owned())
            }
            4 => {
                // Grow as items arrive: the count comes from untrusted input.
                let mut items = Vec::new();
                for _ in 0..n {
                    items.push(self.value(depth + 1)?);
                }
                Value::Array(items)
            }
            5 => {
                let mut map = Map::new();
                for _ in 0..n {
                    let (major, _, key) = self.head()?;
                    let ascending = map.last_key_value().is_none_or(|(last, _)| *last < key);
                    if major != 0 || !ascending {
                        return Err(corrupt("map keys must be ascending integers"));
                    }
                    map.insert(key, self.value(depth + 1)?);
                }
                Value::Map(map)
            }
            7 if info == 20 => Value::Bool(false),
            7 if info == 21 => Value::Bool(true),
            7 if info == 22 => Value::Null,
            _ => return Err(corrupt("unsupported item")),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_uses_shortest_form() {
        let ints = [
            0,
            23,
            24,
            255,
            256,
            65535,
            65536,
            1 << 32,
            i64::MAX,
            -1,
            -25,
            i64::MIN,
        ];
        for n in ints {
            let bytes = Value::Int(n).encode();
            assert_eq!(Value::decode(&bytes).unwrap(), Value::Int(n));
        }
        assert_eq!(Value::Int(-1).encode(), [0x20]);
        assert_eq!(Value::Int(24).encode(), [0x18, 24]);
        let v = Value::Map(Map::from([
            (
                0,
                Value::Array(vec![Value::Null, Value::Bool(true), "ಅಂತರ".into()]),
            ),
            (300, Value::Bytes(vec![0, 255])),
        ]));
        assert_eq!(Value::decode(&v.encode()).unwrap(), v);
    }

    #[test]
    fn rejects_other_encodings_and_damage() {
        let bad: [&[u8]; 11] = [
            b"",
            &[0x18, 23],                                     // not shortest
            &[0x19, 0, 255],                                 // not shortest
            &[0x00, 0x00],                                   // trailing
            &[0xa2, 1, 0, 0, 0],                             // keys descend
            &[0xa2, 1, 0, 1, 0],                             // duplicate key
            &[0xa1, 0x61, b'a', 0],                          // text key
            &[0x9f, 0xff],                                   // indefinite
            &[0x61, 0xff],                                   // invalid UTF-8
            &[0x5b, 255, 255, 255, 255, 255, 255, 255, 255], // absurd length
            &[0x1b, 255, 255, 255, 255, 255, 255, 255, 255], // beyond i64
        ];
        for bytes in bad {
            assert!(Value::decode(bytes).is_err(), "{bytes:?}");
        }
        assert!(Value::decode(&[0x81; 1000]).is_err(), "depth is bounded");
    }
}
