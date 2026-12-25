//! SolidCraft support: parses designs into objects that the core compares.
//! This never affects what is stored or checked out.

pub mod document;
pub mod expr;
pub mod geometry;

use std::collections::{BTreeMap, HashMap, HashSet};

use antara_core::Result;
use antara_core::change::{Class, Field, Kind, Record};
use antara_core::driver::{Diff, Driver, Source};
use antara_core::model::{Object, matching, records};

use document::{DIMENSION, Document, GEOMETRY, Names, PARAMETER, VALUE, number, objects};

/// Extensions of design files; the second is the older one.
pub const DESIGN: [&str; 2] = [".sc", ".solidcraft"];

/// Field with what an expression amounts to.
const RESULT: &str = "result";

/// The driver for SolidCraft designs.
#[derive(Default)]
pub struct SolidCraft;

/// Reads one side; `None` if the file is not there.
fn read(source: &Source, path: &str) -> Result<Option<std::result::Result<Document, String>>> {
    Ok(source.read(path)?.map(|content| Document::read(&content)))
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

impl Driver for SolidCraft {
    fn version(&self) -> u32 {
        1
    }

    fn handles(&self, path: &str) -> bool {
        DESIGN.iter().any(|extension| path.ends_with(extension))
    }

    fn diff(&self, old: &Source, new: &Source, changed: &[&str]) -> Result<Diff> {
        let mut diff = Diff::default();
        for path in changed {
            match (read(old, path)?.transpose(), read(new, path)?.transpose()) {
                (Ok(a), Ok(b)) => diff.records.extend(compare(path, a, b)),
                (a, b) => {
                    let why = [("old", a.err()), ("new", b.err())];
                    let why = why.into_iter().filter_map(|(side, e)| Some((side, e?)));
                    let why: Vec<String> = why.map(|(s, e)| format!("{s} version: {e}")).collect();
                    diff.failed.push(((*path).to_owned(), why.join("; ")));
                }
            }
        }
        Ok(diff)
    }

    fn same_content(&self, old: &Source, new: &Source, path: &str) -> Result<bool> {
        let (Some(Ok(a)), Some(Ok(mut b))) = (read(old, path)?, read(new, path)?) else {
            return Ok(false);
        };
        b.settle(&a);
        Ok(a == b)
    }

    fn objects(&self, source: &Source, path: &str) -> Result<Vec<Object>> {
        let Some(Ok(document)) = read(source, path)? else {
            return Ok(vec![]);
        };
        let mut names = Names::default();
        names.add(&document);
        Ok(objects(&document, file_name(path), &names))
    }
}

/// Compares two versions of a design.
pub fn compare(path: &str, old: Option<Document>, mut new: Option<Document>) -> Vec<Record> {
    if let (Some(old), Some(new)) = (&old, &mut new) {
        new.settle(old);
    }
    let mut names = Names::default();
    for document in [&new, &old].into_iter().flatten() {
        names.add(document);
    }
    let file = file_name(path);
    let side = |d: &Option<Document>| {
        let all = d.as_ref().map(|d| objects(d, file, &names));
        all.unwrap_or_default()
    };
    let (before, after) = (side(&old), side(&new));
    let matched = matching(&before, &after);
    let mut out = records(path, &matched);
    if let (Some(old), Some(new)) = (&old, &new) {
        if old.format() != new.format() {
            upgraded(&mut out);
        }
        reordered(path, old, new, &after, &mut out);
        results(path, old, new, &after, &mut out);
        solved(&mut out);
    }
    let owners: Vec<_> = [&new, &old]
        .into_iter()
        .flatten()
        .map(Document::owners)
        .collect();
    for record in out.iter_mut().filter(|r| r.object_kind == DIMENSION) {
        if let Some((id, name)) = owners.iter().find_map(|o| o.get(&record.name)) {
            record.about = vec![name.clone(), id.clone()];
        }
    }
    out
}

/// A newer SolidCraft writes out settings that older versions did not have, or
/// left out. Those are counted, but not shown as changes of the design.
fn upgraded(records: &mut [Record]) {
    for record in records.iter_mut().filter(|r| r.kind == Kind::Modify) {
        // An entry such as the material of a body is not a setting.
        let entry = record.object_kind == "design"
            && record.field.as_deref().is_some_and(|f| f.contains('.'));
        if record.old.is_some() != record.new.is_some() && !entry {
            record.class = Class::Metadata;
        }
    }
}

/// Finds features that moved in the timeline: those that are not part of the
/// longest run of features that kept their order.
fn reordered(path: &str, old: &Document, new: &Document, after: &[Object], out: &mut Vec<Record>) {
    let (old, new) = (old.timeline(), new.timeline());
    let place: HashMap<&String, usize> = old.iter().enumerate().map(|(n, id)| (id, n)).collect();
    let common: Vec<(&String, usize)> = new
        .iter()
        .filter_map(|id| place.get(id).map(|n| (id, *n)))
        .collect();
    // Longest increasing subsequence: `ends[n]` is where the best run of
    // length n + 1 ends.
    let mut ends: Vec<usize> = Vec::new();
    let mut before: Vec<Option<usize>> = Vec::new();
    for (at, (_, n)) in common.iter().enumerate() {
        let len = ends.partition_point(|end| common[*end].1 < *n);
        before.push(len.checked_sub(1).map(|l| ends[l]));
        if len == ends.len() {
            ends.push(at);
        } else {
            ends[len] = at;
        }
    }
    let mut kept = HashSet::new();
    let mut at = ends.last().copied();
    while let Some(n) = at {
        kept.insert(common[n].0);
        at = before[n];
    }
    let known: HashMap<&str, &Object> = after.iter().map(|o| (o.id.as_str(), o)).collect();
    let common: HashSet<&String> = common.iter().map(|(id, _)| *id).collect();
    // What each common feature comes after, on one side.
    let follows = |list: &[String]| -> HashMap<String, Field> {
        let mut previous = "first".to_owned();
        let mut out = HashMap::new();
        for id in list.iter().filter(|i| common.contains(i)) {
            let name = known.get(id.as_str()).map_or("", |o| o.name.as_str());
            let next = format!("after {name}");
            let field = Field::Text(std::mem::replace(&mut previous, next));
            out.insert(id.clone(), field);
        }
        out
    };
    let (mut then, mut now) = (follows(&old), follows(&new));
    for id in new
        .iter()
        .filter(|i| common.contains(i) && !kept.contains(i))
    {
        if let Some(object) = known.get(id.as_str()) {
            let class = Class::Functional;
            let record = Record::new(Kind::Modify, class, path, id, object.kind, &object.name);
            out.push(record.with("order", then.remove(id), now.remove(id)));
        }
    }
}

/// Adds what expressions amount to: beside a changed expression, and for
/// parameters that changed because they use others that did.
fn results(path: &str, old: &Document, new: &Document, after: &[Object], out: &mut Vec<Record>) {
    let (before, now) = (old.values(), new.values());
    let (olds, news) = (old.params(), new.params());
    let show = |values: &BTreeMap<String, f64>, unit: &str, name: &str| {
        let text = format!("{} {unit}", number(*values.get(name)?));
        Some(text.trim_end().to_owned())
    };
    let mut edited = HashSet::new();
    for record in out.iter_mut() {
        let param = [PARAMETER, DIMENSION].contains(&record.object_kind.as_str());
        if !param || record.kind != Kind::Modify || record.field.as_deref() != Some(VALUE) {
            continue;
        }
        edited.insert(record.name.clone());
        let old_name = record.old_name.as_ref().unwrap_or(&record.name);
        for (field, params, values, name) in [
            (&mut record.old, &olds, &before, old_name),
            (&mut record.new, &news, &now, &record.name),
        ] {
            if let (Some(Field::Text(text)), Some(param)) = (field, params.get(name))
                && let Some(result) = show(values, &param.unit, name)
                && result != *text
                && text.contains(|c: char| c.is_alphabetic() || "+-*/".contains(c))
                && text.replace(' ', "") != result.replace(' ', "")
            {
                *text = format!("{text} (= {result})");
            }
        }
    }
    for object in after {
        let name = &object.name;
        if ![PARAMETER, DIMENSION].contains(&object.kind) || edited.contains(name) {
            continue;
        }
        let (Some(a), Some(b)) = (olds.get(name), news.get(name)) else {
            continue;
        };
        let (x, y) = (show(&before, &a.unit, name), show(&now, &b.unit, name));
        if let (Some(x), Some(y)) = (x, y)
            && x != y
        {
            let class = Class::Functional;
            let record = Record::new(Kind::Derived, class, path, &object.id, object.kind, name);
            out.push(record.with(RESULT, Some(Field::Text(x)), Some(Field::Text(y))));
        }
    }
}

/// The solved shape of a sketch follows from its curves, constraints and
/// parameters. If one of those changed, the shape is not a change of its own.
fn solved(records: &mut [Record]) {
    let shape = |r: &Record| r.object_kind == "sketch" && r.field.as_deref() == Some(GEOMETRY);
    let values = records.iter().any(|r| {
        [PARAMETER, DIMENSION].contains(&r.object_kind.as_str()) && r.class == Class::Functional
    });
    let edited: HashSet<String> = records
        .iter()
        .filter(|r| r.object_kind == "sketch" && r.class == Class::Functional && !shape(r))
        .map(|r| r.object.clone())
        .collect();
    for record in records.iter_mut().filter(|r| shape(r)) {
        if edited.contains(&record.object) {
            record.class = Class::Metadata;
        } else if values {
            record.kind = Kind::Derived;
        }
    }
}
