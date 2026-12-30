//! The history index: what each commit changed, and queries over it.
//!
//! `history/<commit>` holds the records of a commit against its first parent,
//! as the BLAKE3 of the rest followed by zstd-compressed CBOR: 0 version of
//! the drivers, 1 records. It is derived from the commits, so any entry that
//! is missing, damaged or from other drivers is computed again.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;

use crate::cbor::{Map, Value};
use crate::change::{Class, Field, Kind, Record};
use crate::driver::{self, Driver};
use crate::object::Commit;
use crate::repo::Snapshot;
use crate::{Hash, Repo, Result};

/// Raise this when the way records are made changes outside the drivers.
const VERSION: u32 = 1;

/// Name of the directory with the index.
pub(crate) const HISTORY: &str = "history";

fn version(drivers: &[&dyn Driver]) -> String {
    let all = drivers.iter().map(|d| d.version().to_string());
    std::iter::once(VERSION.to_string())
        .chain(all)
        .collect::<Vec<_>>()
        .join(".")
}

fn decode(bytes: &[u8], version: &str) -> Option<Vec<Record>> {
    let map = Value::decode_map(bytes).ok()?;
    if map.get(&0)?.as_text()? != version {
        return None;
    }
    map.get(&1)?
        .as_array()?
        .iter()
        .map(Record::from_cbor)
        .collect()
}

/// What a commit changed relative to its first parent.
pub fn records(repo: &Repo, drivers: &[&dyn Driver], hash: &Hash) -> Result<Vec<Record>> {
    let version = version(drivers);
    let stored = repo.derived_read(HISTORY, &hash.to_string());
    if let Some(records) = stored.and_then(|bytes| decode(&bytes, &version)) {
        return Ok(records);
    }
    let commit = repo.store.commit(hash)?;
    let old = repo.snapshot_commit(commit.parents.first())?;
    let new = repo.snapshot_commit(Some(hash))?;
    let mut records = driver::compare(repo, drivers, &old, &new)?;
    records.extend(across_damage(repo, drivers, &commit, &new, &records)?);
    let list = Value::Array(records.iter().map(Record::to_cbor).collect());
    let map = Map::from([(0, version.as_str().into()), (1, list)]);
    repo.derived_write(HISTORY, &hash.to_string(), &Value::Map(map).encode());
    Ok(records)
}

/// How far to look back for a version of a file that can be read.
const MAX_BACK: usize = 100;

/// Files that a comparison could not look into.
fn unread(records: &[Record]) -> BTreeSet<String> {
    let failed = |r: &&Record| matches!(r.field.as_deref(), Some("unreadable" | "not compared"));
    records
        .iter()
        .filter(failed)
        .map(|r| r.file.clone())
        .collect()
}

/// When a file can be read again, what changed since it last could be. The
/// history of its objects would have a hole otherwise.
fn across_damage(
    repo: &Repo,
    drivers: &[&dyn Driver],
    commit: &Commit,
    new: &Snapshot,
    records: &[Record],
) -> Result<Vec<Record>> {
    let mut missing = unread(records);
    if missing.is_empty() {
        return Ok(vec![]);
    }
    // Nothing helps while the new version itself is damaged.
    for path in unread(&driver::compare(
        repo,
        drivers,
        &repo.snapshot_commit(None)?,
        new,
    )?) {
        missing.remove(&path);
    }
    let mut out = Vec::new();
    let mut next = commit.parents.first().copied();
    for _ in 0..MAX_BACK {
        let Some(hash) = next.filter(|_| !missing.is_empty()) else {
            break;
        };
        next = repo.store.commit(&hash)?.parents.first().copied();
        // Before the first commit there was nothing, which is easy to read.
        let older = repo.snapshot_commit(next.as_ref())?;
        let found = driver::compare(repo, drivers, &older, new)?;
        let still = unread(&found);
        let readable: Vec<String> = missing.difference(&still).cloned().collect();
        out.extend(found.into_iter().filter(|r| readable.contains(&r.file)));
        missing.retain(|path| still.contains(path));
    }
    Ok(out)
}

