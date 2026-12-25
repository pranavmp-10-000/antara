//! Reads a design file and turns the document in it into objects.
//!
//! SolidCraft adds fields almost weekly, so nothing here depends on knowing
//! them all: every key of the document becomes a field of some object, and the
//! known ones only get a better name or class.

use std::cell::Cell;
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashSet};

use antara_core::Hash;
use antara_core::archive::Archive;
use antara_core::change::{Class, Field};
use antara_core::model::Object;
use antara_core::store::content_hash;
use serde_json::{Map, Value};

use crate::expr::{self, Param, Values};

/// Largest document that is read; SolidCraft has the same limit.
const MAX_DOCUMENT: usize = 256 << 20;
/// Largest total size of the other members that are read.
const MAX_OTHERS: usize = 1 << 30;
/// Longer texts are only compared, not shown.
const MAX_TEXT: usize = 200;

/// Longer names inside a path are cut.
const MAX_NAME: usize = 64;
/// Longer names and identities of objects are cut; every change repeats them.
const MAX_LABEL: usize = 200;
/// Longer paths do not name a field; the thing they lead to is compared as a
/// whole. So is the rest of a design whose paths take more than this together:
/// a long key around many values would take the product of the two.
const MAX_PATH: usize = 300;
const MAX_PATHS: usize = 64 << 20;

/// Keys that SolidCraft keeps for itself, or that describe the design without
/// changing it.
const METADATA: &[&str] = &[
    "browser_groups",
    "deleted_feature_names",
    "favorites",
    "first_box_picks",
    "format",
    "format_pending",
    "kernel",
    "metadata",
    "name",
    "next_component_color_index",
    "next_id",
    "param_comments",
    "pieces_named_before",
    "reserved_body_names",
    "timeline_groups",
    "user_parameter_groups",
];

/// Keys that only change how the design looks.
const COSMETIC: &[&str] = &[
    "appearances",
    "canvases",
    "drawing_parts",
    "drawings",
    "edgeless_bodies",
    "named_views",
    "render",
    "triangle_edge_bodies",
    "visibility",
];

/// Names that a feature gives, not what it does.
const FEATURE_METADATA: &[&str] = &[
    "body_names",
    "name_kept_by",
    "param_names",
    "requested_body_names",
];

/// What a file says, apart from caches.
#[derive(Debug, Clone, PartialEq)]
pub struct Document {
    /// The parametric document.
    pub root: Map<String, Value>,
    /// The other JSON members that describe the design, such as drawings.
    pub drawings: BTreeMap<String, Value>,
    /// Hash of every other member.
    pub others: BTreeMap<String, Hash>,
}

/// Whether SolidCraft or a plugin writes a member afresh with every save.
fn is_cache(name: &str) -> bool {
    let mut parts = name.split('/');
    match parts.next() {
        Some("cache") => true,
        Some("plugins") => parts.nth(1) == Some("cache"),
        _ => false,
    }
}

impl Document {
    /// Reads a container or a plain JSON design.
    pub fn read(content: &[u8]) -> Result<Document, String> {
        if content.starts_with(b"PK") {
            Document::from_archive(&Archive::open(content).ok_or("damaged archive")?)
        } else {
            Document::parse(content, BTreeMap::new(), BTreeMap::new())
        }
    }

    /// Reads a container.
    pub fn from_archive(archive: &Archive) -> Result<Document, String> {
        let mut drawings = BTreeMap::new();
        let mut others = BTreeMap::new();
        let mut left = MAX_OTHERS;
        for name in archive.names() {
            if is_cache(name) || name == "document.json" {
                continue;
            }
            let member = archive.read(name, left);
            let member = member.ok_or_else(|| format!("{name} is damaged or too large"))?;
            left -= member.len();
            let drawing = name.starts_with("drawings/") && name.ends_with(".json");
            match drawing.then(|| serde_json::from_slice(&member)) {
                Some(Ok(value)) => drop(drawings.insert(name.to_owned(), value)),
                _ => drop(others.insert(name.to_owned(), content_hash(&member))),
            }
        }
        let document = archive.read("document.json", MAX_DOCUMENT);
        let document = document.ok_or("document.json is missing, damaged or too large")?;
        Document::parse(&document, drawings, others)
    }

