//! Compares two sets of objects that a driver parsed from a design.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::cbor::Value;
use crate::change::{Class, Field, Kind, Record};

/// Distance within which an object without an ID counts as the same one, if
/// nothing else tells: 5 mm.
const NEAR: i64 = 5_000_000;

/// Matching by position compares every pair of objects; beyond this many it is
/// not worth the time.
const MAX_COMPARISONS: usize = 4_000_000;

/// A named thing in a design file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Object {
    /// Stable identity within the file.
    pub id: String,
    /// Type, such as `symbol`.
    pub kind: &'static str,
    /// What people call it, such as `R12`.
    pub name: String,
    /// How much it matters that the object exists.
    pub class: Class,
    /// Fields to compare, by name.
    pub fields: BTreeMap<String, (Class, Field)>,
    /// Another way to recognize the object if its ID changed, such as its
    /// reference designator. Only used if it is unique on both sides.
    pub key: Option<String>,
    /// Position, the last resort for recognizing it.
    pub at: Option<(i64, i64)>,
    /// Identities of the objects it depends on.
    pub reads: Vec<String>,
    /// What to say about the object when it appears or goes, such as its
    /// value.
    pub summary: Option<String>,
}

impl Object {
    /// Encodes the object for a cache.
    pub fn to_cbor(&self) -> Value {
        let field = |(name, (class, field)): (&String, &(Class, Field))| {
            Value::Array(vec![
                name.as_str().into(),
                Value::Int(*class as i64),
                field.to_cbor(),
            ])
        };
        let optional = |s: &Option<String>| s.as_deref().map_or(Value::Null, Value::from);
        let at = |(x, y)| Value::Array(vec![Value::Int(x), Value::Int(y)]);
        Value::Array(vec![
            self.id.as_str().into(),
            self.kind.into(),
            self.name.as_str().into(),
            Value::Int(self.class as i64),
            Value::Array(self.fields.iter().map(field).collect()),
            optional(&self.key),
            self.at.map_or(Value::Null, at),
            Value::Array(self.reads.iter().map(|s| s.as_str().into()).collect()),
            optional(&self.summary),
        ])
    }

    /// Decodes a cached object whose kind is one of `kinds`.
    pub fn from_cbor(value: &Value, kinds: &[&'static str]) -> Option<Object> {
        let [id, kind, name, class, fields, key, at, reads, summary] = value.as_array()? else {
            return None;
        };
        let owned = |v: &Value| v.as_text().map(str::to_owned);
        let class_of = |v: &Value| {
            Class::ALL
                .into_iter()
                .find(|c| Some(*c as i64) == v.as_int())
        };
        let field = |v: &Value| {
            let [name, class, field] = v.as_array()? else {
                return None;
            };
            Some((owned(name)?, (class_of(class)?, Field::from_cbor(field)?)))
        };
        Some(Object {
            id: owned(id)?,
            kind: kinds.iter().find(|k| Some(**k) == kind.as_text())?,
            name: owned(name)?,
            class: class_of(class)?,
            fields: fields
                .as_array()?
                .iter()
                .map(field)
                .collect::<Option<_>>()?,
            key: owned(key),
            at: match at.as_array() {
                Some([x, y]) => Some((x.as_int()?, y.as_int()?)),
                _ => None,
            },
            reads: reads.as_array()?.iter().map(owned).collect::<Option<_>>()?,
            summary: owned(summary),
        })
    }
}

/// An object of the old side and the same object on the new side.
pub struct Pair<'a> {
    /// Old side.
    pub old: &'a Object,
    /// New side.
    pub new: &'a Object,
    /// Whether they were matched by something other than their ID.
    pub probable: bool,
}

/// Which objects of two versions belong together.
#[derive(Default)]
pub struct Matching<'a> {
    /// Objects on both sides.
    pub pairs: Vec<Pair<'a>>,
    /// Objects only on the new side.
    pub added: Vec<&'a Object>,
    /// Objects only on the old side.
    pub deleted: Vec<&'a Object>,
}

