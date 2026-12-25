//! Which pins are connected, derived from the drawing the way KiCad does it.
//!
//! Each sheet file is first split into groups of touching items. The groups of
//! every use of every sheet are then joined by label names, power symbols,
//! hierarchical pins and buses, and each resulting net gets KiCad's name.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use crate::schematic::{Instance, LabelKind, LibPin, Line, Point, Power, Sheet, Symbol};

/// Limits that stop a hostile hierarchy from exhausting memory.
const MAX_DEPTH: usize = 64;
const MAX_USES: usize = 10_000;
/// Most members of a bus, nested ones included.
const MAX_BUS: u64 = 4096;

/// One use of a sheet file in the hierarchy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Use {
    /// UUIDs from the root, such as `/<root>/<sheet>`.
    pub path: String,
    /// Names from the root, such as `/Power/`.
    pub name: String,
    /// Path of the file.
    pub file: String,
    /// Number of sheets above this one.
    pub depth: usize,
    /// Index of the use that contains it and of the sheet symbol there.
    parent: Option<(usize, usize)>,
}

/// A pin in a net.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pin {
    /// Reference designator of the symbol.
    pub reference: String,
    /// Pin number.
    pub number: String,
    /// Path of the sheet and UUID of the symbol, which survive renumbering.
    pub symbol: String,
}

/// A set of connected pins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Net {
    /// Name that KiCad gives the net.
    pub name: String,
    /// Whether the name was made up from a pin rather than given by the user.
    pub automatic: bool,
    /// Pins in order.
    pub pins: BTreeSet<Pin>,
    /// Net classes that markers in the drawing give it.
    pub classes: BTreeSet<String>,
}

/// The files of a design below one root sheet.
#[derive(Debug, Default)]
pub struct Design {
    /// Parsed files by path.
    pub sheets: BTreeMap<String, Arc<Sheet>>,
    /// Every use of a sheet, parents before children; the root comes first.
    pub uses: Vec<Use>,
    /// Members of named buses. KiCad 10 keeps them in the project file, older
    /// versions in any of the sheets; they apply everywhere.
    pub aliases: HashMap<String, Vec<String>>,
    /// Sheet files that the design names but that could not be loaded.
    pub missing: BTreeSet<String>,
}

impl Design {
    /// Loads the root file and everything below it. `load` returns `None` for
    /// files that are missing or damaged; those sheets stay empty. `project` is
    /// the text of the `.kicad_pro` file, if there is one.
    pub fn load(
        root: &str,
        project: Option<&str>,
        load: &mut dyn FnMut(&str) -> Option<Arc<Sheet>>,
    ) -> Design {
        let mut design = Design::default();
        let Some(sheet) = load(root) else {
            design.missing.insert(root.into());
            return design;
        };
        design.uses.push(Use {
            path: format!("/{}", sheet.uuid),
            name: "/".into(),
            file: root.into(),
            depth: 0,
            parent: None,
        });
        design.sheets.insert(root.into(), sheet);
        let mut next = 0;
        while next < design.uses.len() {
            let above = design.uses[next].clone();
            let subs = design.sheets[&above.file].sheets.iter().enumerate();
            let subs: Vec<_> = subs
                .map(|(i, s)| (i, s.uuid.clone(), s.name.clone(), s.file.clone()))
                .collect();
            for (index, uuid, name, file) in subs {
                let file = resolve(root, &above.file, &file);
                if above.depth >= MAX_DEPTH
                    || design.uses.len() >= MAX_USES
                    || design.is_inside(next, &file)
                {
                    continue;
                }
                if !design.sheets.contains_key(&file) {
                    let Some(sheet) = load(&file) else {
                        design.missing.insert(file);
                        continue;
                    };
                    design.sheets.insert(file.clone(), sheet);
                }
                design.uses.push(Use {
                    path: format!("{}/{uuid}", above.path),
                    name: format!("{}{}/", above.name, escape(&name)),
                    file,
                    depth: above.depth + 1,
                    parent: Some((next, index)),
                });
            }
            next += 1;
        }
        design.aliases = project.map(project_aliases).unwrap_or_default();
        for sheet in design.sheets.values() {
            for (name, members) in &sheet.bus_aliases {
                design
                    .aliases
                    .entry(name.clone())
                    .or_insert_with(|| members.clone());
            }
        }
        design
    }

