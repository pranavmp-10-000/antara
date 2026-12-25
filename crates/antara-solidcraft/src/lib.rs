//! SolidCraft support: parses designs into objects that the core compares.
//! This never affects what is stored or checked out.

pub mod document;
pub mod expr;
pub mod geometry;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use antara_core::Result;
use antara_core::change::{Class, Field, Kind, Record};
use antara_core::driver::{Diff, Driver, Source};
use antara_core::model::{Matching, Object, matching, records};

use expr::Values;

use document::{DIMENSION, Document, EXACT, GEOMETRY, Names, PARAMETER, VALUE, number, objects};

/// Extensions of design files; the second is the older one.
pub const DESIGN: [&str; 2] = [".sc", ".solidcraft"];

/// Field with what an expression amounts to.
const RESULT: &str = "result";
/// Field of a parameter whose value Antara cannot tell, but which uses another
/// one that changed.
pub const UNKNOWN: &str = "depends on";

/// The driver for SolidCraft designs.
#[derive(Default)]
pub struct SolidCraft;

impl SolidCraft {
    /// Old and new names of the bodies that were renamed.
    pub fn renamed_bodies(
        old: &Source,
        new: &Source,
        path: &str,
    ) -> Result<BTreeMap<String, String>> {
        Ok(match (read(old, path)?, read(new, path)?) {
            (Some(Ok(old)), Some(Ok(new))) => old.renamed_bodies(&new),
            _ => BTreeMap::new(),
        })
    }

    /// Whether a design was saved without the bodies of the designs it links
    /// to.
    pub fn leaves_out_bodies(source: &Source, path: &str) -> Result<bool> {
        let document = read(source, path)?.and_then(std::result::Result::ok);
        Ok(document.is_some_and(|d| d.leaves_out_bodies()))
    }
}