/// Matches objects of the same kind by ID, then by key, then by position.
pub fn matching<'a>(old: &'a [Object], new: &'a [Object]) -> Matching<'a> {
    let mut out = Matching::default();
    let by_id: HashMap<_, _> = old.iter().map(|o| ((o.kind, o.id.as_str()), o)).collect();
    let mut left: HashMap<_, _> = by_id.clone();
    let mut unmatched = Vec::new();
    for object in new {
        match left.remove(&(object.kind, object.id.as_str())) {
            Some(before) => out.pairs.push(Pair {
                old: before,
                new: object,
                probable: false,
            }),
            None => unmatched.push(object),
        }
    }
    let mut rest: Vec<&Object> = old
        .iter()
        .filter(|o| left.contains_key(&(o.kind, o.id.as_str())))
        .collect();

    // By key, where it is unique among the objects that are left.
    fn keys<'a>(objects: &[&'a Object]) -> HashMap<(&'static str, &'a str), Option<&'a Object>> {
        let mut map = HashMap::new();
        for object in objects {
            if let Some(key) = &object.key {
                let entry = map.entry((object.kind, key.as_str()));
                entry.and_modify(|e| *e = None).or_insert(Some(*object));
            }
        }
        map
    }
    let (before, after) = (keys(&rest), keys(&unmatched));
    let mut pairs: Vec<(&Object, &Object)> = Vec::new();
    for (key, object) in &after {
        if let (Some(new), Some(Some(old))) = (object, before.get(key)) {
            pairs.push((old, new));
        }
    }
    let taken_old: HashSet<_> = pairs.iter().map(|(o, _)| (o.kind, o.id.as_str())).collect();
    let taken_new: HashSet<_> = pairs.iter().map(|(_, n)| (n.kind, n.id.as_str())).collect();
    rest.retain(|o| !taken_old.contains(&(o.kind, o.id.as_str())));
    unmatched.retain(|o| !taken_new.contains(&(o.kind, o.id.as_str())));

    // By position, the same name first, then the nearest.
    let mut near = Vec::new();
    let feasible = unmatched.len().saturating_mul(rest.len()) <= MAX_COMPARISONS;
    for (i, new) in unmatched
        .iter()
        .enumerate()
        .filter(|(_, o)| feasible && o.key.is_none())
    {
        for (j, old) in rest.iter().enumerate() {
            if let (Some(a), Some(b)) = (old.at, new.at)
                && old.kind == new.kind
                && old.key.is_none()
            {
                let distance = a.0.abs_diff(b.0).max(a.1.abs_diff(b.1));
                if distance <= NEAR as u64 {
                    // Two planes can start at the same corner.
                    near.push((old.name != new.name, distance, i, j));
                }
            }
        }
    }
    near.sort_unstable();
    let (mut used_new, mut used_old) = (vec![false; unmatched.len()], vec![false; rest.len()]);
    for (_, _, i, j) in near {
        if !used_new[i] && !used_old[j] {
            (used_new[i], used_old[j]) = (true, true);
            pairs.push((rest[j], unmatched[i]));
        }
    }
    let free = |objects: Vec<&'a Object>, used: Vec<bool>| {
        objects
            .into_iter()
            .zip(used)
            .filter(|(_, used)| !used)
            .map(|(o, _)| o)
            .collect()
    };
    out.added = free(unmatched, used_new);
    out.deleted = free(rest, used_old);
    out.pairs.extend(pairs.into_iter().map(|(old, new)| Pair {
        old,
        new,
        probable: true,
    }));
    out.pairs
        .sort_by(|a, b| (a.new.kind, &a.new.id).cmp(&(b.new.kind, &b.new.id)));
    out
}

