//! Differences between two versions of a schematic.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use antara_core::Result;
use antara_core::change::{Class, Field, Kind, Record};
use antara_core::driver::{Diff, Source};
use antara_core::model::{self, Object, natural};

use crate::netlist::{Design, Net, Pin, derive, unescape};
use crate::project::{Cache, SCHEMATIC, Schematics, pairs, project_text};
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
pub fn schematics(old: &Source, new: &Source, changed: &[&str], cache: &Cache) -> Result<Diff> {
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
            objects(sheet, &|i| all.describe(path, i))
        };
        let (a, b) = (side(&before), side(&after));
        let mut records = model::records(path, &model::matching(&a, &b));
        // A newer KiCad writes out settings that were the default before.
        let format = |r: &Record| r.object == "page" && r.field.as_deref() == Some("version");
        if records.iter().any(format) {
            for r in &mut records {
                let setting = r.field.as_ref().is_some_and(|f| f.starts_with(SETTING));
                if setting && r.old.is_some() != r.new.is_some() {
                    r.class = Class::Metadata;
                }
            }
        }
        diff.records.extend(records);
        let sheet = |all: &'_ Schematics| all.sheets.get(path).cloned();
        let (a, b) = (sheet(&before), sheet(&after));
        let (a, b) = (
            a.as_deref().unwrap_or(&empty),
            b.as_deref().unwrap_or(&empty),
        );
        library_variants(path, a, b, &after, &mut diff);
        drawing(path, a, b, &mut diff);
    }

    for (a, b) in pairs(&before, &after) {
        let root = b.or(a).map_or("", Design::root);
        let project = root.replace(SCHEMATIC, ".kicad_pro");
        let sides = [a, b];
        let part = |path: &&str| {
            sides.iter().flatten().any(|d| d.sheets.contains_key(*path)) || **path == project
        };
        // Bringing a design into another changes it even if its own files
        // stay the same.
        let moved = a.map(Design::root) != b.map(Design::root);
        if !moved && !changed.iter().any(part) {
            continue;
        }
        let design = |field: &str, new: &str| {
            let class = Class::Functional;
            let record = Record::new(Kind::Modify, class, root, "nets", "design", "nets");
            record.with(field, None, Some(text(new)))
        };
        let known = |file: &String| a.is_some_and(|a| a.missing.contains(file));
        for file in b.iter().flat_map(|b| &b.missing).filter(|f| !known(f)) {
            if !after.failed.iter().any(|(path, _)| path == file) {
                diff.records.push(design("missing sheet", file));
            }
        }
        if let Some(why) = sides.iter().flatten().find_map(|d| tainted.get(d.root())) {
            diff.records
                .push(design("not compared", &format!("{why} cannot be read")));
        } else {
            let (was, now) = (
                a.map(derive).unwrap_or_default(),
                b.map(derive).unwrap_or_default(),
            );
            let mut found = Vec::new();
            nets(root, &was, &now, &mut found);
            if let (Some(a), Some(b)) = (a, b) {
                let edited = changed.iter().copied().filter(part).collect();
                let edit = Edit {
                    old: (project_text(old, a.root())?, &before, a, &was),
                    new: (project_text(new, b.root())?, &after, b, &now),
                    edited,
                };
                diff.records.extend(edit.by_sheet(&found));
            }
            diff.records.extend(found);
        }
    }
    Ok(diff)
}

/// Field of the record that tells which nets of a design a sheet changed.
const NETS: &str = "nets";

/// If a record says that an edit of a sheet changed nets of the design around
/// it: the root file, under which those changes are listed, and their names.
pub fn sheet_nets(r: &Record) -> Option<(&str, &[String])> {
    match &r.new {
        Some(Field::List(names)) if r.kind == Kind::Derived && r.object_kind == "design" => {
            (r.field.as_deref() == Some(NETS)).then_some((&r.name, names))
        }
        _ => None,
    }
}

/// A design with its project file, the schematics around it, and its nets.
type Side<'a> = (Option<String>, &'a Schematics, &'a Design, &'a [Net]);

/// A design before and after some of its files changed.
struct Edit<'a> {
    old: Side<'a>,
    new: Side<'a>,
    /// Files of the design that changed, the project file included.
    edited: Vec<&'a str>,
}

