//! Differences between two versions of a schematic.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use antara_core::Result;
use antara_core::change::{Class, Field, Kind, Record};
use antara_core::driver::{Diff, Source};
use antara_core::model::{self, Object, natural};

use crate::netlist::{Net, Pin, derive, unescape};
use crate::project::{Cache, SCHEMATIC, Schematics};
use crate::schematic::{LibSymbol, Sheet, SubSheet, Symbol};

/// A value that is compared but means nothing to a reader.
pub(crate) fn digest(text: &str) -> Field {
    Field::Digest(blake3::hash(text.as_bytes()).to_hex()[..16].to_owned())
}

pub(crate) fn text(value: &str) -> Field {
    Field::Text(value.to_owned())
}

/// Compares every schematic that changed, and the nets of every design that
/// contains one.
pub fn schematics(old: &Source, new: &Source, changed: &[&str], cache: &mut Cache) -> Result<Diff> {
    let before = Schematics::load(old, cache)?;
    let after = Schematics::load(new, cache)?;
    let tainted = tainted(&before, &after);
    let mut diff = Diff::default();
    let empty = Sheet::default();
    for path in changed.iter().copied().filter(|p| p.ends_with(SCHEMATIC)) {
        let failed = before
            .failed
            .iter()
            .chain(&after.failed)
            .find(|(p, _)| p == path);
        if let Some((_, why)) = failed {
            diff.failed.push((path.to_owned(), why.clone()));
            continue;
        }
        let side = |all: &Schematics| {
            let sheet = all.sheets.get(path).map_or(&empty, |s| s);
            objects(sheet, &|i| all.references(path, i))
        };
        let (a, b) = (side(&before), side(&after));
        diff.records
            .extend(model::records(path, &model::matching(&a, &b)));
        let sheet = |all: &'_ Schematics| all.sheets.get(path).cloned();
        let (a, b) = (sheet(&before), sheet(&after));
        drawing(
            path,
            a.as_deref().unwrap_or(&empty),
            b.as_deref().unwrap_or(&empty),
            &mut diff,
        );
    }

    let roots: BTreeSet<&String> = before.designs.keys().chain(after.designs.keys()).collect();
    for root in roots {
        let (a, b) = (before.designs.get(root), after.designs.get(root));
        let project = root.replace(SCHEMATIC, ".kicad_pro");
        let part = |path: &&str| {
            [a, b]
                .iter()
                .flatten()
                .any(|d| d.sheets.contains_key(*path))
                || **path == project
        };
        if !changed.iter().any(part) {
            continue;
        }
        if let Some(why) = tainted.get(root) {
            let class = Class::Functional;
            let record = Record::new(Kind::Modify, class, root, "nets", "design", "nets");
            let why = format!("{why} cannot be read");
            diff.records
                .push(record.with("not compared", None, Some(text(&why))));
        } else {
            let (a, b) = (
                a.map(derive).unwrap_or_default(),
                b.map(derive).unwrap_or_default(),
            );
            nets(root, &a, &b, &mut diff.records);
        }
    }
    Ok(diff)
}

/// Roots whose nets and parts cannot be compared, with the file to blame.
///
/// A file that one side cannot read tears its design apart there: the sheets
/// below it look like designs of their own, and everything in it seems gone.
fn tainted(before: &Schematics, after: &Schematics) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (path, _) in before.failed.iter().chain(&after.failed) {
        for design in before.designs.values().chain(after.designs.values()) {
            let files = design.sheets.keys().chain(&design.missing);
            if files.clone().any(|f| f == path) {
                out.extend(files.map(|f| (f.clone(), path.clone())));
            }
        }
    }
    out
}

fn objects(sheet: &Sheet, reference: &dyn Fn(usize) -> String) -> Vec<Object> {
    let mut out = Vec::new();
    for (i, symbol) in sheet.symbols.iter().enumerate() {
        out.push(symbol_object(symbol, reference(i)));
    }
    out.extend(sheet.sheets.iter().map(sheet_object));
    out.extend(sheet.lib.iter().map(|(name, lib)| lib_object(name, lib)));
    let page = sheet
        .page
        .iter()
        .map(|(k, v)| (k.clone(), (Class::Metadata, text(v))));
    out.push(Object {
        id: "page".into(),
        kind: "page",
        name: "page".into(),
        class: Class::Metadata,
        fields: page.collect(),
        key: None,
        at: None,
        reads: vec![],
        summary: None,
    });
    let mut seen = BTreeSet::new();
    // Copying a file by hand can leave the same ID twice.
    out.retain(|o| seen.insert((o.kind, o.id.clone())));
    out
}