    /// Path of the root file; empty for a design that could not be loaded.
    pub fn root(&self) -> &str {
        self.uses.first().map_or("", |u| &u.file)
    }

    /// Whether a use is, or lies within, the sheet `file`.
    fn is_inside(&self, mut at: usize, file: &str) -> bool {
        loop {
            if self.uses[at].file == file {
                return true;
            }
            match self.uses[at].parent {
                Some((above, _)) => at = above,
                None => return false,
            }
        }
    }

    /// Whether the parts of a sheet count for the BOM, and whether they are
    /// left out of assembly, according to the sheets that contain it.
    pub fn sheet_flags(&self, at: &Use) -> (bool, bool) {
        let (mut in_bom, mut dnp) = (true, false);
        let mut above = at.parent;
        while let Some((parent, index)) = above {
            let parent = &self.uses[parent];
            let sheet = &self.sheets[&parent.file].sheets[index];
            in_bom &= sheet.in_bom;
            dnp |= sheet.dnp;
            above = parent.parent;
        }
        (in_bom, dnp)
    }

    fn find_instance<'a>(&'a self, at: &Use, symbol: &'a Symbol) -> Option<&'a Instance> {
        symbol.instances.get(&at.path).or_else(|| {
            // KiCad 6 keeps them in the root file, without the root's UUID.
            let below = at.path[1..]
                .split_once('/')
                .map_or(String::new(), |p| format!("/{}", p.1));
            let root = self.sheets.get(&self.uses[0].file)?;
            root.symbol_instances
                .get(&format!("{below}/{}", symbol.uuid))
        })
    }

    /// Reference and unit of a symbol in one use of its sheet.
    pub fn instance<'a>(&'a self, at: &Use, symbol: &'a Symbol) -> (&'a str, i64) {
        match self.find_instance(at, symbol) {
            Some(i) => (&i.reference, i.unit.unwrap_or(symbol.unit)),
            None => (symbol.property("Reference"), symbol.unit),
        }
    }

    /// Value and footprint of a symbol in one use of its sheet.
    pub fn value_and_footprint<'a>(&'a self, at: &Use, symbol: &'a Symbol) -> (&'a str, &'a str) {
        let (value, footprint) = (symbol.property("Value"), symbol.property("Footprint"));
        let instance = self.find_instance(at, symbol);
        let or = |own: &'a str, other: fn(&Instance) -> &String| match instance {
            Some(i) if own.is_empty() => other(i).as_str(),
            _ => own,
        };
        (or(value, |i| &i.value), or(footprint, |i| &i.footprint))
    }
}

/// Reads `schematic.bus_aliases` of a project file.
fn project_aliases(text: &str) -> HashMap<String, Vec<String>> {
    let project: serde_json::Value = serde_json::from_str(text).unwrap_or_default();
    let aliases = project["schematic"]["bus_aliases"].as_object();
    let members = |v: &serde_json::Value| {
        let names = v.as_array().into_iter().flatten();
        names
            .filter_map(|n| n.as_str().map(str::to_owned))
            .collect()
    };
    aliases
        .into_iter()
        .flatten()
        .map(|(name, v)| (name.clone(), members(v)))
        .collect()
}

/// Path of a sheet file named in `parent`.
pub(crate) fn resolve(root: &str, parent: &str, file: &str) -> String {
    let file = file.replace('\\', "/");
    let (base, file) = match file.strip_prefix("${KIPRJMOD}/") {
        Some(rest) => (root, rest),
        None => (parent, file.as_str()),
    };
    let mut parts: Vec<&str> = base.split('/').collect();
    parts.pop();
    for part in file.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    parts.join("/")
}

/// Pins of a placed symbol with the given unit.
pub fn pins<'a>(sheet: &'a Sheet, symbol: &Symbol, unit: i64) -> impl Iterator<Item = &'a LibPin> {
    let style = symbol.style;
    let lib = sheet.lib.get(&symbol.lib_key);
    lib.into_iter()
        .flat_map(|lib| &lib.pins)
        .filter(move |pin| {
            (pin.unit == 0 || pin.unit == unit) && (pin.style == 0 || pin.style == style)
        })
}

/// Disjoint sets.
#[derive(Default)]
struct Sets(Vec<usize>);