impl Edit<'_> {
    /// Net changes are listed under the root. This says for each edited sheet
    /// below it which of them, `found`, the sheet took part in.
    fn by_sheet(&self, found: &[Record]) -> Vec<Record> {
        // New automatic names are no change.
        let found: Vec<&Record> = found
            .iter()
            .filter(|r| r.class == Class::Functional)
            .collect();
        let (a, b) = (self.old.2, self.new.2);
        let sheets = self.edited.iter().copied().filter(|path| {
            let both = a.sheets.contains_key(*path) && b.sheets.contains_key(*path);
            both && *path != a.root() && *path != b.root()
        });
        let sheets: Vec<&str> = sheets.collect();
        if found.is_empty() || sheets.is_empty() {
            return vec![];
        }
        // For each sheet, which of `found` it took part in.
        let mut mine = vec![BTreeSet::new(); sheets.len()];
        if self.edited.len() == 1 {
            mine[0].extend(0..found.len());
        } else {
            // What changes when the edit of one sheet is taken back? If two
            // sheets made the same connection, nothing does; then it shows in
            // making only that edit.
            for take_back in [true, false] {
                // Each sheet takes a pass over the whole design.
                let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
                let share = sheets.len().div_ceil(threads);
                std::thread::scope(|scope| {
                    for (sheets, mine) in sheets.chunks(share).zip(mine.chunks_mut(share)) {
                        let found = &found;
                        scope.spawn(move || {
                            for (path, mine) in sheets.iter().zip(mine) {
                                let touched = self.alone(path, take_back);
                                let hit = |r: &Record| ids(r).any(|id| touched.contains(id));
                                mine.extend((0..found.len()).filter(|i| hit(found[*i])));
                            }
                        });
                    }
                });
                let explained: BTreeSet<&usize> = mine.iter().flatten().collect();
                if explained.len() == found.len() {
                    break;
                }
            }
        }
        let root = b.root();
        let record = |(path, mine): (&&str, BTreeSet<usize>)| {
            let mut names: Vec<String> = mine.iter().map(|i| found[*i].name.clone()).collect();
            names.sort_by_key(|n| natural(n));
            names.dedup();
            let (id, class) = (format!("nets:{root}"), Class::Functional);
            let record = Record::new(Kind::Derived, class, path, &id, "design", root);
            (!names.is_empty()).then(|| record.with(NETS, None, Some(Field::List(names))))
        };
        sheets.iter().zip(mine).filter_map(record).collect()
    }

    /// The nets that differ when only the edit of `path` is taken back, or
    /// when it is the only one made.
    fn alone(&self, path: &str, take_back: bool) -> BTreeSet<String> {
        let (from, other) = if take_back {
            (&self.new, &self.old)
        } else {
            (&self.old, &self.new)
        };
        let (project, all, design, nets_of) = from;
        let sheet = &other.2.sheets[path];
        let swapped = derive(&all.design_with(project.as_deref(), design.root(), path, sheet));
        let mut out = Vec::new();
        nets(design.root(), nets_of, &swapped, &mut out);
        let real = out.iter().filter(|r| r.class == Class::Functional);
        real.flat_map(ids).map(str::to_owned).collect()
    }
}