/// Properties that say something about a part but do not change it.
pub(crate) fn is_note(property: &str) -> bool {
    matches!(property, "Datasheet" | "Description") || property.starts_with("ki_")
}

fn symbol_object(symbol: &Symbol, reference: String) -> Object {
    // Power symbols and flags only matter through the nets they make.
    let power = reference.starts_with('#') || symbol.property("Reference").starts_with('#');
    let class = |c| if power { Class::Cosmetic } else { c };
    let functional = class(Class::Functional);
    let mut fields = BTreeMap::from([
        ("symbol".to_owned(), (functional, text(&symbol.lib_id))),
        ("unit".into(), (functional, Field::Int(symbol.unit))),
        ("in BOM".into(), (functional, Field::Bool(symbol.in_bom))),
        (
            "on board".into(),
            (functional, Field::Bool(symbol.on_board)),
        ),
        (
            "do not populate".into(),
            (functional, Field::Bool(symbol.dnp)),
        ),
        (
            "simulated".into(),
            (Class::Metadata, Field::Bool(!symbol.exclude_from_sim)),
        ),
        (
            "body style".into(),
            (Class::Cosmetic, Field::Int(symbol.style)),
        ),
        (
            "position".into(),
            (
                Class::Cosmetic,
                Field::Point(symbol.placement.at.0, symbol.placement.at.1),
            ),
        ),
        (
            "rotation".into(),
            (Class::Cosmetic, Field::Angle(symbol.placement.angle * 1000)),
        ),
        (
            "mirrored".into(),
            (
                Class::Cosmetic,
                text(
                    match (symbol.placement.mirror_x, symbol.placement.mirror_y) {
                        (true, _) => "x",
                        (_, true) => "y",
                        _ => "no",
                    },
                ),
            ),
        ),
        (
            "text layout".into(),
            (Class::Cosmetic, digest(&symbol.look)),
        ),
    ]);
    for (name, value) in &symbol.properties {
        let field = match name.as_str() {
            // Shown as the name of the symbol.
            "Reference" => continue,
            "Value" => "value".to_owned(),
            "Footprint" => "footprint".to_owned(),
            other => other.to_owned(),
        };
        let important = if is_note(name) {
            Class::Metadata
        } else {
            functional
        };
        // An empty property and none at all are the same.
        if !value.is_empty() && value != "~" {
            fields.entry(field).or_insert((important, text(value)));
        }
    }
    for (pin, function) in &symbol.alternates {
        fields.insert(format!("pin {pin} function"), (functional, text(function)));
    }
    let known = !power && !reference.is_empty() && !reference.contains('?');
    Object {
        id: symbol.uuid.clone(),
        kind: "symbol",
        key: known.then(|| reference.clone()),
        name: if reference.is_empty() {
            "symbol".into()
        } else {
            reference
        },
        class: functional,
        fields,
        at: Some(symbol.placement.at),
        reads: vec![format!("lib:{}", symbol.lib_key)],
        summary: Some(match symbol.property("Footprint") {
            "" => symbol.property("Value").to_owned(),
            footprint => format!("{}, {footprint}", symbol.property("Value")),
        }),
    }
}

fn sheet_object(sheet: &SubSheet) -> Object {
    let mut pins: Vec<String> = sheet
        .pins
        .iter()
        .map(|p| format!("{} ({})", p.name, p.shape))
        .collect();
    pins.sort();
    let mut fields = BTreeMap::from([
        ("file".to_owned(), (Class::Functional, text(&sheet.file))),
        ("pins".into(), (Class::Functional, Field::List(pins))),
        (
            "in BOM".into(),
            (Class::Functional, Field::Bool(sheet.in_bom)),
        ),
        (
            "on board".into(),
            (Class::Functional, Field::Bool(sheet.on_board)),
        ),
        (
            "do not populate".into(),
            (Class::Functional, Field::Bool(sheet.dnp)),
        ),
        (
            "position".into(),
            (Class::Cosmetic, Field::Point(sheet.at.0, sheet.at.1)),
        ),
        (
            "size".into(),
            (Class::Cosmetic, Field::Point(sheet.size.0, sheet.size.1)),
        ),
    ]);
    for (name, value) in sheet.properties.iter().filter(|p| !p.1.is_empty()) {
        fields
            .entry(name.clone())
            .or_insert((Class::Metadata, text(value)));
    }
    Object {
        id: sheet.uuid.clone(),
        kind: "sheet",
        name: sheet.name.clone(),
        class: Class::Functional,
        fields,
        key: Some(sheet.name.clone()),
        at: Some(sheet.at),
        reads: vec![],
        summary: Some(sheet.file.clone()),
    }
}

