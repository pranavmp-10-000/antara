//! STEP support: compares assemblies and the geometry of their bodies.
//! This never affects what is stored or checked out.
//!
//! STEP has no lasting identities, so parts are recognized by name and bodies
//! by what they look like.

pub mod cache;
pub mod model;
pub mod part21;
#[allow(missing_docs)]
pub mod shape;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use antara_core::Result;
use antara_core::change::{Class, Field, Kind, Record};
use antara_core::driver::{Diff, Driver, Source};
use antara_core::model::{Object, matching, records};

use model::{Body, Model, Part, Place, Use};
use shape::{Point, dot, near_point, pair, sub};

/// Extensions of STEP files, in lower case.
const STEP: [&str; 2] = [".step", ".stp"];

/// Field that says that a file was written again with the same geometry.
pub const UNCHANGED: &str = "no geometric change";
/// Field with the number of faces that went and came.
pub const SHAPE: &str = "shape";

/// How many pairs of parts or bodies with other names to compare.
const MAX_GUESSES: usize = 100_000;
/// How many things in the same place to compare.
const MAX_NEAR: usize = 100;
/// Difference in a direction that does not count.
const DIRECTION: f64 = 1e-8;
const NOWHERE: Point = [0.0; 3];

/// The driver for STEP files.
#[derive(Default)]
pub struct Step;

type Side = std::result::Result<Option<Model>, String>;

fn cached(source: &Source, path: &str) -> Option<Model> {
    cache::decode(&source.cached(cache::NAME, path)?)
}

fn keep(source: &Source, path: &str, side: &Side) {
    if let Ok(Some(model)) = side {
        source.cache(cache::NAME, path, &cache::encode(model));
    }
}

fn parse(bytes: Option<Vec<u8>>) -> Side {
    bytes.map(|bytes| model::read(&bytes)).transpose()
}

/// Reads one side.
fn read(source: &Source, path: &str) -> Result<Side> {
    if let Some(model) = cached(source, path) {
        return Ok(Ok(Some(model)));
    }
    let side = parse(source.read(path)?);
    keep(source, path, &side);
    Ok(side)
}

/// Reads both sides, at the same time if neither is in the cache.
fn read_both(old: &Source, new: &Source, path: &str) -> Result<(Side, Side)> {
    if let Some(model) = cached(old, path) {
        return Ok((Ok(Some(model)), read(new, path)?));
    }
    if let Some(model) = cached(new, path) {
        return Ok((read(old, path)?, Ok(Some(model))));
    }
    let (a, b) = (old.read(path)?, new.read(path)?);
    let (a, b) = std::thread::scope(|scope| {
        let a = scope.spawn(|| parse(a));
        let b = parse(b);
        (
            a.join().unwrap_or_else(|_| Err("reading it failed".into())),
            b,
        )
    });
    keep(old, path, &a);
    keep(new, path, &b);
    Ok((a, b))
}

impl Driver for Step {
    fn version(&self) -> u32 {
        2
    }

    fn handles(&self, path: &str) -> bool {
        let path = path.to_ascii_lowercase();
        STEP.iter().any(|extension| path.ends_with(extension))
    }