/// Reads one side; `None` if the file is not there.
fn read(source: &Source, path: &str) -> Result<Option<std::result::Result<Document, String>>> {
    Ok(source.content(path)?.map(|content| match content.whole() {
        Some(bytes) => Document::read(bytes),
        None => Document::from_archive(&content.archive().ok_or("damaged archive")?),
    }))
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

impl Driver for SolidCraft {
    fn version(&self) -> u32 {
        4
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
        let mut all = objects(&document, file_name(path), &names);
        for object in &mut all {
            object.fields.retain(|name, _| !name.ends_with(EXACT));
        }
        Ok(all)
    }
}

/// Compares two versions of a design.
pub fn compare(path: &str, mut old: Option<Document>, mut new: Option<Document>) -> Vec<Record> {
    let mut bodies = BTreeMap::new();
    if let (Some(old), Some(new)) = (&mut old, &mut new) {
        bodies = old.renamed_bodies(new);
        old.rename_bodies(&bodies);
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
    let (mut before, mut after) = (side(&old), side(&new));
    if names.full.get() {
        names.coarse.set(true);
        (before, after) = (side(&old), side(&new));
    }
    // Every record would repeat them; the first one of an object is enough.
    let mut reads: HashMap<String, Vec<String>> = HashMap::new();
    for object in before.iter_mut().chain(&mut after) {
        // Those of the new side, even if there are none any more.
        reads.insert(object.id.clone(), std::mem::take(&mut object.reads));
    }
    let matched = matching(&before, &after);
    let mut out = exact(records(path, &matched), &matched);
    if let (Some(old), Some(new)) = (&old, &new) {
        if old.format() != new.format() {
            upgraded(&mut out);
        }
        let ids = matched.pairs.iter().filter(|p| p.old.id != p.new.id);
        let ids = ids
            .map(|p| (p.old.id.as_str(), p.new.id.as_str()))
            .collect();
        reordered(path, old, new, &ids, &after, &mut out);
        let changed = results(path, old, new, &after, &mut out);
        solved(old, new, &reads, &changed, &mut out);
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
    for record in &mut out {
        if let Some(reads) = reads.remove(&record.object) {
            record.reads = reads;
        }
    }
    for (old, new) in bodies {
        let id = |name: &str| format!("body:{name}");
        let mut record = Record::new(
            Kind::Rename,
            Class::Functional,
            path,
            &id(&new),
            "body",
            &new,
        );
        record.old_object = Some(id(&old));
        record.old_name = Some(old);
        out.push(record);
    }
    out
}

/// Turns changes of exact values into changes of the fields that they belong
/// to, if those look the same on both sides.
fn exact(mut records: Vec<Record>, matched: &Matching) -> Vec<Record> {
    let is_exact = |r: &Record| r.field.as_deref().is_some_and(|f| f.ends_with(EXACT));
    if !records.iter().any(is_exact) {
        return records;
    }
    let key = |r: &Record| (r.object_kind.clone(), r.object.clone());
    let shown: HashSet<_> = records
        .iter()
        .filter(|r| !is_exact(r))
        .filter_map(|r| Some((key(r), r.field.clone()?)))
        .collect();
    let pairs: HashMap<_, _> = matched
        .pairs
        .iter()
        .map(|p| ((p.new.kind.to_owned(), p.new.id.clone()), p))
        .collect();
    records.retain_mut(|r| {
        if !is_exact(r) {
            return true;
        }
        let field = r.field.take().unwrap_or_default();
        let field = field.trim_end_matches(EXACT).to_owned();
        if shown.contains(&(key(r), field.clone())) {
            return false;
        }
        if let Some(pair) = pairs.get(&key(r)) {
            // A side without one is exact as it is shown.
            let value = |o: &Object| o.fields.get(&field).map(|f| f.1.clone());
            r.old = r.old.take().or_else(|| value(pair.old));
            r.new = r.new.take().or_else(|| value(pair.new));
        }
        r.field = Some(field);
        true
    });
    records
}

/// A newer SolidCraft writes out settings that older versions did not have, or
/// left out. Those are counted, but not shown as changes of the design.
fn upgraded(records: &mut [Record]) {
    for record in records.iter_mut().filter(|r| r.kind == Kind::Modify) {
        // An entry such as the material of a body is not a setting.
        let entry = record.object_kind == "design"
            && record.field.as_deref().is_some_and(|f| f.contains('.'));
        // Not settings, whatever else happened in the same save.
        let edit = matches!(record.field.as_deref(), Some("suppressed" | "marker"));
        if record.old.is_some() != record.new.is_some() && !entry && !edit {
            record.class = Class::Metadata;
        }
    }
}

/// Finds features that moved in the timeline: those that are not part of the
/// longest run of features that kept their order.
fn reordered(
    path: &str,
    old: &Document,
    new: &Document,
    ids: &HashMap<&str, &str>,
    after: &[Object],
    out: &mut Vec<Record>,
) {
    let (mut old, new) = (old.timeline(), new.timeline());
    // Features that were made again have another number.
    for id in &mut old {
        if let Some(new) = ids.get(id.as_str()) {
            *id = (*new).to_owned();
        }
    }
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
            let mut record = Record::new(Kind::Modify, class, path, id, object.kind, &object.name);
            record.probable = ids.values().any(|new| new == id);
            out.push(record.with("order", then.remove(id), now.remove(id)));
        }
    }
}

/// Adds what expressions amount to: beside a changed expression, and for
/// parameters that changed because they use others that did. Returns all
/// parameters whose value changed, or may have.
fn results(
    path: &str,
    old: &Document,
    new: &Document,
    after: &[Object],
    out: &mut Vec<Record>,
) -> BTreeSet<String> {
    let (before, now) = (old.values(), new.values());
    let (olds, news) = (old.params(), new.params());
    let show = |values: &Values, unit: &str, name: &str| {
        let text = format!("{} {unit}", number(*values.known.get(name)?));
        Some(text.trim_end().to_owned())
    };
    let is_param = |kind: &str| [PARAMETER, DIMENSION].contains(&kind);
    let mut edited = HashSet::new();
    // By their name on the new side.
    let mut old_names: HashMap<String, String> = HashMap::new();
    for record in out.iter_mut().filter(|r| is_param(&r.object_kind)) {
        if let Some(name) = &record.old_name {
            old_names.insert(record.name.clone(), name.clone());
        }
        if record.kind != Kind::Modify || record.field.as_deref() != Some(VALUE) {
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
                && text.contains(|c: char| c.is_alphabetic() || "+-*/".contains(c))
                && text.replace(' ', "") != result.replace(' ', "")
            {
                *text = format!("{text} (= {result})");
            }
        }
    }
    let known: HashMap<&str, &Object> = after
        .iter()
        .filter(|o| is_param(o.kind))
        .map(|o| (o.name.as_str(), o))
        .collect();
    let mut changed = BTreeSet::new();
    for name in &now.order {
        let old_name = old_names.get(name).unwrap_or(name);
        let (Some(b), Some(object)) = (news.get(name), known.get(name.as_str())) else {
            continue;
        };
        let Some(a) = olds.get(old_name) else {
            changed.insert(name.clone());
            continue;
        };
        let (x, y) = (show(&before, &a.unit, old_name), show(&now, &b.unit, name));
        let cause = now.uses[name].iter().find(|used| changed.contains(*used));
        let units = "the units of the design".to_owned();
        let cause = cause.or((old.units() != new.units()).then_some(&units));
        let certain = x.is_some() && y.is_some();
        let same = if certain {
            x == y
        } else {
            a == b && cause.is_none()
        };
        if same {
            continue;
        }
        changed.insert(name.clone());
        if edited.contains(name) {
            continue;
        }
        let mut record = |field: &str, old, new| {
            let class = Class::Functional;
            let record = Record::new(Kind::Derived, class, path, &object.id, object.kind, name);
            out.push(record.with(field, old, new));
        };
        match cause {
            _ if certain => record(RESULT, x.map(Field::Text), y.map(Field::Text)),
            Some(cause) => record(UNKNOWN, None, Some(Field::Text(cause.clone()))),
            None => {}
        }
    }
    changed
}

/// Decides what the record about the shape of a sketch means.
///
/// If curves or constraints only came or went, the lists of them say so
/// already. If points or curves moved, that is a change even if there are
/// others in the same sketch; it can be the result of a parameter only if one
/// that the sketch depends on changed.
fn solved(
    old: &Document,
    new: &Document,
    reads: &HashMap<String, Vec<String>>,
    changed: &BTreeSet<String>,
    out: &mut [Record],
) {
    let shape = |r: &Record| r.object_kind == "sketch" && r.field.as_deref() == Some(GEOMETRY);
    if !out.iter().any(shape) {
        return;
    }
    let listed: HashSet<String> = out
        .iter()
        .filter(|r| matches!(r.field.as_deref(), Some("curves" | "constraints")))
        .map(|r| r.object.clone())
        .collect();
    // Features that a changed parameter reaches, in the order of the timeline.
    let named = new.named_params();
    let mut reached: HashSet<String> = HashSet::new();
    for id in new.timeline() {
        let direct = named.get(&id).is_some_and(|n| !n.is_disjoint(changed));
        let through = reads
            .get(id.as_str())
            .is_some_and(|r| r.iter().any(|f| reached.contains(f)));
        if direct || through {
            reached.insert(id);
        }
    }
    let (before, now) = (old.shapes(), new.shapes());
    for record in out.iter_mut().filter(|r| shape(r)) {
        let id = record.old_object.as_ref().unwrap_or(&record.object);
        let moved = match (before.get(id), now.get(&record.object)) {
            (Some(a), Some(b)) => a.moved(b),
            _ => true,
        };
        if !moved && listed.contains(&record.object) {
            record.class = Class::Metadata;
        } else if reached.contains(&record.object) {
            record.kind = Kind::Derived;
        }
    }
}