fn lib_object(name: &str, lib: &LibSymbol) -> Object {
    let mut pins: Vec<String> = lib
        .pins
        .iter()
        .map(|p| format!("{} {} ({})", p.number, p.name, p.kind))
        .collect();
    pins.sort_by_key(|p| natural(p));
    pins.dedup();
    let class = if lib.power.is_some() {
        Class::Cosmetic
    } else {
        Class::Functional
    };
    let fields = BTreeMap::from([
        ("pins".into(), (class, Field::List(pins))),
        ("drawing".into(), (Class::Cosmetic, digest(&lib.source))),
    ]);
    Object {
        id: format!("lib:{name}"),
        kind: "library symbol",
        name: name.into(),
        // It comes and goes with the symbols that use it.
        class: Class::Cosmetic,
        fields,
        key: None,
        at: None,
        reads: vec![],
        summary: None,
    }
}

/// Reports how many wires, labels and so on differ, without listing them.
fn drawing(path: &str, old: &Sheet, new: &Sheet, diff: &mut Diff) {
    let group = |kind: &str| match kind {
        "wire" | "junction" | "no_connect" => "wires",
        "bus" | "bus_entry" => "buses",
        "label" | "global_label" | "hierarchical_label" => "labels",
        "netclass_flag" | "directive_label" | "rule_area" => "net class directives",
        _ => "texts and graphics",
    };
    let mut counts: BTreeMap<&str, i64> = BTreeMap::new();
    // Items of KiCad 6 can lack an ID, so equal content counts as equal.
    let mut left: HashMap<(&str, &str), i64> = HashMap::new();
    for item in &old.items {
        *left.entry((group(&item.kind), &item.source)).or_default() += 1;
    }
    let before: BTreeMap<&str, &str> = old
        .items
        .iter()
        .filter(|i| !i.uuid.is_empty())
        .map(|i| (i.uuid.as_str(), i.source.as_str()))
        .collect();
    let mut edited: HashMap<&str, i64> = HashMap::new();
    for item in &new.items {
        let kind = group(&item.kind);
        match left.get_mut(&(kind, item.source.as_str())) {
            Some(n) if *n > 0 => *n -= 1,
            _ => {
                *counts.entry(kind).or_default() += 1;
                // Do not count the old version of an edited item again.
                let known = before
                    .get(item.uuid.as_str())
                    .filter(|s| **s != item.source);
                *edited.entry(kind).or_default() += i64::from(known.is_some());
            }
        }
    }
    for ((kind, _), n) in left {
        *counts.entry(kind).or_default() += n;
    }
    for (kind, n) in counts {
        let n = n - edited.get(kind).copied().unwrap_or(0);
        if n > 0 {
            let class = match kind {
                "net class directives" => Class::Functional,
                _ => Class::Cosmetic,
            };
            let record = Record::new(Kind::Modify, class, path, "drawing", "drawing", "drawing");
            diff.records
                .push(record.with(kind, None, Some(Field::Int(n))));
        }
    }
}

/// Identity of a symbol in the hierarchy without the root's UUID, which
/// changes when a project is copied.
fn below_root(symbol: &str) -> &str {
    symbol
        .trim_start_matches('/')
        .split_once('/')
        .map_or("", |p| p.1)
}

fn show(pin: &Pin) -> String {
    format!("{}.{}", pin.reference, pin.number)
}