impl Sets {
    fn add(&mut self) -> usize {
        self.0.push(self.0.len());
        self.0.len() - 1
    }

    fn find(&mut self, mut i: usize) -> usize {
        while self.0[i] != i {
            self.0[i] = self.0[self.0[i]];
            i = self.0[i];
        }
        i
    }

    fn join(&mut self, a: usize, b: usize) {
        let (a, b) = (self.find(a), self.find(b));
        self.0[a.max(b)] = a.min(b);
    }
}

/// Touching items of one sheet.
#[derive(Debug, Default, Clone)]
struct Group {
    bus: bool,
    /// Symbol, and pin within the library symbol.
    pins: Vec<(usize, usize)>,
    labels: Vec<usize>,
    /// Sheet symbol, and pin on its frame.
    sheet_pins: Vec<(usize, usize)>,
    no_connect: bool,
    /// Net class markers.
    directives: Vec<usize>,
}

/// Finds the lines through a point without looking at all of them.
struct LineIndex<'a> {
    lines: &'a [Line],
    by_x: HashMap<i64, Vec<usize>>,
    by_y: HashMap<i64, Vec<usize>>,
    sloped: Vec<usize>,
}

impl<'a> LineIndex<'a> {
    fn new(lines: &'a [Line]) -> LineIndex<'a> {
        let (mut by_x, mut by_y) = (HashMap::<_, Vec<_>>::new(), HashMap::<_, Vec<_>>::new());
        let mut sloped = Vec::new();
        for (i, line) in lines.iter().enumerate() {
            if line.a.0 == line.b.0 {
                by_x.entry(line.a.0).or_default().push(i);
            } else if line.a.1 == line.b.1 {
                by_y.entry(line.a.1).or_default().push(i);
            } else {
                sloped.push(i);
            }
        }
        LineIndex {
            lines,
            by_x,
            by_y,
            sloped,
        }
    }

    fn through(&self, p: Point) -> impl Iterator<Item = usize> {
        let near = self
            .by_x
            .get(&p.0)
            .into_iter()
            .chain(self.by_y.get(&p.1))
            .flatten();
        near.chain(&self.sloped)
            .copied()
            .filter(move |i| self.lines[*i].touches(p))
    }
}

/// Splits a sheet into groups. `unit` gives the unit of each symbol.
fn groups(sheet: &Sheet, unit: &dyn Fn(usize) -> i64) -> Vec<Group> {
    let mut sets = Sets::default();
    for _ in &sheet.lines {
        sets.add();
    }
    let index = LineIndex::new(&sheet.lines);
    // One set for each point that has something other than a bus on it.
    let mut points: HashMap<Point, usize> = HashMap::new();
    let mut at = |sets: &mut Sets, p: Point| *points.entry(p).or_insert_with(|| sets.add());
    for (i, line) in sheet.lines.iter().enumerate().filter(|(_, l)| !l.bus) {
        for end in [line.a, line.b] {
            let point = at(&mut sets, end);
            sets.join(i, point);
        }
    }
    let mut bus_ends: HashMap<Point, usize> = HashMap::new();
    for (i, line) in sheet.lines.iter().enumerate().filter(|(_, l)| l.bus) {
        for end in [line.a, line.b] {
            let first = *bus_ends.entry(end).or_insert(i);
            sets.join(i, first);
        }
    }
    let on_bus = |p| index.through(p).find(|i| sheet.lines[*i].bus);
    for junction in &sheet.junctions {
        let mut first = [None; 2];
        for i in index.through(*junction) {
            let first = first[usize::from(sheet.lines[i].bus)].get_or_insert(i);
            sets.join(i, *first);
        }
        if let Some(wire) = first[0] {
            let point = at(&mut sets, *junction);
            sets.join(wire, point);
        }
    }
    for entry in &sheet.entries {
        let (a, b) = (on_bus(entry.a), on_bus(entry.b));
        if a.is_none() && b.is_none() {
            let (a, b) = (at(&mut sets, entry.a), at(&mut sets, entry.b));
            sets.join(a, b);
        }
    }

    // Everything below belongs to the set at its position.
    let mut labels = Vec::new();
    for (i, label) in sheet.labels.iter().enumerate() {
        // A label may sit anywhere along a line.
        let mut lines = index.through(label.at);
        let set = match lines.next() {
            Some(line) => line,
            None => at(&mut sets, label.at),
        };
        labels.push((set, i));
    }
    let mut directives = Vec::new();
    for (i, directive) in sheet.directives.iter().enumerate() {
        let set = match index.through(directive.at).next() {
            Some(line) => line,
            None => at(&mut sets, directive.at),
        };
        directives.push((set, i));
    }
    let mut sheet_pins = Vec::new();
    for (s, sub) in sheet.sheets.iter().enumerate() {
        for (p, pin) in sub.pins.iter().enumerate() {
            let set = match bus_ends.get(&pin.at) {
                Some(bus) => *bus,
                None => at(&mut sets, pin.at),
            };
            sheet_pins.push((set, (s, p)));
        }
    }
    let mut pins = Vec::new();
    for (s, symbol) in sheet.symbols.iter().enumerate() {
        let Some(lib) = sheet.lib.get(&symbol.lib_key) else {
            continue;
        };
        let unit = unit(s);
        for (p, pin) in lib.pins.iter().enumerate() {
            if (pin.unit == 0 || pin.unit == unit) && (pin.style == 0 || pin.style == symbol.style)
            {
                pins.push((at(&mut sets, symbol.placement.apply(pin.at)), (s, p)));
            }
        }
    }
    let no_connects: Vec<usize> = sheet
        .no_connects
        .iter()
        .map(|p| at(&mut sets, *p))
        .collect();

    let mut found: BTreeMap<usize, Group> = BTreeMap::new();
    for (set, label) in labels {
        found.entry(sets.find(set)).or_default().labels.push(label);
    }
    for (set, directive) in directives {
        found
            .entry(sets.find(set))
            .or_default()
            .directives
            .push(directive);
    }
    for (set, pin) in sheet_pins {
        found
            .entry(sets.find(set))
            .or_default()
            .sheet_pins
            .push(pin);
    }
    for (set, pin) in pins {
        found.entry(sets.find(set)).or_default().pins.push(pin);
    }
    for set in no_connects {
        found.entry(sets.find(set)).or_default().no_connect = true;
    }
    for (i, _) in sheet.lines.iter().enumerate().filter(|(_, l)| l.bus) {
        if let Some(group) = found.get_mut(&sets.find(i)) {
            group.bus = true;
        }
    }
    found.into_values().collect()
}

/// A net on a bus.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Member {
    /// Name of the net on this sheet.
    name: String,
    /// What finds the same member of a bus with another name: the index in a
    /// vector counted from its lowest one, or the name inside a group.
    key: String,
}