/// Throws the index away and computes it for every commit that a branch or
/// `HEAD` leads to. Returns the number of commits.
pub fn rebuild(repo: &Repo, drivers: &[&dyn Driver]) -> Result<usize> {
    repo.derived_clear(HISTORY)?;
    let mut starts: BTreeSet<Hash> = repo.refs.branches()?.into_iter().map(|(_, h)| h).collect();
    starts.extend(repo.head_commit()?);
    let mut commits = BTreeSet::new();
    for start in starts {
        if !commits.contains(&start) {
            commits.extend(repo.log(&start)?.into_iter().map(|(hash, _)| hash));
        }
    }
    for hash in &commits {
        records(repo, drivers, hash)?;
    }
    Ok(commits.len())
}

/// Follows one thing back through history, across changes of its name and ID.
///
/// Commits must be offered from the newest to the oldest.
#[derive(Debug, Clone)]
pub struct Trace {
    name: String,
    nets: bool,
    /// Identities found so far, by file. A net has its name as identity.
    ids: HashSet<(String, String)>,
    /// Files and kinds in which the name means something else further back.
    closed: HashSet<(String, String)>,
}

impl Trace {
    /// Follows a part, sheet, zone or whatever else is called `name`.
    pub fn item(name: &str) -> Trace {
        Trace {
            name: name.into(),
            nets: false,
            ids: HashSet::new(),
            closed: HashSet::new(),
        }
    }

    /// Follows a net, its pins and its routing.
    pub fn net(name: &str) -> Trace {
        Trace {
            nets: true,
            ..Trace::item(name)
        }
    }

    /// Follows an object of which file and identity are known.
    pub fn object(file: &str, id: &str) -> Trace {
        let mut trace = Trace::item("");
        trace.ids.insert((file.into(), id.into()));
        trace
    }

    /// Tells which object in a file has the name at the commit where the
    /// search starts. In that file, others that had it before do not count.
    pub fn seed(&mut self, file: &str, object: &crate::model::Object) {
        if self.is_called(&object.name) && (object.kind == "net") == self.nets {
            self.ids.insert((file.into(), plain(&object.id)));
            self.closed
                .insert((file.into(), group(object.kind).to_owned()));
        }
    }

    /// Whether a record is about the thing itself, not just about its nets.
    pub fn is_it(&self, r: &Record) -> bool {
        self.ids.contains(&(r.file.clone(), identity(r)))
    }

    /// Picks the records of the next older commit that belong to the thing.
    pub fn step(&mut self, records: &[Record]) -> Vec<Record> {
        let slot = |r: &Record| (r.file.clone(), group(&r.object_kind).to_owned());
        for r in records {
            let mine = is_net(r) == self.nets && !self.closed.contains(&slot(r));
            if mine && r.object_kind != "file" && self.is_called(&r.name) {
                self.ids.insert((r.file.clone(), identity(r)));
            }
        }
        let picked: Vec<Record> = records
            .iter()
            .filter(|r| self.belongs(r))
            .cloned()
            .collect();

        // What is true further back than this commit.
        for r in records {
            let known = self.is_it(r);
            let renamed_away = r.old_name.as_deref().is_some_and(|n| self.is_called(n)) && !known;
            // An object that was added here has no earlier history. Another
            // one that had its name before is another thing.
            if renamed_away || (known && r.kind == Kind::Add) {
                self.closed.insert(slot(r));
            }
            if known && let Some(old) = &r.old_object {
                self.ids.insert((r.file.clone(), plain(old)));
                if self.nets {
                    // Further back, its present name can only be another net.
                    self.ids.remove(&(r.file.clone(), identity(r)));
                    self.closed.insert(slot(r));
                }
            }
        }
        picked
    }

    fn is_called(&self, name: &str) -> bool {
        // A net of the root sheet is called `/SDA`, but people say `SDA`.
        !self.name.is_empty()
            && (name == self.name
                || (self.nets && name.strip_prefix('/') == Some(&self.name))
                || name.split(", ").any(|part| part == self.name))
    }