/// Compares the nets of a design.
fn nets(root: &str, old: &[Net], new: &[Net], out: &mut Vec<Record>) {
    type Key<'a> = (&'a str, &'a str);
    // A symbol whose ID changed is still the same if its reference is.
    fn symbols(nets: &[Net]) -> BTreeMap<&str, &str> {
        let pins = nets.iter().flat_map(|n| &n.pins);
        pins.map(|p| (below_root(&p.symbol), p.reference.as_str()))
            .collect()
    }
    let (before, after) = (symbols(old), symbols(new));
    let fresh = after.iter().filter(|(id, _)| !before.contains_key(*id));
    let fresh: HashMap<&str, &str> = fresh.map(|(id, reference)| (*reference, *id)).collect();
    let moved: HashMap<&str, &str> = before
        .iter()
        .filter(|(id, _)| !after.contains_key(*id))
        .filter_map(|(id, reference)| Some((*id, *fresh.get(reference)?)))
        .collect();
    let old_key = |pin: &'_ Pin| -> (String, String) {
        let id = below_root(&pin.symbol);
        (
            moved.get(id).copied().unwrap_or(id).to_owned(),
            pin.number.clone(),
        )
    };
    let new_key = |pin: &Pin| (below_root(&pin.symbol).to_owned(), pin.number.clone());
    let old_pins: Vec<BTreeMap<(String, String), &Pin>> = old
        .iter()
        .map(|n| n.pins.iter().map(|p| (old_key(p), p)).collect())
        .collect();
    let new_pins: Vec<BTreeMap<(String, String), &Pin>> = new
        .iter()
        .map(|n| n.pins.iter().map(|p| (new_key(p), p)).collect())
        .collect();

    // Pair nets by the names that people gave them, then by the number of pins
    // they share. Automatic names follow the parts, so they prove nothing.
    let mut old_to_new: Vec<Option<usize>> = vec![None; old.len()];
    let mut new_to_old: Vec<Option<usize>> = vec![None; new.len()];
    let by_name: HashMap<&str, usize> = new
        .iter()
        .enumerate()
        .filter(|(_, n)| !n.automatic)
        .map(|(i, n)| (n.name.as_str(), i))
        .collect();
    for (i, net) in old.iter().enumerate().filter(|(_, n)| !n.automatic) {
        if let Some(j) = by_name
            .get(net.name.as_str())
            .filter(|j| new_to_old[**j].is_none())
        {
            (old_to_new[i], new_to_old[*j]) = (Some(*j), Some(i));
        }
    }
    let mut where_new: HashMap<Key, usize> = HashMap::new();
    for (j, pins) in new_pins.iter().enumerate() {
        where_new.extend(pins.keys().map(|k| ((k.0.as_str(), k.1.as_str()), j)));
    }
    // For each old net, how many of its pins each new net has.
    let shared: Vec<BTreeMap<usize, usize>> = old_pins
        .iter()
        .map(|pins| {
            let mut counts = BTreeMap::new();
            for key in pins.keys() {
                if let Some(j) = where_new.get(&(key.0.as_str(), key.1.as_str())) {
                    *counts.entry(*j).or_default() += 1;
                }
            }
            counts
        })
        .collect();
    let mut candidates: Vec<(usize, bool, usize, usize)> = Vec::new();
    for (i, counts) in shared
        .iter()
        .enumerate()
        .filter(|(i, _)| old_to_new[*i].is_none())
    {
        let free = counts.iter().filter(|(j, _)| new_to_old[**j].is_none());
        candidates.extend(free.map(|(j, n)| (*n, old[i].name == new[*j].name, i, *j)));
    }
    candidates.sort_by_key(|(n, same, i, j)| (Reverse((*n, *same)), *i, *j));
    for (_, _, i, j) in candidates {
        if old_to_new[i].is_none() && new_to_old[j].is_none() {
            (old_to_new[i], new_to_old[j]) = (Some(j), Some(i));
        }
    }

    let record = |kind, net: &Net| {
        let id = format!("net:{}", net.name);
        Record::new(
            kind,
            Class::Functional,
            root,
            &id,
            "net",
            &unescape(&net.name),
        )
    };
    let list = |pins: &[&Pin]| {
        let mut names: Vec<String> = pins.iter().map(|p| show(p)).collect();
        names.sort_by_key(|n| natural(n));
        names.dedup();
        (!pins.is_empty()).then_some(Field::List(names))
    };
    let about = |pins: &[&Pin]| {
        let ids = pins.iter().filter_map(|p| p.symbol.rsplit('/').next());
        let ids = ids.chain(pins.iter().map(|p| p.reference.as_str()));
        ids.map(str::to_owned)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>()
    };
    let alone = |net: &Net| net.automatic && net.pins.len() < 2;
    for (i, net) in old.iter().enumerate() {
        if old_to_new[i].is_none() && !alone(net) {
            let pins: Vec<&Pin> = net.pins.iter().collect();
            let mut gone = record(Kind::Delete, net).with("pins", list(&pins), None);
            gone.about = about(&pins);
            if let [(j, n)] = shared[i].iter().collect::<Vec<_>>()[..]
                && *n == old_pins[i].len()
                && !alone(&new[*j])
            {
                gone = gone.with(
                    "merged into",
                    list(&pins),
                    Some(text(&unescape(&new[*j].name))),
                );
            }
            out.push(gone);
        }
    }
    for (j, net) in new.iter().enumerate() {
        let Some(i) = new_to_old[j] else {
            if alone(net) {
                continue;
            }
            let pins: Vec<&Pin> = net.pins.iter().collect();
            let mut added = record(Kind::Add, net).with("pins", None, list(&pins));
            added.about = about(&pins);
            let from: Vec<usize> = (0..old.len())
                .filter(|i| shared[*i].contains_key(&j))
                .collect();
            if let [i] = from[..]
                && shared[i][&j] == new_pins[j].len()
                && !alone(&old[i])
            {
                added = added.with(
                    "split from",
                    Some(text(&unescape(&old[i].name))),
                    list(&pins),
                );
            }
            out.push(added);
            continue;
        };
        let before = &old[i];
        if before.name != net.name {
            let mut renamed = record(Kind::Rename, net);
            renamed.about = about(&net.pins.iter().collect::<Vec<_>>());
            renamed.old_name = Some(unescape(&before.name));
            renamed.old_object = Some(format!("net:{}", before.name));
            if before.automatic && net.automatic {
                renamed.class = Class::Metadata;
            }
            out.push(renamed);
        }
        let lost = old_pins[i]
            .iter()
            .filter(|(k, _)| !new_pins[j].contains_key(*k));
        let gained = new_pins[j]
            .iter()
            .filter(|(k, _)| !old_pins[i].contains_key(*k));
        let (lost, gained): (Vec<&Pin>, Vec<&Pin>) = (
            lost.map(|(_, p)| *p).collect(),
            gained.map(|(_, p)| *p).collect(),
        );
        if !lost.is_empty() || !gained.is_empty() {
            let mut pins = record(Kind::Derived, net).with("pins", list(&lost), list(&gained));
            pins.about = about(&[lost, gained].concat());
            pins.old_name = (before.name != net.name).then(|| unescape(&before.name));
            out.push(pins);
        }
    }
}