    fn parse(
        text: &[u8],
        drawings: BTreeMap<String, Value>,
        others: BTreeMap<String, Hash>,
    ) -> Result<Document, String> {
        let root = serde_json::from_slice(text).map_err(|e| format!("not a design: {e}"))?;
        let Value::Object(root) = root else {
            return Err("not a design".into());
        };
        let format = root.get("format").and_then(Value::as_str);
        let known = |f: &str| {
            ["solidcraft/", "solvecraft/"].iter().any(|p| {
                f.strip_prefix(p)
                    .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()))
            })
        };
        if !format.is_some_and(known) || !root.get("features").is_some_and(Value::is_array) {
            return Err("not a SolidCraft design".into());
        }
        Ok(Document {
            root,
            drawings,
            others,
        })
    }

    /// The format version.
    pub fn format(&self) -> &str {
        text(&self.root, "format")
    }

    /// The unit of its lengths.
    pub fn units(&self) -> &str {
        text(&self.root, "units")
    }

    fn list(&self, key: &str) -> impl Iterator<Item = &Map<String, Value>> {
        let list = self.root.get(key).and_then(Value::as_array);
        list.into_iter().flatten().filter_map(Value::as_object)
    }

    /// Identities of the features in the order of the timeline.
    pub fn timeline(&self) -> Vec<String> {
        self.list("features").map(feature_id).collect()
    }

    /// The parameters with their expressions.
    pub fn params(&self) -> BTreeMap<String, Param> {
        let param = |p: &Map<String, Value>| {
            let (expr, unit) = (text(p, "expr").to_owned(), text(p, "unit").to_owned());
            (text(p, "name").to_owned(), Param { expr, unit })
        };
        self.list("params").map(param).collect()
    }

    /// Identity and name of the sketch that each dimension is in.
    pub fn owners(&self) -> BTreeMap<String, (String, String)> {
        let mut out = BTreeMap::new();
        for feature in self.list("features") {
            let constraints = feature.get("sketch").and_then(|s| s.get("constraints"));
            for constraint in constraints.and_then(Value::as_array).into_iter().flatten() {
                if let Some(param) = constraint.get("param").and_then(Value::as_str) {
                    let owner = (feature_id(feature), short(text(feature, "name")));
                    out.insert(param.to_owned(), owner);
                }
            }
        }
        out
    }

    /// The parameters, evaluated.
    pub fn values(&self) -> Values {
        expr::evaluate(&self.params(), text(&self.root, "units"))
    }

    /// The parameters that the text in each feature names.
    pub fn named_params(&self) -> BTreeMap<String, BTreeSet<String>> {
        let params = self.params();
        let mut out = BTreeMap::new();
        for feature in self.list("features") {
            let mut names = BTreeSet::new();
            for (key, value) in feature {
                params_in(key, value, &params, &mut names);
            }
            out.insert(feature_id(feature), names);
        }
        out
    }

    /// The points, curves and constraints of each sketch by identity.
    pub fn shapes(&self) -> BTreeMap<String, Shape> {
        let sketch = |f: &Map<String, Value>| {
            let content = f.get("sketch")?.as_object()?;
            Some((feature_id(f), Shape::of(content)))
        };
        self.list("features").filter_map(sketch).collect()
    }

    /// Whether bodies of other designs were left out of the file.
    pub fn leaves_out_bodies(&self) -> bool {
        self.root.get("linked_bodies_left_out") == Some(&Value::Bool(true))
    }

    /// Takes over numbers from `other` that only differ by the noise of a
    /// solver, so that they do not count as changes.
    /// Across versions of the format, neither does the `?` that marks a name
    /// from before version 14.
    pub fn settle(&mut self, other: &Document) {
        let marks = self.format() != other.format();
        for (key, value) in &mut self.root {
            if let Some(old) = other.root.get(key) {
                settle(value, old, marks);
            }
        }
        for (name, value) in &mut self.drawings {
            if let Some(old) = other.drawings.get(name) {
                settle(value, old, marks);
            }
        }
    }
}

fn text<'a>(map: &'a Map<String, Value>, key: &str) -> &'a str {
    map.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn feature_id(feature: &Map<String, Value>) -> String {
    let id = id_of(feature).unwrap_or_default();
    cut(&format!("feature:{id}"), MAX_LABEL)
}