/// The members of a bus label, or `None` if it names a single net.
fn bus_members(text: &str, aliases: &HashMap<String, Vec<String>>) -> Option<Vec<Member>> {
    let mut budget = MAX_BUS as usize;
    bus_members_at(text, aliases, 0, &mut budget)
}

fn bus_members_at(
    text: &str,
    aliases: &HashMap<String, Vec<String>>,
    depth: usize,
    budget: &mut usize,
) -> Option<Vec<Member>> {
    if depth > 8 {
        return None;
    }
    if let Some((prefix, range)) = text.strip_suffix(']').and_then(|t| t.rsplit_once('['))
        && let Some((a, b)) = range.split_once("..")
        && let (Ok(a), Ok(b)) = (a.parse::<i64>(), b.parse::<i64>())
        && a.abs_diff(b) < MAX_BUS
        && !range.contains('}')
    {
        let prefix = escape(prefix);
        let first = a.min(b);
        let member = |i: i64| Member {
            name: format!("{prefix}{i}"),
            key: (i - first).to_string(),
        };
        return Some((first..=a.max(b)).map(member).collect());
    }
    let body = text.strip_suffix('}')?;
    // The brace that matches the last one; names may have braces themselves.
    let mut open = 1;
    let start = body.char_indices().rev().find(|(_, c)| {
        open += i32::from(*c == '}') - i32::from(*c == '{');
        open == 0
    });
    let (prefix, inside) = (&body[..start?.0], &body[start?.0 + 1..]);
    // `~{RESET}` is a name with an overbar, and `{slash}` an escaped sign.
    if prefix.ends_with(['~', '^', '_']) || is_escape(inside) {
        return None;
    }
    let mut out = Vec::new();
    let mut names: Vec<String> = Vec::new();
    for name in inside.split([' ', ',']).filter(|n| !n.is_empty()) {
        match aliases.get(name) {
            Some(members) => names.extend(members.iter().cloned()),
            None => names.push(name.to_owned()),
        }
    }
    for name in names {
        // An alias can contain itself several times over.
        let Some(left) = budget.checked_sub(1) else {
            break;
        };
        *budget = left;
        let nested = bus_members_at(&name, aliases, depth + 1, budget);
        let nested = nested.map(|m| m.into_iter().map(|m| m.name).collect());
        for name in nested.unwrap_or_else(|| vec![name]) {
            let name = escape(&name);
            let full = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}.{name}")
            };
            out.push(Member {
                name: full,
                key: name,
            });
        }
    }
    Some(out)
}