/// A part to buy.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Part {
    value: String,
    footprint: String,
    symbol: String,
    dnp: bool,
    /// Other properties, such as a manufacturer's part number.
    properties: BTreeMap<String, String>,
}

/// Root file, reference, and a number that tells apart parts which share a
/// reference, such as all those that are still called `R?`.
type PartKey = (String, String, usize);

fn parts(all: &Schematics, roots: &dyn Fn(&str) -> bool) -> BTreeMap<PartKey, Part> {
    let mut out = BTreeMap::new();
    for (root, design) in all.designs.iter().filter(|(root, _)| roots(root)) {
        // Parts by reference, each with the units found so far.
        let mut found: BTreeMap<String, Vec<(Part, BTreeSet<i64>)>> = BTreeMap::new();
        for at in &design.uses {
            for symbol in &design.sheets[&at.file].symbols {
                let (reference, unit) = design.instance(at, symbol);
                let (in_bom, dnp) = design.sheet_flags(at);
                if reference.starts_with('#') || !symbol.in_bom || !in_bom {
                    continue;
                }
                let mut part = Part {
                    value: symbol.property("Value").into(),
                    footprint: symbol.property("Footprint").into(),
                    symbol: symbol.lib_id.clone(),
                    dnp: symbol.dnp || dnp,
                    ..Part::default()
                };
                let other = symbol.properties.iter().filter(|(name, value)| {
                    !matches!(name.as_str(), "Reference" | "Value" | "Footprint")
                        && !is_note(name)
                        && !value.is_empty()
                        && value != "~"
                });
                part.properties = other.cloned().collect();
                // The units of a part share one line.
                let same = found.entry(reference.to_owned()).or_default();
                let other_unit = same
                    .iter_mut()
                    .find(|(p, units)| p.symbol == part.symbol && !units.contains(&unit));
                match other_unit {
                    Some((_, units)) => {
                        units.insert(unit);
                    }
                    None => same.push((part, BTreeSet::from([unit]))),
                }
            }
        }
        for (reference, mut same) in found {
            same.sort_by(|(a, _), (b, _)| (&a.value, &a.footprint).cmp(&(&b.value, &b.footprint)));
            for (n, (part, _)) in same.into_iter().enumerate() {
                out.insert((root.clone(), reference.clone(), n), part);
            }
        }
    }
    out
}