/// The ID of an entry of a list, or its name if it has none.
fn id_of(entry: &Map<String, Value>) -> Option<String> {
    match entry.get("id").or_else(|| entry.get("name"))? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// The entries by ID, if all of them have one and none is there twice.
fn by_id(list: &[Value]) -> Option<BTreeMap<String, &Value>> {
    let mut out = BTreeMap::new();
    for value in list {
        out.insert(id_of(value.as_object()?)?, value);
    }
    (out.len() == list.len()).then_some(out)
}

fn settle(new: &mut Value, old: &Value, marks: bool) {
    match (new, old) {
        (Value::String(a), Value::String(b)) => {
            if marks && a.contains('?') && a.replace('?', "") == b.replace('?', "") {
                a.clone_from(b);
            }
        }
        (Value::Number(a), Value::Number(b)) => {
            if let (Some(x), Some(y)) = (a.as_f64(), b.as_f64())
                && (x - y).abs() <= (1e-9 * x.abs().max(y.abs())).max(1e-12)
                && (a.is_f64() || b.is_f64())
            {
                *a = b.clone();
            }
        }
        (Value::Object(new), Value::Object(old)) => {
            for (key, value) in new {
                if let Some(old) = old.get(key) {
                    settle(value, old, marks);
                }
            }
        }
        (Value::Array(new), Value::Array(old)) => {
            let before = by_id(old).filter(|_| by_id(new).is_some());
            if let Some(before) = before {
                for value in new {
                    let id = value.as_object().and_then(id_of);
                    if let Some(old) = id.and_then(|id| before.get(&id).copied()) {
                        settle(value, old, marks);
                    }
                }
            } else if new.len() == old.len() {
                for (value, old) in new.iter_mut().zip(old) {
                    settle(value, old, marks);
                }
            }
        }
        _ => {}
    }
}

/// The points, curves and constraints of a sketch. They refer to each other by
/// place in a list; here, by identity.
#[derive(Default)]
pub struct Shape {
    entries: BTreeMap<String, Value>,
    /// Points that no curve uses, such as the centre of a hole.
    loose: BTreeSet<String>,
    /// What should be a list but is not.
    odd: Vec<Value>,
    /// The content of the constraints that read the same in the list of them.
    /// One that is made again has another ID, and can have other settings.
    same: BTreeMap<String, Vec<String>>,
}

impl Shape {
    fn of(sketch: &Map<String, Value>) -> Shape {
        let list = |key: &str| {
            let list = sketch.get(key).and_then(Value::as_array);
            list.map_or(&[][..], Vec::as_slice)
        };
        let (points, curves) = (list("points"), list("curves"));
        let mut out = Shape::default();
        let lists = ["points", "curves", "constraints"];
        let lists = lists.iter().filter_map(|key| sketch.get(*key));
        out.odd = lists.filter(|v| !v.is_array()).cloned().collect();
        let mut used = HashSet::new();
        for (kind, entries) in [
            ("point", points),
            ("curve", curves),
            ("constraint", list("constraints")),
        ] {
            for (n, entry) in entries.iter().enumerate() {
                let mut entry = entry.clone();
                let id = entry.as_object().and_then(id_of).unwrap_or(n.to_string());
                let text = entry.as_object().map(|c| describe(c, points, curves));
                if let Value::Object(map) = &mut entry {
                    // The value of a dimension comes from its parameter, or is
                    // only measured.
                    if map.contains_key("param") || map.get("driven") == Some(&Value::Bool(true)) {
                        map.remove("value");
                    }
                    for (key, value) in map {
                        if (kind, key.as_str()) == ("constraint", "directions") {
                            // Each is a line and a vector, or nothing.
                            for pair in value.as_array_mut().into_iter().flatten() {
                                if let Some(line) = pair.get_mut(0) {
                                    *line = name_at(curves, line);
                                }
                            }
                            continue;
                        }
                        let list = match (kind, key.as_str()) {
                            ("curve", "a" | "b" | "c" | "m" | "apex" | "pts" | "handles") => points,
                            ("constraint", "p" | "q" | "center") => points,
                            ("constraint", "a" | "b" | "c" | "l") => curves,
                            _ => continue,
                        };
                        let at = value
                            .as_array()
                            .map_or(std::slice::from_ref(value), Vec::as_slice);
                        let ids: Vec<Value> = at.iter().map(|at| name_at(list, at)).collect();
                        if kind == "curve" {
                            used.extend(ids.iter().filter_map(Value::as_str).map(str::to_owned));
                        }
                        *value = Value::Array(ids);
                    }
                }
                if let Some(text) = text.filter(|_| kind == "constraint") {
                    let mut content = entry.clone();
                    if let Value::Object(map) = &mut content {
                        map.remove("id");
                    }
                    out.same.entry(text).or_default().push(content.to_string());
                }
                let mut key = format!("{kind} {id}");
                while out.entries.contains_key(&key) {
                    key.push('\'');
                }
                out.entries.insert(key, entry);
            }
        }
        out.same.values_mut().for_each(|all| all.sort());
        for point in points.iter().filter_map(Value::as_object).filter_map(id_of) {
            if !used.contains(&point) {
                out.loose.insert(point);
            }
        }
        out
    }

    /// Whether something that both have is not the same, or something came or
    /// went that the lists of curves and constraints do not show.
    pub fn moved(&self, new: &Shape) -> bool {
        let both =
            |(key, value): (&String, &Value)| new.entries.get(key).is_some_and(|v| v != value);
        let lone = |a: &Shape, b: &Shape| {
            let gone = |id: &&String| !b.entries.contains_key(&format!("point {id}"));
            a.loose.iter().any(|id| gone(&id))
        };
        let other =
            |(text, all): (&String, &Vec<String>)| new.same.get(text).is_some_and(|b| b != all);
        self.same.iter().any(other)
            || self.odd != new.odd
            || self.entries.iter().any(both)
            || lone(self, new)
            || lone(new, self)
    }
}

/// The ID of the entry at a place in a list, or the place if there is none.
fn name_at(list: &[Value], at: &Value) -> Value {
    let n = at.as_u64().and_then(|n| usize::try_from(n).ok());
    let id = n.and_then(|n| list.get(n)?.as_object().and_then(id_of));
    id.map_or_else(|| at.clone(), Value::String)
}

/// Finds names of parameters in expressions.
fn params_in(
    key: &str,
    value: &Value,
    params: &BTreeMap<String, Param>,
    out: &mut BTreeSet<String>,
) {
    match value {
        Value::String(_) if ["id", "name", "type"].contains(&key) => {}
        Value::String(s) => {
            let names = expr::words(s).filter(|w| params.contains_key(*w));
            out.extend(names.map(str::to_owned));
        }
        Value::Array(list) => list.iter().for_each(|v| params_in(key, v, params, out)),
        Value::Object(map) => map.iter().for_each(|(k, v)| params_in(k, v, params, out)),
        _ => {}
    }
}

/// A name that is not too long to repeat in a path.
fn short(name: &str) -> String {
    cut(name, MAX_NAME)
}

/// Cuts a text and adds a hash of the whole.
fn cut(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let start: String = text.chars().take(max / 4).collect();
    let hash = content_hash(text.as_bytes()).to_string();
    format!("{start}…{}", &hash[..16])
}

/// Names of the things that others refer to by number. With a second document,
/// the names of both, so that a new name of a component does not look like a
/// change of all that refers to it.
#[derive(Default)]
pub struct Names {
    names: BTreeMap<(&'static str, String), String>,
    /// How many things of a kind have a name.
    count: BTreeMap<(&'static str, String), usize>,
    /// Number of each feature by name; `None` if several have the name.
    features: BTreeMap<String, Option<String>>,
    /// Bytes that paths of fields took so far.
    paths: Cell<usize>,
    /// Whether they reached the limit.
    pub full: Cell<bool>,
    /// Compare lists and maps as a whole. If one side reaches the limit, both
    /// have to stop at the same places.
    pub coarse: Cell<bool>,
}

impl Names {
    /// Collects the names of a document; those that are known already stay.
    pub fn add(&mut self, document: &Document) {
        for (kind, list) in [
            ("feature", "features"),
            ("component", "components"),
            ("occurrence", "occurrences"),
        ] {
            for entry in document.list(list) {
                let Some(id) = id_of(entry) else { continue };
                let name = short(text(entry, "name"));
                if let Entry::Vacant(place) = self.names.entry((kind, id.clone())) {
                    if kind == "feature" {
                        let entry = self.features.entry(name.clone());
                        entry.and_modify(|e| *e = None).or_insert(Some(id));
                    }
                    *self.count.entry((kind, name.clone())).or_default() += 1;
                    place.insert(name);
                }
            }
        }
    }

    /// The name of what a key refers to, with its number if another has the
    /// same name.
    fn get(&self, key: &str, value: &Value) -> Option<String> {
        let kind = match key {
            "sketch" | "path_sketch" | "feature" => "feature",
            "component" => "component",
            "occurrence" => "occurrence",
            _ => return None,
        };
        let id = value.as_u64()?.to_string();
        let name = self.names.get(&(kind, id.clone()))?.clone();
        let alone = !name.is_empty() && self.count.get(&(kind, name.clone())) == Some(&1);
        Some(if alone {
            name
        } else {
            format!("{name} (#{id})")
        })
    }

    /// The number of a feature that is given by number or by name.
    fn feature_id(&self, value: &Value) -> String {
        let Some(name) = value.as_str() else {
            return value.to_string();
        };
        let id = self.features.get(name).cloned().flatten();
        id.unwrap_or_else(|| value.to_string())
    }

    /// Whether there is room for `n` more fields below a path.
    fn room(&self, path: &str, n: usize) -> bool {
        if path.len() > MAX_PATH || self.coarse.get() {
            return false;
        }
        let size = n.saturating_mul(path.len() + MAX_NAME);
        let paths = self.paths.get().saturating_add(size);
        if paths > MAX_PATHS {
            self.full.set(true);
            return false;
        }
        self.paths.set(paths);
        true
    }
}

type Fields = BTreeMap<String, (Class, Field)>;

/// Ends the name of a field with the exact value of one that is shown in
/// another way: a rounded number, or the name of what a number refers to. If
/// only this field changed, the change would not show otherwise.
pub const EXACT: char = '\0';

fn put(out: &mut Fields, path: &str, class: Class, field: Field, exact: Option<String>) {
    let mut path = path.to_owned();
    while out.contains_key(&path) {
        path.push('\'');
    }
    if let Some(exact) = exact {
        let exact = match exact.len() {
            0..=MAX_TEXT => Field::Text(exact),
            _ => Field::Digest(content_hash(exact.as_bytes()).to_string()),
        };
        out.insert(format!("{path}{EXACT}"), (class, exact));
    }
    out.insert(path, (class, field));
}

/// The JSON of a value in which some number is shown rounded.
fn rounded(value: &Value) -> Option<String> {
    fn any(value: &Value) -> bool {
        match value {
            Value::Number(n) if n.is_f64() => {
                n.as_f64().is_some_and(|n| number(n).parse() != Ok(n))
            }
            Value::Array(list) => list.iter().any(any),
            _ => false,
        }
    }
    any(value).then(|| value.to_string())
}

/// A number without noise in its last digits.
pub fn number(n: f64) -> String {
    if n != 0.0 && n.abs() < 1e-4 {
        let text = format!("{n:.8e}");
        let (digits, power) = text.split_once('e').unwrap_or((&text, "0"));
        let digits = digits.trim_end_matches('0').trim_end_matches('.');
        return format!("{digits}e{power}");
    }
    let text = format!("{n:.9}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    // Too large to have decimals.
    if n.abs() >= 1e15 {
        return format!("{n:e}");
    }
    if text == "-0" { "0" } else { text }.to_owned()
}

fn numbers(list: &[Value]) -> Option<String> {
    let all: Option<Vec<String>> = list.iter().map(|v| v.as_f64().map(number)).collect();
    Some(format!("({})", all?.join(", ")))
}

fn digest(value: &Value) -> Field {
    Field::Digest(content_hash(value.to_string().as_bytes()).to_string())
}

/// Adds a value as one field, or as one for each thing in it.
fn flatten(path: &str, key: &str, value: &Value, class: Class, names: &Names, out: &mut Fields) {
    if let Some(name) = names.get(key, value) {
        let exact = format!("{name} #{value}");
        return put(out, path, class, Field::Text(name), Some(exact));
    }
    let mut put = |field| put(out, path, class, field, rounded(value));
    match value {
        Value::Null => put(Field::Text("none".into())),
        Value::Bool(b) => put(Field::Bool(*b)),
        Value::Number(n) => put(match n.as_i64() {
            Some(n) => Field::Int(n),
            None => Field::Text(n.as_f64().map_or_else(|| n.to_string(), number)),
        }),
        Value::String(s) if s.len() > MAX_TEXT => put(digest(value)),
        Value::String(s) => put(Field::Text(s.clone())),
        Value::Object(map) if map.is_empty() => put(Field::Text("{}".into())),
        Value::Object(map) if !names.room(path, map.len()) => put(digest(value)),
        Value::Object(map) => {
            for (key, value) in map {
                let name = short(key);
                // `a.b` can be one key or two.
                let name = match name.contains(['.', '[']) {
                    true => format!("\"{name}\""),
                    false => name,
                };
                flatten(&format!("{path}.{name}"), key, value, class, names, out);
            }
        }
        Value::Array(list) => {
            let strings: Option<Vec<&str>> = list.iter().map(Value::as_str).collect();
            if let Some(strings) = strings {
                return put(match strings.iter().map(|s| s.len()).sum::<usize>() {
                    0..=2000 => Field::List(strings.into_iter().map(str::to_owned).collect()),
                    _ => digest(value),
                });
            }
            if let Some(entries) = by_id(list).filter(|_| names.room(path, list.len())) {
                // Their order can matter, and no entry shows it.
                let order: Vec<Value> = list
                    .iter()
                    .filter_map(|v| v.as_object().and_then(id_of))
                    .map(Value::String)
                    .collect();
                flatten(path, key, &Value::Array(order), class, names, out);
                for (id, entry) in entries {
                    flatten(
                        &format!("{path}[{}]", short(&id)),
                        key,
                        entry,
                        class,
                        names,
                        out,
                    );
                }
                return;
            }
            let short = numbers(list).unwrap_or_else(|| value.to_string());
            put(if short.len() <= 80 {
                Field::Text(short)
            } else {
                digest(value)
            });
        }
    }
}

/// Position and rotation of a 4x4 matrix whose last row is the position.
fn placement(matrix: &Value) -> Option<(String, String)> {
    let rows = matrix.as_array()?;
    let row = |n: usize| -> Option<Vec<f64>> {
        let row = rows.get(n)?.as_array()?;
        row.iter().map(Value::as_f64).collect::<Option<_>>()
    };
    let rows = [row(0)?, row(1)?, row(2)?, row(3)?];
    if rows.iter().any(|r| r.len() != 4) || matrix.as_array()?.len() != 4 {
        return None;
    }
    let show = |row: &[f64]| {
        let all: Vec<String> = row[..3].iter().map(|n| number(*n)).collect();
        format!("({})", all.join(", "))
    };
    let turn = (rows[0][0] + rows[1][1] + rows[2][2] - 1.0) / 2.0;
    let angle = turn.clamp(-1.0, 1.0).acos().to_degrees();
    let axes: Vec<String> = rows[..3].iter().map(|r| show(r)).collect();
    let rest: Vec<f64> = rows.iter().map(|r| r[3]).collect();
    let mut rotation = format!("{}° to {}", number(angle), axes.join(" "));
    if rest != [0.0, 0.0, 0.0, 1.0] {
        rotation += &format!(" {rest:?}");
    }
    Some((show(&rows[3]), rotation))
}

/// Finds features in names of faces and edges, such as `F2:side:l1|F4:top`.
fn features_in(value: &Value, out: &mut BTreeSet<String>) {
    match value {
        Value::String(s) => {
            for (at, _) in s.match_indices('F') {
                let alone = !s[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_');
                let digits: String = s[at + 1..]
                    .chars()
                    .take_while(char::is_ascii_digit)
                    .collect();
                let end = s[at + 1 + digits.len()..].starts_with([':', '.', ')', ']']);
                if alone && end && !digits.is_empty() {
                    out.insert(format!("feature:{digits}"));
                }
            }
        }
        Value::Array(list) => list.iter().for_each(|v| features_in(v, out)),
        Value::Object(map) => map.values().for_each(|v| features_in(v, out)),
        _ => {}
    }
}

/// What a constraint joins: `tangent l1 c2`. It refers to points and curves by
/// their place in the list, which shifts when others are deleted.
fn describe(constraint: &Map<String, Value>, points: &[Value], curves: &[Value]) -> String {
    let mut words = vec![short(text(constraint, "type")).replace('_', " ")];
    for (key, value) in constraint {
        let list = match key.as_str() {
            "p" | "q" | "center" => points,
            "a" | "b" | "c" | "l" => curves,
            "output" | "pattern" => {
                words.push(short(value.as_str().unwrap_or_default()));
                continue;
            }
            _ => continue,
        };
        let at = value.as_u64().and_then(|n| usize::try_from(n).ok());
        if let Some(Value::Object(entry)) = at.and_then(|n| list.get(n)) {
            words.push(short(text(entry, "id")));
        }
    }
    words.join(" ")
}

/// The content of a sketch. Everything that is not listed by name goes into
/// the field `geometry`.
fn sketch(value: &Map<String, Value>, names: &Names, out: &mut Fields) {
    let list = |key: &str| {
        let list = value.get(key).and_then(Value::as_array);
        list.map_or(&[][..], Vec::as_slice)
    };
    let mut curves = Vec::new();
    for curve in list("curves").iter().filter_map(Value::as_object) {
        let mut name = format!(
            "{} {}",
            short(text(curve, "type")),
            short(text(curve, "id"))
        );
        if curve.get("construction") == Some(&Value::Bool(true)) {
            name += " (construction)";
        }
        curves.push(name);
    }
    let mut constraints: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    for constraint in list("constraints").iter().filter_map(Value::as_object) {
        let mut name = describe(constraint, list("points"), list("curves"));
        if !seen.insert(name.clone()) {
            name += &format!(" ({})", short(text(constraint, "id")));
        }
        // With a parameter, that is where the value comes from. A driven
        // dimension only measures.
        let driven = constraint.get("driven") == Some(&Value::Bool(true));
        if driven {
            name += " (driven)";
        }
        if let Some(value) = constraint.get("value")
            && !driven
            && !constraint.contains_key("param")
        {
            flatten(&name, "value", value, Class::Functional, names, out);
        }
        constraints.push(name);
    }
    let mut geometry = Map::new();
    for (key, value) in value {
        match key.as_str() {
            "points" | "curves" | "constraints" => {
                geometry.insert(key.clone(), value.clone());
            }
            "counters" | "next_id" => flatten(key, key, value, Class::Metadata, names, out),
            "view" => flatten(key, key, value, Class::Cosmetic, names, out),
            _ => flatten(key, key, value, Class::Functional, names, out),
        }
    }
    let class = Class::Functional;
    out.insert("curves".into(), (class, Field::List(curves)));
    out.insert("constraints".into(), (class, Field::List(constraints)));
    out.insert(GEOMETRY.into(), (class, digest(&Value::Object(geometry))));
}

/// Field that stands for the solved shape of a sketch.
pub const GEOMETRY: &str = "geometry";
/// Kind of the parameters that the user made.
pub const PARAMETER: &str = "parameter";
/// Kind of the parameters that belong to a dimension of a sketch.
pub const DIMENSION: &str = "dimension";
/// Field with the expression of a parameter.
pub const VALUE: &str = "value";

fn object(id: String, kind: &'static str, name: &str, class: Class) -> Object {
    Object {
        name: cut(if name.is_empty() { &id } else { name }, MAX_LABEL),
        id: cut(&id, MAX_LABEL),
        kind,
        class,
        fields: BTreeMap::new(),
        key: None,
        at: None,
        reads: vec![],
        summary: None,
    }
}

fn param(param: &Map<String, Value>, names: &Names) -> Object {
    let name = text(param, "name");
    let model = param.get("model") == Some(&Value::Bool(true));
    let kind = if model { DIMENSION } else { PARAMETER };
    let mut out = object(format!("param:{name}"), kind, name, Class::Functional);
    for (key, value) in param {
        let (key, class) = match key.as_str() {
            "name" => continue,
            "expr" => (VALUE, Class::Functional),
            "comment" | "model" => (key.as_str(), Class::Metadata),
            key => (key, Class::Functional),
        };
        flatten(key, key, value, class, names, &mut out.fields);
    }
    let (expr, unit) = (text(param, "expr"), text(param, "unit"));
    if !model {
        // The only way to follow one that gets another name.
        out.key = Some(format!("{expr} {unit}"));
    }
    out.summary = Some(expr.to_owned());
    out
}

fn feature(feature: &Map<String, Value>, names: &Names) -> Object {
    let what = text(feature, "type");
    let kind = if what == "sketch" {
        "sketch"
    } else {
        "feature"
    };
    let name = text(feature, "name");
    let mut out = object(feature_id(feature), kind, name, Class::Functional);
    let mut reads = BTreeSet::new();
    for (key, value) in feature {
        features_in(value, &mut reads);
        if let ("sketch" | "path_sketch", Some(id)) = (key.as_str(), value.as_u64()) {
            reads.insert(format!("feature:{id}"));
        }
        match (key.as_str(), value) {
            ("id" | "name", _) => {}
            ("sketch", Value::Object(content)) => sketch(content, names, &mut out.fields),
            // Older versions named the features here.
            ("features", Value::Array(list)) => {
                let name = |v: &Value| {
                    let name = names.get("feature", v);
                    name.unwrap_or_else(|| v.as_str().map_or(v.to_string(), short))
                };
                let list_ids = list.iter().map(|v| names.feature_id(v));
                let list = Field::List(list.iter().map(name).collect());
                let exact: Vec<String> = list_ids.collect();
                let exact = Some(exact.join(" "));
                put(&mut out.fields, key, Class::Functional, list, exact);
            }
            (key, _) => {
                let class = if FEATURE_METADATA.contains(&key) {
                    Class::Metadata
                } else {
                    Class::Functional
                };
                flatten(key, key, value, class, names, &mut out.fields);
            }
        }
    }
    // Some versions only write it if it is set.
    let absent = (Class::Functional, Field::Bool(false));
    out.fields.entry("suppressed".into()).or_insert(absent);
    reads.remove(&out.id);
    out.reads = reads.into_iter().collect();
    if kind == "feature" {
        out.summary = Some(what.replace('_', " "));
    }
    out
}

/// A component, an occurrence, a joint or any other entry of a list.
fn entry(
    kind: &'static str,
    prefix: &str,
    entry: &Map<String, Value>,
    class: Class,
    names: &Names,
) -> Object {
    let id = id_of(entry).unwrap_or_default();
    let mut out = object(format!("{prefix}:{id}"), kind, text(entry, "name"), class);
    for (key, value) in entry {
        if key == "id" || key == "name" {
            continue;
        }
        let class = match (kind, key.as_str()) {
            (_, "color" | "color_index" | "identification_color_index" | "visible" | "opacity") => {
                Class::Cosmetic.max(class)
            }
            ("occurrence", "transform" | "base_transform" | "grounded") => Class::Placement,
            // The pose in which the design was saved.
            ("joint", "values") => Class::Placement,
            _ => class,
        };
        if key == "transform"
            && let Some((position, rotation)) = placement(value)
        {
            let rows = value.as_array().map_or(&[][..], Vec::as_slice);
            let (axes, last) = rows.split_at(3);
            for (key, text, rows) in [("position", position, last), ("rotation", rotation, axes)] {
                let exact = rounded(&Value::Array(rows.to_vec()));
                put(&mut out.fields, key, class, Field::Text(text), exact);
            }
            continue;
        }
        flatten(key, key, value, class, names, &mut out.fields);
    }
    out
}

/// Kinds of the lists whose entries are objects of their own.
fn list_kind(key: &str) -> Option<&'static str> {
    Some(match key {
        "components" => "component",
        "occurrences" => "occurrence",
        "canvases" => "canvas",
        "point_clouds" => "point cloud",
        "text_params" => "text parameter",
        "user_materials" => "material",
        "cable_routes" => "cable route",
        "drawings" => DRAWING,
        "named_views" => "view",
        "assembly.joints" => "joint",
        "assembly.origins" => "joint origin",
        "assembly.links" => "motion link",
        "assembly.rigid_groups" => "rigid group",
        "assembly.contact_sets" => "contact set",
        "assembly.studies" => "motion study",
        "assembly.exploded" => "exploded view",
        _ => return None,
    })
}

const DRAWING: &str = "technical drawing";

/// Everything in a design. `file` is what the design itself is called.
pub fn objects(document: &Document, file: &str, names: &Names) -> Vec<Object> {
    names.paths.set(0);
    let mut out = Vec::new();
    let mut design = object("design".into(), "design", file, Class::Functional);
    out.extend(document.list("params").map(|p| param(p, names)));
    out.extend(document.list("features").map(|f| feature(f, names)));
    let mut section = |path: &str, key: &str, value: &Value| {
        let top = path.split('.').next().unwrap_or(path);
        let class = if METADATA.contains(&top) {
            Class::Metadata
        } else if COSMETIC.contains(&top) {
            Class::Cosmetic
        } else {
            Class::Functional
        };
        match (list_kind(path), value.as_array()) {
            (Some(kind), Some(list)) if by_id(list).is_some() => {
                let entries = list.iter().filter_map(Value::as_object);
                out.extend(entries.map(|e| entry(kind, key, e, class, names)));
            }
            _ => flatten(path, key, value, class, names, &mut design.fields),
        }
    };
    for (key, value) in &document.root {
        match (key.as_str(), value) {
            ("params" | "features", _) => {}
            ("assembly", Value::Object(assembly)) => {
                for (key, value) in assembly {
                    section(&format!("assembly.{key}"), key, value);
                }
            }
            (key, value) => section(key, key, value),
        }
    }
    for (name, drawing) in &document.drawings {
        if let Value::Object(map) = drawing {
            out.push(entry(DRAWING, "drawings", map, Class::Cosmetic, names));
        } else {
            let class = Class::Cosmetic;
            flatten(name, name, drawing, class, names, &mut design.fields);
        }
    }
    for (name, hash) in &document.others {
        // The document names the blobs that it uses by their content.
        let class = if name.starts_with("blobs/") {
            continue;
        } else if name == "container.json" {
            Class::Metadata
        } else {
            Class::Functional
        };
        let field = (class, Field::Digest(hash.to_string()));
        design.fields.insert(name.clone(), field);
    }
    out.push(design);
    // Hostile files can use an ID twice; the matching needs them to be unique.
    let mut seen: BTreeMap<(&'static str, String), usize> = BTreeMap::new();
    for object in &mut out {
        let n = seen.entry((object.kind, object.id.clone())).or_default();
        *n += 1;
        if *n > 1 {
            object.id = format!("{}#{n}", object.id);
        }
    }
    out
}