/// Names that KiCad writes in braces in place of signs it reserves.
const ESCAPES: &[(&str, &str)] = &[
    ("slash", "/"),
    ("backslash", "\\"),
    ("dblquote", "\""),
    ("quote", "'"),
    ("lt", "<"),
    ("gt", ">"),
    ("colon", ":"),
    ("brace", "{"),
    ("bar", "|"),
    ("space", " "),
    ("tab", "\t"),
    ("return", "\n"),
];

fn is_escape(name: &str) -> bool {
    ESCAPES.iter().any(|(escape, _)| *escape == name)
}

/// Escapes a label, pin or sheet name for use in a net name.
fn escape(name: &str) -> String {
    name.replace('/', "{slash}")
}

/// Turns a name with `{slash}` and the like into what KiCad shows.
pub fn unescape(name: &str) -> String {
    let mut out = name.to_owned();
    for (escape, sign) in ESCAPES {
        if out.contains('{') {
            out = out.replace(&format!("{{{escape}}}"), sign);
        }
    }
    out
}

/// How strongly something names a net. Later is stronger.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Strength {
    Pin,
    SheetPin,
    Hierarchical,
    Local,
    LocalPower,
    GlobalPower,
    Global,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Driver {
    strength: Strength,
    name: String,
    depth: usize,
}

impl Driver {
    /// KiCad's order of preference between two sheets, best first.
    fn rank(&self) -> impl Ord + '_ {
        use std::cmp::Reverse;
        let strong = self.strength >= Strength::Hierarchical;
        let made_up = self.name.contains("-Pad");
        (
            Reverse(strong.then_some(self.strength)),
            self.depth,
            made_up,
            &self.name,
        )
    }
}

/// Derives every net of a design that has pins.
pub fn derive(design: &Design) -> Vec<Net> {
    let mut nets = Joined::default();
    for (u, used) in design.uses.iter().enumerate() {
        nets.add_use(design, u, used);
    }
    nets.finish()
}

/// The nets of all sheets while they are being joined.
#[derive(Default)]
struct Joined {
    sets: Sets,
    /// Set for a net name on one use of a sheet, or anywhere if global.
    named: HashMap<(Option<usize>, String), usize>,
    drivers: Vec<(usize, Driver)>,
    pins: Vec<(usize, Pin)>,
    classes: Vec<(usize, String)>,
}

impl Joined {
    /// The set for a name that is global, but that also joins local labels of
    /// the same name on the sheet `u`.
    fn global(&mut self, u: usize, name: &str) -> usize {
        let (global, local) = (self.name(None, name), self.name(Some(u), name));
        self.sets.join(global, local);
        global
    }

    fn name(&mut self, sheet: Option<usize>, name: &str) -> usize {
        let sets = &mut self.sets;
        *self
            .named
            .entry((sheet, name.to_owned()))
            .or_insert_with(|| sets.add())
    }

    fn drive(&mut self, set: usize, strength: Strength, name: String, depth: usize) {
        self.drivers.push((
            set,
            Driver {
                strength,
                name,
                depth,
            },
        ));
    }

    fn add_use(&mut self, design: &Design, u: usize, used: &Use) {
        let sheet = &design.sheets[&used.file];
        let unit = |s: usize| design.instance(used, &sheet.symbols[s]).1;
        for group in groups(sheet, &unit) {
            let bus = group.bus
                || group
                    .labels
                    .iter()
                    .any(|l| bus_members(&sheet.labels[*l].text, &design.aliases).is_some());
            if bus {
                self.add_bus(design, u, used, sheet, &group);
            } else {
                self.add_group(design, u, used, sheet, &group);
            }
        }
    }