/// Differences in the parts of a design, by reference designator.
pub struct BomDiff {
    /// Parts that came, went or changed.
    pub records: Vec<Record>,
    /// Number of parts before and after for each value and footprint whose
    /// number changed.
    pub quantities: Vec<(String, String, usize, usize)>,
    /// Files that could not be parsed, with the reason. Designs that contain
    /// one are left out.
    pub failed: Vec<(String, String)>,
    /// Whether any design was accepted.
    pub any: bool,
}

/// Compares the bills of materials of every design whose root `files` accepts.
pub fn bom(old: &Source, new: &Source, files: &dyn Fn(&str) -> bool) -> Result<BomDiff> {
    let mut cache = Cache::default();
    let before = Schematics::load(old, &mut cache)?;
    let after = Schematics::load(new, &mut cache)?;
    let tainted = tainted(&before, &after);
    let roots = |root: &str| files(root) && !tainted.contains_key(root);
    let any = before
        .designs
        .keys()
        .chain(after.designs.keys())
        .any(|root| files(root));
    let (a, b) = (parts(&before, &roots), parts(&after, &roots));
    let mut records = Vec::new();
    let mut keys: Vec<_> = a.keys().chain(b.keys()).collect();
    keys.sort_by_key(|(root, reference, n)| (root.clone(), natural(reference), *n));
    keys.dedup();
    let mut counts: BTreeMap<(&str, &str), (usize, usize)> = BTreeMap::new();
    for part in a.values().filter(|p| !p.dnp) {
        counts.entry((&part.value, &part.footprint)).or_default().0 += 1;
    }
    for part in b.values().filter(|p| !p.dnp) {
        counts.entry((&part.value, &part.footprint)).or_default().1 += 1;
    }
    for key in keys {
        let record = |kind| {
            let number = if key.2 == 0 {
                String::new()
            } else {
                format!("#{}", key.2)
            };
            let id = format!("part:{}{number}", key.1);
            Record::new(kind, Class::Functional, &key.0, &id, "part", &key.1)
        };
        let describe = |p: &Part| {
            let words = [&p.value, &p.footprint]
                .into_iter()
                .filter(|w| !w.is_empty());
            text(&words.cloned().collect::<Vec<_>>().join(", "))
        };
        match (a.get(key), b.get(key)) {
            (None, Some(p)) => {
                records.push(record(Kind::Add).with("part", None, Some(describe(p))));
            }
            (Some(p), None) => {
                records.push(record(Kind::Delete).with("part", Some(describe(p)), None));
            }
            (Some(p), Some(q)) => {
                let mut change = |field: &str, old: Option<Field>, new: Option<Field>| {
                    if old != new {
                        records.push(record(Kind::Modify).with(field, old, new));
                    }
                };
                let some = |s: &String| (!s.is_empty()).then_some(text(s));
                change("value", some(&p.value), some(&q.value));
                change("footprint", some(&p.footprint), some(&q.footprint));
                change("symbol", some(&p.symbol), some(&q.symbol));
                change(
                    "do not populate",
                    Some(Field::Bool(p.dnp)),
                    Some(Field::Bool(q.dnp)),
                );
                let names: BTreeSet<_> = p.properties.keys().chain(q.properties.keys()).collect();
                for name in names {
                    let value = |p: &Part| p.properties.get(name).map(|v| text(v));
                    change(name, value(p), value(q));
                }
            }
            (None, None) => {}
        }
    }
    let quantities = counts.into_iter().filter(|(_, (a, b))| a != b);
    let quantities = quantities
        .map(|((v, f), (a, b))| (v.to_owned(), f.to_owned(), a, b))
        .collect();
    let mut failed = [before.failed, after.failed].concat();
    failed.dedup();
    Ok(BomDiff {
        records,
        quantities,
        failed,
        any,
    })
}