    fn belongs(&self, r: &Record) -> bool {
        if self.is_it(r) {
            return true;
        }
        // The dimensions of a sketch, and the bodies and uses of a part. Their
        // IDs only mean something in one file.
        let mine = |id: &String| self.ids.contains(&(r.file.clone(), id.clone()));
        let owned = matches!(r.object_kind.as_str(), "dimension" | "body" | "occurrence");
        if owned && r.about.iter().any(mine) {
            return true;
        }
        // The nets of a part. New automatic names say nothing about it.
        !self.nets
            && is_net(r)
            && r.class != Class::Metadata
            && r.about
                .iter()
                .any(|a| self.ids.iter().any(|(_, id)| id == a))
    }
}

fn is_net(r: &Record) -> bool {
    matches!(r.object_kind.as_str(), "net" | "routing")
}

/// A net and its routing are the same thing.
fn plain(id: &str) -> String {
    let net = id
        .strip_prefix("net:")
        .or_else(|| id.strip_prefix("route:"));
    net.map_or_else(|| id.to_owned(), |name| format!("net:{name}"))
}

fn identity(r: &Record) -> String {
    plain(&r.object)
}

fn group(kind: &str) -> &str {
    if kind == "routing" { "net" } else { kind }
}

/// Whether parts in `other` can have pins on the nets of `file`: the same
/// kind of file, in the same directory or below, as the sheets of a schematic.
fn same_design(file: &str, other: &str) -> bool {
    let (file, other) = (Path::new(file), Path::new(other));
    file.extension() == other.extension() && file.parent().is_none_or(|dir| other.starts_with(dir))
}

/// Who last changed one field of an object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blame {
    /// The field, or a pin such as `U3.5` for a net.
    pub field: String,
    /// How much the field matters.
    pub class: Class,
    /// Its value now.
    pub value: Field,
    /// The commit that gave it this value.
    pub commit: Hash,
}

