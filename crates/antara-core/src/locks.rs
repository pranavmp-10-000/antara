//! Locks on files that cannot be merged, such as STEP files.
//!
//! A lock says who is working on a file. Nobody else can commit a change to
//! it. For now locks are local: they help people, scripts and agents that
//! share a working copy.
//!
//! `.antara/locks` is a CBOR map: 0 version, 1 locks `[path, owner, time]`,
//! ordered by path. The file is missing until something is locked.

use std::collections::BTreeMap;
use std::path::Path;

use crate::cbor::{Map, Value};
use crate::object::valid_name;
use crate::{Error, Result, fsutil};

const VERSION: i64 = 1;

/// Who locked a file, and when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileLock {
    /// Written like the author of a commit.
    pub owner: String,
    /// Seconds since 1970.
    pub time: i64,
}

/// All locks, by path from the root.
pub type Locks = BTreeMap<String, FileLock>;

pub(crate) fn load(path: &Path) -> Result<Locks> {
    match fsutil::read_optional(path)? {
        Some(bytes) => decode(&bytes).ok_or_else(|| Error::Corrupt("locks".into())),
        None => Ok(Locks::new()),
    }
}

pub(crate) fn save(tmp: &Path, path: &Path, locks: &Locks) -> Result<()> {
    fsutil::write_atomic(tmp, path, &encode(locks))
}

fn encode(locks: &Locks) -> Vec<u8> {
    let lock = |(path, lock): (&String, &FileLock)| {
        let owner = lock.owner.as_str().into();
        Value::Array(vec![path.as_str().into(), owner, Value::Int(lock.time)])
    };
    let all = Value::Array(locks.iter().map(lock).collect());
    Value::Map(Map::from([(0, Value::Int(VERSION)), (1, all)])).encode()
}

fn decode(bytes: &[u8]) -> Option<Locks> {
    let map = Value::decode_map(bytes).ok()?;
    if map.get(&0)?.as_int()? != VERSION {
        return None;
    }
    let lock = |value: &Value| {
        let [path, owner, time, ..] = value.as_array()? else {
            return None;
        };
        let path = path.as_text().filter(|p| p.split('/').all(valid_name))?;
        let (owner, time) = (owner.as_text()?.to_owned(), time.as_int()?);
        Some((path.to_owned(), FileLock { owner, time }))
    };
    map.get(&1)?.as_array()?.iter().map(lock).collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_file_format_is_stable() {
        let owner = "Asha".to_owned();
        let locks = Locks::from([("a/b.step".to_owned(), FileLock { owner, time: 7 })]);
        let bytes = encode(&locks);
        let expected = b"\xa2\x00\x01\x01\x81\x83\x68a/b.step\x64Asha\x07";
        assert_eq!(bytes, expected);
        assert_eq!(decode(&bytes).unwrap(), locks);
        assert_eq!(decode(&bytes[..bytes.len() - 1]), None);
        let outside = b"\xa2\x00\x01\x01\x81\x83\x64../a\x64Asha\x07";
        assert_eq!(decode(outside), None);
    }
}