/// Identities of a net on both sides.
fn ids(r: &Record) -> impl Iterator<Item = &str> {
    std::iter::once(r.object.as_str()).chain(r.old_object.as_deref())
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

/// Reports parts that now use another variant of their library symbol with
/// other pins. The variants are separate library symbols, so comparing those
/// one by one does not show it.
fn library_variants(path: &str, old: &Sheet, new: &Sheet, after: &Schematics, diff: &mut Diff) {
    let before: HashMap<&str, &Symbol> = old.symbols.iter().map(|s| (s.uuid.as_str(), s)).collect();
    for (i, symbol) in new.symbols.iter().enumerate() {
        let Some(was) = before.get(symbol.uuid.as_str()) else {
            continue;
        };
        // Another library symbol altogether is reported as such.
        if was.lib_key == symbol.lib_key || was.lib_id != symbol.lib_id {
            continue;
        }
        let libraries = (old.lib.get(&was.lib_key), new.lib.get(&symbol.lib_key));
        let (Some(a), Some(b)) = libraries else {
            continue;
        };
        let (a, b) = (lib_pins(a), lib_pins(b));
        if a != b {
            let name = after.describe(path, i).0;
            let class = Class::Functional;
            let record = Record::new(Kind::Modify, class, path, &symbol.uuid, "symbol", &name);
            let (a, b) = (Some(Field::List(a)), Some(Field::List(b)));
            diff.records.push(record.with("symbol pins", a, b));
        }
    }
}

/// Start of the name of a field for a setting that Antara does not know.
const SETTING: &str = "setting ";

/// Adds what the user may name freely without hiding a field of our own.
fn extend(fields: &mut BTreeMap<String, (Class, Field)>, name: &str, class: Class, value: &str) {
    let ours = ["value", "footprint"].contains(&name) || fields.contains_key(name);
    let name = if ours {
        format!("property {name}")
    } else {
        name.to_owned()
    };
    fields.entry(name).or_insert((class, text(value)));
}

fn objects(sheet: &Sheet, describe: &dyn Fn(usize) -> (String, String, String)) -> Vec<Object> {
    let mut out = Vec::new();
    for (i, symbol) in sheet.symbols.iter().enumerate() {
        out.push(symbol_object(symbol, describe(i)));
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

fn symbol_object(
    symbol: &Symbol,
    (reference, value, footprint): (String, String, String),
) -> Object {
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
    // An empty property and none at all are the same.
    let given = |value: &str| !value.is_empty() && value != "~";
    for (name, value) in [("value", &value), ("footprint", &footprint)] {
        if given(value) {
            fields.insert(name.into(), (functional, text(value)));
        }
    }
    for (name, value) in &symbol.properties {
        // The reference is the name of the symbol.
        let known = matches!(name.as_str(), "Reference" | "Value" | "Footprint");
        if !known && given(value) {
            let class = if is_note(name) {
                Class::Metadata
            } else {
                functional
            };
            extend(&mut fields, name, class, value);
        }
    }
    for (name, value) in &symbol.other {
        let name = format!("{SETTING}{}", name.replace('_', " "));
        fields.insert(name, (functional, text(value)));
    }
    for (pin, function) in &symbol.alternates {
        fields.insert(format!("pin {pin} function"), (functional, text(function)));
    }
    let known = !power && !reference.is_empty() && !reference.contains('?');
    Object {
        id: symbol.uuid.clone(),
        kind: "symbol",
        // Each unit of a part is a symbol of its own.
        key: known.then(|| format!("{reference} {}", symbol.unit)),
        name: if reference.is_empty() {
            "symbol".into()
        } else {
            reference
        },
        class: functional,
        fields,
        at: Some(symbol.placement.at),
        reads: vec![format!("lib:{}", symbol.lib_key)],
        summary: Some(part_summary(&value, &footprint, symbol.dnp)),
    }
}

/// Such as `10k, R_0402, not populated`.
fn part_summary(value: &str, footprint: &str, dnp: bool) -> String {
    let words = [value, footprint, if dnp { "not populated" } else { "" }];
    words
        .into_iter()
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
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
    fields.insert(
        "simulated".into(),
        (Class::Metadata, Field::Bool(!sheet.exclude_from_sim)),
    );
    fields.insert(
        "lines and colours".into(),
        (Class::Cosmetic, digest(&sheet.look)),
    );
    for (name, value) in sheet.properties.iter().filter(|p| !p.1.is_empty()) {
        extend(&mut fields, name, Class::Metadata, value);
    }
    for (name, value) in &sheet.other {
        let name = format!("{SETTING}{}", name.replace('_', " "));
        fields.insert(name, (Class::Functional, text(value)));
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

fn lib_pins(lib: &LibSymbol) -> Vec<String> {
    let pins = lib
        .pins
        .iter()
        .map(|p| format!("{} {} ({})", p.number, p.name, p.kind));
    let mut pins: Vec<String> = pins.collect();
    pins.sort_by_key(|p| natural(p));
    pins.dedup();
    pins
}

fn lib_object(name: &str, lib: &LibSymbol) -> Object {
    let pins = lib_pins(lib);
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
        "netclass_flag" | "directive_label" => "net class markers",
        "rule_area" => "rule areas",
        _ => "texts and graphics",
    };
    let mut left: BTreeMap<(&str, &str), i64> = BTreeMap::new();
    for item in &old.items {
        *left.entry((group(&item.kind), &item.source)).or_default() += 1;
    }
    for item in &new.items {
        *left.entry((group(&item.kind), &item.source)).or_default() -= 1;
    }
    let mut counts: BTreeMap<&str, (i64, i64)> = BTreeMap::new();
    for ((kind, _), n) in left {
        let (gone, came) = counts.entry(kind).or_default();
        *gone += n.max(0);
        *came += (-n).max(0);
    }
    for (kind, (gone, came)) in counts {
        // An edited item is one that went and one that came.
        let n = gone.max(came);
        if n > 0 {
            // What markers do shows in the nets.
            let area = kind == "rule areas";
            let class = if area {
                Class::Functional
            } else {
                Class::Cosmetic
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
///
/// Returns the new name of each old net that is still there.
pub(crate) fn nets(
    root: &str,
    old: &[Net],
    new: &[Net],
    out: &mut Vec<Record>,
) -> HashMap<String, String> {
    type Key<'a> = (&'a str, &'a str);
    // A symbol whose ID changed is still the same if its reference is.
    fn symbols(nets: &[Net]) -> BTreeMap<&str, &str> {
        let pins = nets.iter().flat_map(|n| &n.pins);
        pins.map(|p| (below_root(&p.symbol), p.reference.as_str()))
            .collect()
    }
    let (before, after) = (symbols(old), symbols(new));
    // Units share a reference, and sometimes a pin, so pair them off in order.
    type Gone<'a> = BTreeMap<(&'a str, &'a str), BTreeSet<&'a str>>;
    fn only<'a>(nets: &'a [Net], other: &BTreeMap<&str, &str>) -> Gone<'a> {
        let mut out = Gone::new();
        for pin in nets.iter().flat_map(|n| &n.pins) {
            let id = below_root(&pin.symbol);
            if !other.contains_key(id) {
                out.entry((&pin.reference, &pin.number))
                    .or_default()
                    .insert(id);
            }
        }
        out
    }
    let fresh = only(new, &before);
    let mut moved: HashMap<(&str, &str), &str> = HashMap::new();
    for ((reference, number), ids) in only(old, &after) {
        let now = fresh.get(&(reference, number)).into_iter().flatten();
        moved.extend(
            ids.into_iter()
                .zip(now)
                .map(|(id, now)| ((id, number), *now)),
        );
    }
    let old_key = |pin: &'_ Pin| -> (String, String) {
        let id = below_root(&pin.symbol);
        let now = moved.get(&(id, pin.number.as_str())).copied();
        (now.unwrap_or(id).to_owned(), pin.number.clone())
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
        if before.classes != net.classes {
            let list = |net: &Net| Some(Field::List(net.classes.iter().cloned().collect()));
            out.push(record(Kind::Modify, net).with("net class", list(before), list(net)));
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
    let names = old.iter().zip(&old_to_new);
    names
        .filter_map(|(o, j)| Some((o.name.clone(), new[(*j)?].name.clone())))
        .collect()
}

/// The symbols and sheets of a file, and the nets of the design it is the root
/// of.
pub(crate) fn schematic_objects(source: &Source, path: &str, cache: &Cache) -> Result<Vec<Object>> {
    let all = Schematics::load(source, cache)?;
    let Some(sheet) = all.sheets.get(path) else {
        return Ok(vec![]);
    };
    let mut out = objects(sheet, &|i| all.describe(path, i));
    if let Some(design) = all.designs.get(path) {
        out.extend(derive(design).iter().map(net_object));
    }
    Ok(out)
}

pub(crate) fn net_object(net: &Net) -> Object {
    let mut pins: Vec<String> = net.pins.iter().map(show).collect();
    pins.sort_by_key(|p| natural(p));
    pins.dedup();
    Object {
        id: format!("net:{}", net.name),
        kind: "net",
        name: unescape(&net.name),
        class: Class::Functional,
        fields: BTreeMap::from([("pins".into(), (Class::Functional, Field::List(pins)))]),
        key: None,
        at: None,
        reads: vec![],
        summary: None,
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

/// Lists the parts of a design under the name of `root`.
fn parts(root: &str, design: &Design, out: &mut BTreeMap<PartKey, Part>) {
    // Parts by reference, each with the units found so far.
    let mut found: BTreeMap<String, Vec<(Part, BTreeSet<i64>)>> = BTreeMap::new();
    for at in &design.uses {
        for symbol in &design.sheets[&at.file].symbols {
            let (reference, unit) = design.instance(at, symbol);
            let (in_bom, dnp) = design.sheet_flags(at);
            if reference.starts_with('#') || !symbol.in_bom || !in_bom {
                continue;
            }
            let (value, footprint) = design.value_and_footprint(at, symbol);
            let mut part = Part {
                value: value.into(),
                footprint: footprint.into(),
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
            out.insert((root.to_owned(), reference.clone(), n), part);
        }
    }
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
    let cache = Cache::default();
    let before = Schematics::load(old, &cache)?;
    let after = Schematics::load(new, &cache)?;
    let tainted = tainted(&before, &after);
    let (mut a, mut b) = (BTreeMap::new(), BTreeMap::new());
    let mut failed = [&before.failed[..], &after.failed[..]].concat();
    let mut any = false;
    for (old, new) in pairs(&before, &after) {
        let sides = [old, new];
        let root = new.or(old).map_or("", Design::root);
        if !sides.iter().flatten().any(|d| files(d.root())) {
            continue;
        }
        any = true;
        if sides
            .iter()
            .flatten()
            .any(|d| tainted.contains_key(d.root()))
        {
            continue;
        }
        if let Some(old) = old {
            parts(root, old, &mut a);
        }
        if let Some(new) = new {
            parts(root, new, &mut b);
            let missing = new.missing.iter();
            failed.extend(
                missing.map(|f| (f.clone(), format!("{root} uses it, but it is not here"))),
            );
        }
    }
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
        let describe = |p: &Part| text(&part_summary(&p.value, &p.footprint, p.dnp));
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
    failed.sort();
    failed.dedup();
    Ok(BomDiff {
        records,
        quantities,
        failed,
        any,
    })
}