/// Finds the commits that gave an object its present fields. `history` is the
/// history of the file, newest first.
pub fn blame(
    repo: &Repo,
    drivers: &[&dyn Driver],
    history: &[(Hash, Commit)],
    file: &str,
    object: &crate::model::Object,
) -> Result<Vec<Blame>> {
    let net = object.kind == "net";
    // For a net, each pin has a history of its own.
    let mut open: BTreeMap<String, (Class, Field)> = match object.fields.get("pins") {
        Some((class, Field::List(pins))) if net => {
            let pin = |p: &String| (p.clone(), (*class, Field::Text(object.name.clone())));
            pins.iter().map(pin).collect()
        }
        _ => object.fields.clone(),
    };
    open.insert(
        "name".into(),
        (object.class, Field::Text(object.name.clone())),
    );
    // What each open pin was called at the commit being looked at.
    let mut pins: BTreeMap<String, String> = BTreeMap::new();
    if net {
        pins.extend(
            open.keys()
                .filter(|p| *p != "name")
                .map(|p| (p.clone(), p.clone())),
        );
    }
    let mut trace = Trace::object(file, &object.id);
    trace.nets = net;
    let mut out = Vec::new();
    for (hash, _) in history {
        let all = records(repo, drivers, hash)?;
        let picked: Vec<Record> = all.iter().filter(|r| trace.is_it(r)).cloned().collect();
        trace.step(&picked);
        let mut found = Vec::new();
        for r in &picked {
            match r.kind {
                Kind::Add if r.object_kind != "routing" => found.extend(open.keys().cloned()),
                Kind::Rename => found.push("name".into()),
                Kind::Modify => found.extend(r.field.clone()),
                Kind::Derived => {
                    if let Some(Field::List(gained)) = &r.new {
                        let mine = pins.iter().filter(|(_, then)| gained.contains(then));
                        found.extend(mine.map(|(now, _)| now.clone()));
                    } else {
                        // Such as the shape of a sketch.
                        found.extend(r.field.clone());
                    }
                }
                _ => {}
            }
        }
        for field in found {
            if let Some((class, value)) = open.remove(&field) {
                out.push(Blame {
                    field,
                    class,
                    value,
                    commit: *hash,
                });
            }
        }
        if open.is_empty() {
            break;
        }
        // Further back, a renamed part has its old name.
        let renames: BTreeMap<&str, &str> = all
            .iter()
            .filter(|r| r.kind == Kind::Rename && !is_net(r))
            .filter(|r| same_design(file, &r.file))
            .filter_map(|r| Some((r.name.as_str(), r.old_name.as_deref()?)))
            .flat_map(|(new, old)| new.split(", ").zip(old.split(", ")))
            .collect();
        for then in pins.values_mut() {
            if let Some((part, number)) = then.rsplit_once('.')
                && let Some(old) = renames.get(part)
            {
                *then = format!("{old}.{number}");
            }
        }
    }
    out.sort_by(|a, b| {
        let key = |b: &Blame| (b.field != "name", b.class, crate::model::natural(&b.field));
        key(a).cmp(&key(b))
    });
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(kind: Kind, id: &str, name: &str) -> Record {
        Record::new(kind, Class::Functional, "f", id, "symbol", name)
    }

    fn rename(id: &str, from: &str, to: &str) -> Record {
        let mut r = record(Kind::Rename, id, to);
        r.old_name = Some(from.into());
        r
    }

    fn follow(mut trace: Trace, commits: &[Vec<Record>]) -> Vec<Vec<String>> {
        let show = |r: Record| format!("{} {}", r.kind.name(), r.object);
        commits
            .iter()
            .map(|c| trace.step(c).into_iter().map(show).collect())
            .collect()
    }

    #[test]
    fn follows_an_item_through_renames() {
        let commits = [
            vec![rename("a", "R5", "R1"), rename("b", "R1", "R2")],
            // Now `a` is R5 and `b` is R1: only `a` is what R1 is today.
            vec![
                record(Kind::Modify, "a", "R5"),
                record(Kind::Modify, "b", "R1"),
            ],
            vec![record(Kind::Add, "a", "R5"), record(Kind::Add, "b", "R1")],
        ];
        assert_eq!(
            follow(Trace::item("R1"), &commits),
            [["rename a"], ["modify a"], ["add a"]]
        );
    }

    #[test]
    fn follows_a_changed_id_and_stops_at_the_beginning() {
        let mut matched = record(Kind::Modify, "new", "J1");
        matched.old_object = Some("old".into());
        let commits = [
            vec![matched],
            vec![record(Kind::Add, "old", "J1")],
            // Another part that used the name before.
            vec![record(Kind::Delete, "other", "J1")],
        ];
        let expected = [vec!["modify new"], vec!["add old"], vec![]];
        assert_eq!(follow(Trace::item("J1"), &commits), expected);
        // Something that is gone today can still be found.
        assert_eq!(follow(Trace::item("J1"), &commits[2..]), [["delete other"]]);
    }

    #[test]
    fn follows_nets_and_the_nets_of_a_part() {
        let net = |kind, name: &str| {
            let mut r = Record::new(
                kind,
                Class::Functional,
                "f",
                &format!("net:{name}"),
                "net",
                name,
            );
            r.about = vec!["a".into()];
            r
        };
        let mut renamed = net(Kind::Rename, "I2C");
        (renamed.old_name, renamed.old_object) = (Some("SDA".into()), Some("net:SDA".into()));
        let route = Record::new(
            Kind::Modify,
            Class::Functional,
            "f",
            "route:SDA",
            "routing",
            "SDA",
        );
        let commits = [
            vec![renamed, record(Kind::Modify, "a", "U1")],
            vec![net(Kind::Derived, "SDA"), route, net(Kind::Derived, "I2C")],
        ];
        let found = follow(Trace::net("I2C"), &commits);
        assert_eq!(
            found,
            [
                vec!["rename net:I2C"],
                vec!["derived net:SDA", "modify route:SDA"]
            ]
        );
        let found = follow(Trace::item("U1"), &commits);
        assert_eq!(found[1], ["derived net:SDA", "derived net:I2C"]);
    }
}