    /// Index of the use that a sheet symbol opens.
    fn child(design: &Design, u: usize, sheet: usize) -> Option<usize> {
        design
            .uses
            .iter()
            .position(|c| c.parent == Some((u, sheet)))
    }

    fn add_group(&mut self, design: &Design, u: usize, used: &Use, sheet: &Sheet, group: &Group) {
        let set = self.sets.add();
        for directive in &group.directives {
            self.classes
                .push((set, sheet.directives[*directive].class.clone()));
        }
        let depth = used.depth;
        for label in group.labels.iter().map(|l| &sheet.labels[*l]) {
            let global = label.kind == LabelKind::Global;
            let text = escape(&label.text);
            let named = if global {
                self.global(u, &text)
            } else {
                self.name(Some(u), &text)
            };
            self.sets.join(set, named);
            let (strength, name) = match label.kind {
                LabelKind::Global => (Strength::Global, text),
                LabelKind::Local => (Strength::Local, format!("{}{text}", used.name)),
                LabelKind::Hierarchical => (Strength::Hierarchical, format!("{}{text}", used.name)),
            };
            self.drive(set, strength, name, depth);
        }
        for &(s, p) in &group.sheet_pins {
            let pin = &sheet.sheets[s].pins[p];
            let name = escape(&pin.name);
            self.drive(
                set,
                Strength::SheetPin,
                format!("{}{name}", used.name),
                depth,
            );
            if let Some(child) = Joined::child(design, u, s) {
                let below = self.name(Some(child), &name);
                self.sets.join(set, below);
            }
        }
        let single = group.no_connect
            || (group.pins.len() == 1 && group.labels.is_empty() && group.sheet_pins.is_empty());
        for &(s, p) in &group.pins {
            let symbol = &sheet.symbols[s];
            let lib = &sheet.lib[&symbol.lib_key];
            let pin = &lib.pins[p];
            let (reference, unit) = design.instance(used, symbol);
            let alternate = symbol.alternates.get(&pin.number);
            let alternate = alternate.and_then(|a| pin.alternates.iter().find(|(n, _)| n == a));
            let (name, kind) = alternate.map_or((&pin.name, &pin.kind), |(n, k)| (n, k));

            if kind == "power_in" && (lib.power.is_some() || pin.hidden) {
                let value = design.value_and_footprint(used, symbol).0;
                let net = if lib.power.is_some() { value } else { name };
                let net = &escape(net);
                if lib.power == Some(Power::Sheet) {
                    let named = self.name(Some(u), net);
                    self.sets.join(set, named);
                    self.drive(
                        set,
                        Strength::LocalPower,
                        format!("{}{net}", used.name),
                        depth,
                    );
                } else {
                    let named = self.global(u, net);
                    self.sets.join(set, named);
                    self.drive(set, Strength::GlobalPower, net.clone(), depth);
                }
            } else if !reference.starts_with('#') {
                let units = lib.pins.iter().map(|p| p.unit).max().unwrap_or(0) > 1;
                let auto = auto_name(
                    sheet, symbol, reference, unit, units, pin, name, kind, single,
                );
                self.drive(set, Strength::Pin, auto, depth);
            }
            // KiCad leaves parts that are not on the board out of its netlist.
            if !reference.starts_with('#') && symbol.on_board {
                self.pins.push((
                    set,
                    Pin {
                        reference: reference.to_owned(),
                        number: pin.number.clone(),
                        symbol: format!("{}/{}", used.path, symbol.uuid),
                    },
                ));
            }
        }
    }