    fn diff(&self, old: &Source, new: &Source, changed: &[&str]) -> Result<Diff> {
        let mut diff = Diff::default();
        for path in changed {
            match read_both(old, new, path)? {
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

    /// `diff` always has something to say about two versions, so this is only
    /// asked if there is a gap in it.
    fn same_content(&self, _: &Source, _: &Source, _: &str) -> Result<bool> {
        Ok(false)
    }

    fn objects(&self, source: &Source, path: &str) -> Result<Vec<Object>> {
        let Ok(Some(model)) = read(source, path)? else {
            return Ok(vec![]);
        };
        let labels = Labels::of(&model);
        Ok(objects(&model, &labels))
    }
}

/// Name of the `n`th thing called `name`, counted from 1.
fn numbered(name: &str, n: usize) -> String {
    match n {
        1 => name.to_owned(),
        _ => format!("{name} #{n}"),
    }
}

/// What to call each part, body and use; the first part of each is the
/// identity, the second is the key that joins two sides with other names.
#[derive(Default)]
struct Labels {
    parts: Vec<Label>,
    bodies: Vec<Vec<Label>>,
    uses: Vec<Vec<Label>>,
}

#[derive(Default, Clone)]
struct Label {
    name: String,
    key: Option<String>,
}

/// Gives things with the same name different ones.
struct Names<'a> {
    /// Names that things really have, so that none is made up twice.
    real: HashSet<&'a str>,
    count: HashMap<&'a str, usize>,
}

impl<'a> Names<'a> {
    fn new(real: impl IntoIterator<Item = &'a str>) -> Self {
        Names {
            real: real.into_iter().collect(),
            count: HashMap::new(),
        }
    }

    fn next(&mut self, name: &'a str) -> String {
        let n = self.count.entry(name).or_default();
        loop {
            *n += 1;
            let out = numbered(name, *n);
            if *n == 1 || !self.real.contains(out.as_str()) {
                return out;
            }
        }
    }
}

fn label(names: &[&str]) -> Vec<Label> {
    let mut all = Names::new(names.iter().copied());
    let next = names.iter().map(|name| Label {
        name: all.next(name),
        key: None,
    });
    next.collect()
}

/// Labels both sides so that things that belong together have the same name,
/// or the same key if they were renamed. `pairs` has the place on the old side
/// for each new one. `owner` tells the keys of different lists apart.
fn label_both(
    owner: &str,
    old: &[&str],
    new: &[&str],
    pairs: &[Option<usize>],
) -> (Vec<Label>, Vec<Label>) {
    let mut names = Names::new(old.iter().chain(new).copied());
    let mut after: Vec<Label> = new
        .iter()
        .map(|name| Label {
            name: names.next(name),
            key: None,
        })
        .collect();
    let mut before: Vec<Option<Label>> = vec![None; old.len()];
    let mut keys: Vec<Option<String>> = vec![None; old.len()];
    let pairs = pairs.iter().enumerate();
    for (n, at) in pairs.filter_map(|(n, p)| Some((n, (*p)?))) {
        if old[at] == new[n] {
            before[at] = Some(after[n].clone());
        } else {
            keys[at] = Some(format!("pair {owner}/{n}"));
            after[n].key.clone_from(&keys[at]);
        }
    }
    let before = before
        .into_iter()
        .zip(old)
        .zip(keys)
        .map(|((label, name), key)| {
            label.unwrap_or_else(|| Label {
                name: names.next(name),
                key,
            })
        });
    (before.collect(), after)
}

fn part_names(model: &Model) -> Vec<&str> {
    model.parts.iter().map(|p| p.name.as_str()).collect()
}

fn body_names(part: &Part) -> Vec<&str> {
    part.bodies.iter().map(|b| b.name.trim()).collect()
}

fn use_names(part: &Part) -> Vec<&str> {
    part.uses.iter().map(|u| u.name.as_str()).collect()
}

impl Labels {
    fn of(model: &Model) -> Labels {
        Labels {
            parts: label(&part_names(model)),
            bodies: model.parts.iter().map(|p| label(&body_names(p))).collect(),
            uses: model.parts.iter().map(|p| label(&use_names(p))).collect(),
        }
    }
}

/// How to recognize the things that [`align`] pairs.
struct Match<'a, T> {
    /// A number that is about the same if `same` holds.
    key: &'a dyn Fn(&T) -> f64,
    /// Whether nothing changed but for rounding.
    same: &'a dyn Fn(&T, &T) -> bool,
    /// Whether they are the same thing, perhaps with another name or place.
    alike: &'a dyn Fn(&T, &T) -> bool,
}

/// Finds the old counterpart of each new item: first by name, then by what it
/// is like for those whose name is gone. Among several with the same name,
/// equal ones come first, so that adding one does not shift the others.
fn align<T>(
    (old, old_names): (&[T], &[&str]),
    (new, new_names): (&[T], &[&str]),
    by: &Match<T>,
) -> Vec<Option<usize>> {
    let mut out: Vec<Option<usize>> = vec![None; new.len()];
    let mut used = vec![false; old.len()];
    let mut guesses = 0;
    let mut groups: BTreeMap<&str, (Vec<usize>, Vec<usize>)> = BTreeMap::new();
    for (n, name) in old_names.iter().enumerate() {
        groups.entry(name).or_default().0.push(n);
    }
    for (n, name) in new_names.iter().enumerate() {
        groups.entry(name).or_default().1.push(n);
    }
    let mut alike = |a: usize, b: usize| {
        guesses += 1;
        guesses < MAX_GUESSES && (by.alike)(&old[a], &new[b])
    };
    for (before, after) in groups.values() {
        if before.len() > 1 || after.len() > 1 {
            let mut sorted: Vec<(f64, usize)> =
                before.iter().map(|a| ((by.key)(&old[*a]), *a)).collect();
            sorted.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            for b in after {
                let key = (by.key)(&new[*b]);
                let slack = 1e-4 + 1e-8 * key.abs();
                let start = sorted.partition_point(|a| a.0 < key - slack);
                let near = sorted[start..].iter().take_while(|a| a.0 <= key + slack);
                let mut near = near.take(MAX_NEAR);
                if let Some((_, a)) = near.find(|(_, a)| !used[*a] && (by.same)(&old[*a], &new[*b]))
                {
                    (out[*b], used[*a]) = (Some(*a), true);
                }
            }
            for b in after {
                if out[*b].is_none()
                    && let Some(a) = before.iter().find(|a| !used[**a] && alike(**a, *b))
                {
                    (out[*b], used[*a]) = (Some(*a), true);
                }
            }
        }
        let mut rest = before
            .iter()
            .filter(|a| !used[**a])
            .copied()
            .collect::<Vec<_>>();
        rest.reverse();
        for b in after {
            if out[*b].is_none()
                && let Some(a) = rest.pop()
            {
                (out[*b], used[a]) = (Some(a), true);
            }
        }
    }
    for (b, found) in out.iter_mut().enumerate().filter(|(_, f)| f.is_none()) {
        if let Some(a) = (0..old.len()).find(|a| !used[*a] && alike(*a, b)) {
            (*found, used[a]) = (Some(a), true);
        }
    }
    out
}

/// A number that differs for most places.
fn place_key(point: &Point) -> f64 {
    dot(*point, [1.0, 0.618_034, 0.414_214])
}

fn use_key(usage: &Use) -> f64 {
    usage.place.map_or(0.0, |place| place_key(&place[3]))
}

/// How two versions of a body differ.
struct Fit {
    /// How far it moved.
    shift: Point,
    /// The old item for each new one.
    pairs: Vec<Option<usize>>,
    same: bool,
}

fn fit(old: &Body, new: &Body) -> Fit {
    let try_shift = |shift: Point| {
        let pairs = pair(&old.items, &new.items, &shift);
        let same = old.items.len() == new.items.len() && pairs.iter().all(Option::is_some);
        Fit { shift, pairs, same }
    };
    let here = try_shift(NOWHERE);
    let shift = sub(new.center, old.center);
    if here.same || near_point(&old.center, &new.center) {
        return here;
    }
    let moved = try_shift(shift);
    let found = |fit: &Fit| fit.pairs.iter().flatten().count();
    if moved.same || found(&moved) > found(&here) {
        moved
    } else {
        here
    }
}

fn could_be_same(old: &Body, new: &Body) -> bool {
    old.items.len() == new.items.len() && old.kinds == new.kinds
}

/// Whether two bodies are the same, wherever they are.
fn alike(old: &Body, new: &Body) -> bool {
    could_be_same(old, new) && fit(old, new).same
}

fn same_body(old: &Body, new: &Body) -> bool {
    could_be_same(old, new) && near_point(&old.center, &new.center) && alike(old, new)
}

fn same_part(old: &Part, new: &Part) -> bool {
    let bodies = || old.bodies.iter().zip(&new.bodies);
    (old.bodies.len(), old.uses.len()) == (new.bodies.len(), new.uses.len())
        && !(old.bodies.is_empty() && old.uses.is_empty())
        && old
            .uses
            .iter()
            .zip(&new.uses)
            .all(|(a, b)| a.name == b.name)
        && bodies().all(|(a, b)| could_be_same(a, b))
        && bodies().all(|(a, b)| same_body(a, b))
}

fn same_place(old: &Option<Place>, new: &Option<Place>) -> bool {
    match (old, new) {
        (Some(a), Some(b)) => {
            let turned = a[..3].iter().zip(&b[..3]).any(|(a, b)| {
                let by = sub(*a, *b);
                dot(by, by).sqrt() > DIRECTION
            });
            !turned && near_point(&a[3], &b[3])
        }
        (a, b) => a.is_none() && b.is_none(),
    }
}

/// Six decimals without trailing zeros.
fn number(n: f64) -> String {
    let text = format!("{n:.6}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" { "0" } else { text }.to_owned()
}

fn numbers(point: &Point) -> String {
    point.map(number).join(", ")
}

fn position(point: &Point) -> Field {
    Field::Text(format!("({}) mm", numbers(point)))
}

fn rotation([x, y, z, _]: &Place) -> Field {
    let axis = [y[2] - z[1], z[0] - x[2], x[1] - y[0]];
    let sine = dot(axis, axis).sqrt();
    let cosine = x[0] + y[1] + z[2] - 1.0;
    let angle = f64::atan2(sine, cosine).to_degrees();
    if angle < 1e-6 {
        return Field::Text("none".into());
    }
    let axis = shape::unit(axis)
        .filter(|_| sine > 1e-6)
        .unwrap_or_else(|| {
            // Half a turn: the axis is in what the matrix has on its diagonal.
            let half = |n: f64| ((n + 1.0) / 2.0).max(0.0).sqrt();
            let [a, b, c] = [half(x[0]), half(y[1]), half(z[2])];
            if a > 0.5 {
                [a, b.copysign(x[1]), c.copysign(x[2])]
            } else if b > 0.5 {
                [a, b, c.copysign(y[2])]
            } else {
                [a, b, c]
            }
        });
    Field::Text(format!("{}° about ({})", number(angle), numbers(&axis)))
}

/// Name of a body for people.
fn body_name(part: &Label, body: &Label, own: &str) -> String {
    if body.name.is_empty() || own == part.name {
        part.name.clone()
    } else if own.is_empty() {
        format!("{}{}", part.name, body.name)
    } else {
        format!("{}/{}", part.name, body.name)
    }
}

/// Identity of a part.
fn part_id(name: &str) -> String {
    format!("part:{name}")
}

fn objects(model: &Model, labels: &Labels) -> Vec<Object> {
    let mut out = Vec::new();
    for (n, part) in model.parts.iter().enumerate() {
        let own = &labels.parts[n];
        let info = part.info.iter().map(|(name, value)| {
            let class = match *name {
                "number" => Class::Functional,
                _ => Class::Metadata,
            };
            ((*name).to_owned(), (class, Field::Text(value.clone())))
        });
        let object = |id: String, kind, name: String, label: &Label| Object {
            id,
            kind,
            name,
            class: Class::Functional,
            fields: BTreeMap::new(),
            key: label.key.clone(),
            at: None,
            reads: vec![],
            summary: None,
        };
        out.push(Object {
            fields: info.collect(),
            ..object(part_id(&own.name), "part", own.name.clone(), own)
        });
        for (body, label) in part.bodies.iter().zip(&labels.bodies[n]) {
            let mut fields = BTreeMap::new();
            let mut put = |name: &str, class, field| {
                fields.insert(name.to_owned(), (class, field));
            };
            put("faces", Class::Functional, Field::Int(body.faces as i64));
            for (kind, count) in &body.kinds {
                let name = format!("{kind} faces");
                put(&name, Class::Functional, Field::Int(*count as i64));
            }
            if !body.cylinders.is_empty() {
                let all = body.cylinders.iter().map(|(size, count)| {
                    let size = format!("⌀{} mm", number(*size as f64 / 1e6));
                    match count {
                        1 => size,
                        _ => format!("{count} × {size}"),
                    }
                });
                put("cylinders", Class::Functional, Field::List(all.collect()));
            }
            put("closed", Class::Functional, Field::Bool(body.solid));
            if let Some((colour, _)) = &body.style {
                put("colour", Class::Cosmetic, Field::Text(colour.clone()));
            }
            let id = format!("body:{}/{}", own.name, label.name);
            let name = body_name(own, label, body.name.trim());
            let count = body.faces;
            let s = if count == 1 { "" } else { "s" };
            out.push(Object {
                fields,
                reads: vec![part_id(&own.name)],
                summary: Some(format!("{count} face{s}")),
                ..object(id, "body", name, label)
            });
        }
        for (usage, label) in part.uses.iter().zip(&labels.uses[n]) {
            let child = &labels.parts[usage.part].name;
            let mut fields = BTreeMap::from([(
                "part".into(),
                (Class::Functional, Field::Text(child.clone())),
            )]);
            if let Some(place) = &usage.place {
                fields.insert("position".into(), (Class::Placement, position(&place[3])));
                fields.insert("rotation".into(), (Class::Placement, rotation(place)));
            }
            for (name, value) in [
                ("reference designator", &usage.designator),
                ("description", &usage.description),
            ] {
                if !value.trim().is_empty() {
                    let class = match name {
                        "description" => Class::Metadata,
                        _ => Class::Functional,
                    };
                    fields.insert(name.into(), (class, Field::Text(value.clone())));
                }
            }
            let id = format!("occurrence:{}/{}", own.name, label.name);
            out.push(Object {
                fields,
                reads: vec![part_id(&own.name), part_id(child)],
                summary: Some(format!("{child} in {}", own.name)),
                ..object(id, "occurrence", label.name.clone(), label)
            });
        }
    }
    out
}

/// The only part that no other one uses.
fn root(model: &Model) -> Option<usize> {
    let used: BTreeSet<usize> = model
        .parts
        .iter()
        .flat_map(|p| &p.uses)
        .map(|u| u.part)
        .collect();
    let mut roots = (0..model.parts.len()).filter(|n| !used.contains(n));
    roots.next().filter(|_| roots.next().is_none())
}

fn align_parts(old: &Model, new: &Model) -> Vec<Option<usize>> {
    let mut out = vec![None; new.parts.len()];
    let mut used = vec![false; old.parts.len()];
    // From the top down, because parts can share a name but not a place.
    let top = root(old).zip(root(new));
    let mut next: Vec<(usize, usize)> = top.into_iter().collect();
    let name = |(a, b): (usize, usize)| old.parts[a].name == new.parts[b].name;
    while let Some((a, b)) = next.pop() {
        if out[b].is_some() || used[a] {
            continue;
        }
        // The top part is often named after the file.
        if name((a, b)) || (Some((a, b)) == top && !shares_name(old, new, a, b)) {
            (out[b], used[a]) = (Some(a), true);
        }
        let (was, now) = (&old.parts[a], &new.parts[b]);
        let same = |x: &Use, y: &Use| name((x.part, y.part)) && same_place(&x.place, &y.place);
        let uses = align(
            (&was.uses, &use_names(was)),
            (&now.uses, &use_names(now)),
            &Match {
                key: &use_key,
                same: &same,
                alike: &same,
            },
        );
        let uses = uses.iter().zip(&now.uses);
        let pairs = uses.filter_map(|(at, y)| Some((was.uses[(*at)?].part, y.part)));
        next.extend(pairs.filter(|p| name(*p) && out[p.1].is_none() && !used[p.0]));
    }
    // Those that are left.
    let rest_old: Vec<usize> = (0..used.len()).filter(|n| !used[*n]).collect();
    let rest_new: Vec<usize> = (0..out.len()).filter(|n| out[*n].is_none()).collect();
    let (a, b): (Vec<&Part>, Vec<&Part>) = (
        rest_old.iter().map(|n| &old.parts[*n]).collect(),
        rest_new.iter().map(|n| &new.parts[*n]).collect(),
    );
    let x: Vec<&str> = a.iter().map(|p| p.name.as_str()).collect();
    let y: Vec<&str> = b.iter().map(|p| p.name.as_str()).collect();
    let same = |a: &&Part, b: &&Part| same_part(a, b);
    let by = Match {
        key: &|_: &&Part| 0.0,
        same: &same,
        alike: &same,
    };
    for (n, at) in align((&a, &x), (&b, &y), &by).into_iter().enumerate() {
        out[rest_new[n]] = at.map(|at| rest_old[at]);
    }
    out
}

/// Whether one of two parts has a namesake on the other side, so that they are
/// not the same part with another name.
fn shares_name(old: &Model, new: &Model, a: usize, b: usize) -> bool {
    let (was, now) = (&old.parts[a].name, &new.parts[b].name);
    old.parts.iter().any(|p| p.name == *now) || new.parts.iter().any(|p| p.name == *was)
}

/// Whether something on either side has no counterpart.
fn unpaired(old: usize, pairs: &[Option<usize>]) -> bool {
    old != pairs.len() || pairs.iter().any(Option::is_none)
}

/// Compares two versions of a file.
pub fn compare(path: &str, old: Option<Model>, new: Option<Model>) -> Vec<Record> {
    let (old, mut new) = match (old, new) {
        (Some(old), Some(new)) => (old, new),
        (a, b) => {
            let side = |m: Option<Model>| m.map_or(vec![], |m| objects(&m, &Labels::of(&m)));
            let (a, b) = (side(a), side(b));
            return finish(path, &a, &b, vec![]);
        }
    };
    let parts = align_parts(&old, &new);
    let (before, after) = label_both("", &part_names(&old), &part_names(&new), &parts);
    let mut a = Labels::of(&old);
    let mut b = Labels::of(&new);
    (a.parts, b.parts) = (before, after);
    let old_names: Vec<String> = a.parts.iter().map(|l| l.name.clone()).collect();

    let mut extra = Vec::new();
    // Whether things came, went or changed so that the places of others in the
    // file say nothing.
    let mut reshaped = unpaired(old.parts.len(), &parts);
    for (n, at) in parts
        .iter()
        .enumerate()
        .filter_map(|(n, p)| Some((n, (*p)?)))
    {
        let (part, was) = (&mut new.parts[n], &old.parts[at]);
        let owner = n.to_string();
        let bodies = align(
            (&was.bodies, &body_names(was)),
            (&part.bodies, &body_names(part)),
            &Match {
                key: &|b: &Body| place_key(&b.center),
                same: &same_body,
                alike: &alike,
            },
        );
        (a.bodies[at], b.bodies[n]) =
            label_both(&owner, &body_names(was), &body_names(part), &bodies);
        reshaped |= unpaired(was.bodies.len(), &bodies);
        for (m, before) in bodies
            .iter()
            .enumerate()
            .filter_map(|(m, p)| Some((m, (*p)?)))
        {
            let (own, label) = (&b.parts[n], &b.bodies[n][m]);
            let body = &mut part.bodies[m];
            let id = format!("body:{}/{}", own.name, label.name);
            let name = body_name(own, label, body.name.trim());
            let found = compare_body(path, &id, &name, &was.bodies[before], body);
            reshaped |= found.iter().any(|r| r.field.as_deref() == Some(SHAPE));
            extra.extend(found);
        }
        let same =
            |x: &Use, y: &Use| parts[y.part] == Some(x.part) && same_place(&x.place, &y.place);
        let uses = align(
            (&was.uses, &use_names(was)),
            (&part.uses, &use_names(part)),
            &Match {
                key: &use_key,
                same: &same,
                alike: &same,
            },
        );
        (a.uses[at], b.uses[n]) = label_both(&owner, &use_names(was), &use_names(part), &uses);
        reshaped |= unpaired(was.uses.len(), &uses);
        for (m, before) in uses
            .iter()
            .enumerate()
            .filter_map(|(m, p)| Some((m, (*p)?)))
        {
            let (x, y) = (&was.uses[before], &mut part.uses[m]);
            if same_place(&x.place, &y.place) {
                y.place = x.place;
            } else if x.place.is_none() || y.place.is_none() {
                // The fields show the side that is known.
            } else if let (Some(p), Some(q)) = (&x.place, &y.place)
                && position(&p[3]) == position(&q[3])
                && rotation(p) == rotation(q)
            {
                // Too little to see in the numbers, but not nothing.
                let label = &b.uses[n][m].name;
                let id = format!("occurrence:{}/{label}", b.parts[n].name);
                let class = Class::Placement;
                let record = Record::new(Kind::Modify, class, path, &id, "occurrence", label);
                let digest = |p: &Place| Some(Field::Digest(format!("{p:?}")));
                extra.push(record.with("rotation", digest(p), digest(q)));
            }
        }
    }

    // What belongs to a renamed part belongs to its new name on both sides.
    let renamed: Vec<(usize, String)> = parts
        .iter()
        .enumerate()
        .filter_map(|(n, at)| Some(((*at)?, b.parts[n].name.clone())))
        .collect();
    for (at, name) in renamed {
        a.parts[at].name = name;
    }
    let mut before = objects(&old, &a);
    let ids = old.parts.iter().enumerate().map(|(n, _)| {
        let now = part_id(&a.parts[n].name);
        (now, old_names[n].clone(), a.parts[n].key.is_some())
    });
    let ids: HashMap<String, String> = ids
        .filter(|(_, _, moved)| *moved)
        .map(|(now, was, _)| (now, was))
        .collect();
    for object in before.iter_mut().filter(|o| o.kind == "part") {
        if let Some(was) = ids.get(&object.id) {
            object.id = part_id(was);
            object.name.clone_from(was);
        }
    }
    let after = objects(&new, &b);
    let mut out = finish(path, &before, &after, extra);
    for record in &mut out {
        // The name of a body has no meaning outside the file.
        if record.kind == Kind::Rename && record.object_kind == "body" {
            record.class = Class::Metadata;
        }
    }
    compare_other(path, &old, &new, reshaped, &mut out);
    if !out.iter().any(|r| r.class <= Class::Placement) {
        let record = Record::new(
            Kind::Derived,
            Class::Metadata,
            path,
            "geometry",
            "geometry",
            path,
        );
        out.push(record.with(UNCHANGED, None, None));
    }
    out
}

/// Records for objects and their fields, with the parts they belong to.
/// `extra` has more records about objects in `after`.
fn finish(path: &str, before: &[Object], after: &[Object], mut extra: Vec<Record>) -> Vec<Record> {
    let mut out = records(path, &matching(before, after));
    if !extra.is_empty() {
        let reads: HashMap<&str, &Vec<String>> =
            after.iter().map(|o| (o.id.as_str(), &o.reads)).collect();
        for record in &mut extra {
            if let Some(reads) = reads.get(record.object.as_str()) {
                record.reads.clone_from(reads);
            }
        }
        out.append(&mut extra);
    }
    for record in &mut out {
        // Lets the history of a part include its bodies and where it is used.
        // The assembly that uses it comes first and is left out.
        let owned = matches!(record.object_kind.as_str(), "body" | "occurrence");
        if let Some(part) = record.reads.last().filter(|_| owned) {
            let name = part.trim_start_matches("part:").to_owned();
            record.about = vec![name, part.clone()];
        }
    }
    out
}

/// Compares the geometry and looks of a body. Numbers that only differ by
/// rounding are made equal.
fn compare_body(path: &str, id: &str, name: &str, old: &Body, new: &mut Body) -> Vec<Record> {
    let mut out = Vec::new();
    let record = |class| Record::new(Kind::Modify, class, path, id, "body", name);
    let fit = fit(old, new);
    if fit.same {
        new.cylinders.clone_from(&old.cylinders);
        if !near_point(&fit.shift, &NOWHERE) {
            let (from, to) = (position(&old.center), position(&new.center));
            out.push(record(Class::Placement).with("position", Some(from), Some(to)));
        }
    } else {
        let kept = fit.pairs[..new.faces].iter().flatten().count();
        let count = |all: usize| Some(Field::Int((all - kept) as i64));
        let (from, to) = (count(old.faces), count(new.faces));
        out.push(record(Class::Functional).with(SHAPE, from, to));
    }
    let digest = |n: u64| Some(Field::Digest(format!("{n:x}")));
    if let (Some(a), Some(b)) = (&old.style, &new.style)
        && a.0 == b.0
        && a.1 != b.1
    {
        out.push(record(Class::Cosmetic).with("appearance", digest(a.1), digest(b.1)));
    }
    let faces = fit.pairs[..new.faces].iter().enumerate();
    let mut painted = faces.filter_map(|(n, at)| {
        let (a, b) = (old.face_styles.get(&(*at)?), new.face_styles.get(&n));
        (a != b).then(|| (a.copied().unwrap_or(0), b.copied().unwrap_or(0)))
    });
    if let Some((a, b)) = painted.next() {
        out.push(record(Class::Cosmetic).with("face colours", digest(a), digest(b)));
    }
    out
}

/// Reports changes of what is not understood, by type.
fn compare_other(path: &str, old: &Model, new: &Model, reshaped: bool, out: &mut Vec<Record>) {
    let none = vec![];
    let kinds: BTreeSet<&String> = old.other.keys().chain(new.other.keys()).collect();
    for kind in kinds {
        let side = |m: &'_ Model| m.other.get(kind).unwrap_or(&none).clone();
        let (a, b) = (side(old), side(new));
        // Which face something refers to is only known by its place in the
        // file, which says nothing once faces came or went.
        let loose = |all: &[(u64, u64)]| all.iter().map(|h| h.0).collect::<Vec<_>>();
        if a == b || (reshaped && loose(&a) == loose(&b)) {
            continue;
        }
        let id = format!("data:{kind}");
        let record = Record::new(Kind::Modify, Class::Functional, path, &id, "data", kind);
        out.push(if a.len() == b.len() {
            let digest = |all: &[(u64, u64)]| Some(Field::Digest(format!("{all:x?}")));
            record.with("content", digest(&a), digest(&b))
        } else {
            let count = |all: &[(u64, u64)]| Some(Field::Int(all.len() as i64));
            record.with("count", count(&a), count(&b))
        });
    }
}