/// One record for each object that appeared or went and each field that
/// differs.
pub fn records(file: &str, matching: &Matching) -> Vec<Record> {
    let mut out = Vec::new();
    let whole = |kind, object: &Object| {
        let mut record = Record::new(
            kind,
            object.class,
            file,
            &object.id,
            object.kind,
            &object.name,
        );
        record.reads = object.reads.clone();
        let summary = object.summary.clone().map(Field::Text);
        match kind {
            Kind::Add => record.new = summary,
            _ => record.old = summary,
        }
        record
    };
    out.extend(matching.deleted.iter().map(|o| whole(Kind::Delete, o)));
    out.extend(matching.added.iter().map(|o| whole(Kind::Add, o)));
    for pair in &matching.pairs {
        let (old, new) = (pair.old, pair.new);
        let record = |kind, class| {
            let mut record = Record::new(kind, class, file, &new.id, new.kind, &new.name);
            record.probable = pair.probable;
            record.old_name = (old.name != new.name).then(|| old.name.clone());
            record.old_object = (old.id != new.id).then(|| old.id.clone());
            record.reads = new.reads.clone();
            record
        };
        let mut any = old.name != new.name;
        if any {
            out.push(record(Kind::Rename, new.class));
        }
        let names = old
            .fields
            .keys()
            .chain(new.fields.keys().filter(|k| !old.fields.contains_key(*k)));
        for name in names {
            let (a, b) = (old.fields.get(name), new.fields.get(name));
            if let (Some(a), Some(b)) = (a, b)
                && a.1.same(&b.1)
            {
                continue;
            }
            let class = b.or(a).map_or(Class::Metadata, |f| f.0);
            let value = |f: Option<&(Class, Field)>| f.map(|f| f.1.clone());
            out.push(record(Kind::Modify, class).with(name, value(a), value(b)));
            any = true;
        }

        if old.id != new.id && !any {
            // Lets the history of the object continue under its new ID.
            let id = |o: &Object| Some(Field::Text(o.id.clone()));
            out.push(record(Kind::Modify, Class::Metadata).with("id", id(old), id(new)));
        }
    }
    out
}

/// Sort key that puts `R9` before `R10`.
pub fn natural(name: &str) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    let mut rest = name;
    while !rest.is_empty() {
        let text = rest
            .find(|c: char| c.is_ascii_digit())
            .unwrap_or(rest.len());
        let (word, tail) = rest.split_at(text);
        let digits = tail
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(tail.len());
        let (number, tail) = tail.split_at(digits);
        out.push((word.to_owned(), number.parse().unwrap_or(u64::MAX)));
        rest = tail;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(id: &str, key: Option<&str>, x: i64) -> Object {
        let fields = BTreeMap::from([("x".into(), (Class::Placement, Field::Length(x)))]);
        Object {
            id: id.into(),
            kind: "part",
            name: key.unwrap_or("part").into(),
            class: Class::Functional,
            fields,
            key: key.map(Into::into),
            at: Some((x, 0)),
            reads: vec![],
            summary: None,
        }
    }

    fn summary(old: &[Object], new: &[Object]) -> Vec<String> {
        let records = records("f", &matching(old, new));
        let show = |r: &Record| {
            let field = r.field.as_deref().unwrap_or("");
            format!(
                "{} {} {field}{}",
                r.kind.name(),
                r.object,
                if r.probable { "?" } else { "" }
            )
        };
        records.iter().map(show).collect()
    }

    #[test]
    fn matches_by_id_then_key_then_position() {
        let old = [
            object("a", Some("R1"), 0),
            object("b", Some("R2"), 0),
            object("c", None, 50),
        ];
        assert!(summary(&old, &old).is_empty());
        let new = [
            object("a", Some("R9"), 0),
            object("z", Some("R2"), 7),
            object("y", None, 50),
        ];
        assert_eq!(
            summary(&old, &new),
            ["rename a ", "modify y id?", "modify z x?"]
        );
        let new = [object("n", Some("R3"), 0), object("far", None, 90_000_000)];
        let all = ["delete a ", "delete b ", "delete c ", "add n ", "add far "];
        assert_eq!(summary(&old, &new), all);
    }

    #[test]
    fn ambiguous_keys_do_not_match() {
        let old = [object("a", Some("R?"), 0), object("b", Some("R?"), 0)];
        let new = [object("c", Some("R?"), 0)];
        assert_eq!(summary(&old, &new), ["delete a ", "delete b ", "add c "]);
    }

    #[test]
    fn rounding_is_not_a_change() {
        assert!(summary(&[object("a", None, 10)], &[object("a", None, 11)]).is_empty());
        assert_eq!(
            summary(&[object("a", None, 10)], &[object("a", None, 12)]),
            ["modify a x"]
        );
    }
}