    /// Joins the nets that a bus carries between labels and sheets.
    fn add_bus(&mut self, design: &Design, u: usize, used: &Use, sheet: &Sheet, group: &Group) {
        let mut by_key: HashMap<String, usize> = HashMap::new();
        let mut connect = |all: &mut Joined, key: &str, set: usize| {
            let first = *by_key.entry(key.to_owned()).or_insert(set);
            all.sets.join(first, set);
        };
        let mut labelled = false;
        for label in group.labels.iter().map(|l| &sheet.labels[*l]) {
            let global = label.kind == LabelKind::Global;
            for member in bus_members(&label.text, &design.aliases).unwrap_or_default() {
                labelled = true;
                let set = match global {
                    true => self.global(u, &member.name),
                    false => self.name(Some(u), &member.name),
                };
                let (strength, name) = match label.kind {
                    LabelKind::Global => (Strength::Global, member.name),
                    LabelKind::Local => (Strength::Local, format!("{}{}", used.name, member.name)),
                    LabelKind::Hierarchical => (
                        Strength::Hierarchical,
                        format!("{}{}", used.name, member.name),
                    ),
                };
                self.drive(set, strength, name, used.depth);
                connect(self, &member.key, set);
            }
        }
        for &(s, p) in &group.sheet_pins {
            let pin = &sheet.sheets[s].pins[p];
            let child = Joined::child(design, u, s);
            for member in bus_members(&pin.name, &design.aliases).unwrap_or_default() {
                if let Some(child) = child {
                    let set = self.name(Some(child), &member.name);
                    connect(self, &member.key, set);
                }
                if !labelled {
                    let set = self.name(Some(u), &member.name);
                    let name = format!("{}{}", used.name, member.name);
                    self.drive(set, Strength::SheetPin, name, used.depth);
                    connect(self, &member.key, set);
                }
            }
        }
        for directive in &group.directives {
            let class = &sheet.directives[*directive].class;
            self.classes
                .extend(by_key.values().map(|set| (*set, class.clone())));
        }
    }

    fn finish(mut self) -> Vec<Net> {
        let mut best: HashMap<usize, Driver> = HashMap::new();
        for (set, driver) in std::mem::take(&mut self.drivers) {
            let set = self.sets.find(set);
            match best.get(&set) {
                Some(b) if b.rank() <= driver.rank() => {}
                _ => {
                    best.insert(set, driver);
                }
            }
        }
        let mut classes: HashMap<usize, BTreeSet<String>> = HashMap::new();
        for (set, class) in std::mem::take(&mut self.classes) {
            if !class.is_empty() {
                classes
                    .entry(self.sets.find(set))
                    .or_default()
                    .insert(class);
            }
        }
        let mut nets: HashMap<usize, Net> = HashMap::new();
        for (set, pin) in std::mem::take(&mut self.pins) {
            let set = self.sets.find(set);
            let net = nets.entry(set).or_insert_with(|| {
                let driver = best.get(&set);
                Net {
                    name: driver.map_or_else(String::new, |d| d.name.clone()),
                    automatic: driver.is_none_or(|d| d.strength == Strength::Pin),
                    pins: BTreeSet::new(),
                    classes: classes.remove(&set).unwrap_or_default(),
                }
            });
            net.pins.insert(pin);
        }
        let mut nets: Vec<Net> = nets.into_values().collect();
        nets.sort_by(|a, b| (&a.name, &a.pins).cmp(&(&b.name, &b.pins)));
        nets
    }
}

/// The name KiCad makes up for a net that only a pin names.
#[allow(clippy::too_many_arguments)]
fn auto_name(
    sheet: &Sheet,
    symbol: &Symbol,
    reference: &str,
    unit: i64,
    units: bool,
    pin: &LibPin,
    name: &str,
    kind: &str,
    single: bool,
) -> String {
    let unconnected = single || kind == "no_connect";
    let prefix = if unconnected { "unconnected" } else { "Net" };
    let shown = if name == "~" { "" } else { name };
    if shown.is_empty() || shown == pin.number {
        return format!("{prefix}-({reference}-Pad{})", pin.number);
    }
    let letter = if units {
        unit_letters(unit)
    } else {
        String::new()
    };
    let twin = pins(sheet, symbol, unit).any(|p| p.name == pin.name && p.number != pin.number);
    let pad = if unconnected || twin {
        format!("-Pad{}", pin.number)
    } else {
        String::new()
    };
    format!("{prefix}-({reference}{letter}-{}{pad})", escape(shown))
}

/// `A` for unit 1 up to `Z`, then `AA`.
fn unit_letters(unit: i64) -> String {
    let (mut n, mut out) = (unit, Vec::new());
    while n > 0 {
        out.push(b'A' + ((n - 1) % 26) as u8);
        n = (n - 1) / 26;
    }
    out.iter().rev().map(|b| *b as char).collect()
}
