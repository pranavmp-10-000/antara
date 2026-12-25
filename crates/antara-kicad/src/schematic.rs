//! What a `.kicad_sch` file contains.

use std::collections::{BTreeMap, HashMap};

use antara_core::Result;

use crate::sexpr::{Document, Node};

/// A position in nanometres; y grows downwards.
pub type Point = (i64, i64);

/// Position, rotation in degrees and mirroring of a symbol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Placement {
    pub at: Point,
    pub angle: i64,
    pub mirror_x: bool,
    pub mirror_y: bool,
}

impl Placement {
    /// Where a point of the library symbol, whose y grows upwards, ends up.
    pub fn apply(&self, (x, y): Point) -> Point {
        let (x, y) = (x, -y);
        let (x, y) = match self.angle.rem_euclid(360) {
            90 => (y, -x),
            180 => (-x, -y),
            270 => (-y, x),
            _ => (x, y),
        };
        let x = if self.mirror_y { -x } else { x };
        let y = if self.mirror_x { -y } else { y };
        (self.at.0 + x, self.at.1 + y)
    }
}

/// A pin of a library symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibPin {
    pub number: String,
    pub name: String,
    /// Electrical type, such as `power_in`.
    pub kind: String,
    pub at: Point,
    pub hidden: bool,
    /// Unit it belongs to; 0 for all of them.
    pub unit: i64,
    /// Body style it belongs to; 0 for all of them.
    pub style: i64,
    /// Name and type of alternate functions.
    pub alternates: Vec<(String, String)>,
}

/// How far a power symbol's net reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Power {
    Global,
    Sheet,
}

/// An embedded library symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibSymbol {
    pub pins: Vec<LibPin>,
    pub power: Option<Power>,
    /// Source text without the parts that differ between saves.
    pub source: String,
}

/// Reference and unit of a symbol in one use of its sheet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instance {
    pub reference: String,
    pub unit: Option<i64>,
    /// KiCad 6 could keep these here and leave the property empty.
    pub value: String,
    pub footprint: String,
}

/// A placed symbol.
#[derive(Debug, Clone)]
pub struct Symbol {
    pub uuid: String,
    pub lib_id: String,
    /// Key into [`Sheet::lib`].
    pub lib_key: String,
    pub placement: Placement,
    pub unit: i64,
    pub style: i64,
    pub in_bom: bool,
    pub on_board: bool,
    pub dnp: bool,
    pub exclude_from_sim: bool,
    /// Name and value, in file order.
    pub properties: Vec<(String, String)>,
    /// Alternate function chosen for a pin number.
    pub alternates: HashMap<String, String>,
    /// By path of the sheet, such as `/<root uuid>/<sheet uuid>`.
    pub instances: BTreeMap<String, Instance>,
    /// Where the texts are drawn, and other things that only affect looks.
    pub look: String,
    /// Settings that Antara has no name for, so that a change still shows.
    pub other: Vec<(String, String)>,
}

impl Symbol {
    pub fn property(&self, name: &str) -> &str {
        self.properties
            .iter()
            .find(|p| p.0 == name)
            .map_or("", |p| &p.1)
    }
}

/// A straight wire or bus segment.
#[derive(Debug, Clone, Copy)]
pub struct Line {
    pub a: Point,
    pub b: Point,
    pub bus: bool,
}

impl Line {
    /// Whether a point lies on the segment, ends included.
    pub fn touches(&self, p: Point) -> bool {
        let ((ax, ay), (bx, by)) = (self.a, self.b);
        let within = |v: i64, a: i64, b: i64| a.min(b) <= v && v <= a.max(b);
        let cross = |a: i64, b: i64| i128::from(a) * i128::from(b);
        within(p.0, ax, bx)
            && within(p.1, ay, by)
            && cross(bx - ax, p.1 - ay) == cross(by - ay, p.0 - ax)
    }
}

/// Kind of a label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LabelKind {
    Local,
    Hierarchical,
    Global,
}

/// A net label.
#[derive(Debug, Clone)]
pub struct Label {
    pub kind: LabelKind,
    pub text: String,
    pub at: Point,
}

/// A pin on the frame of a hierarchical sheet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SheetPin {
    pub uuid: String,
    pub name: String,
    pub shape: String,
    pub at: Point,
}

/// A hierarchical sheet symbol.
#[derive(Debug, Clone)]
pub struct SubSheet {
    pub uuid: String,
    pub name: String,
    pub file: String,
    pub pins: Vec<SheetPin>,
    pub in_bom: bool,
    pub on_board: bool,
    pub dnp: bool,
    pub at: Point,
    pub size: Point,
    /// Properties other than name and file.
    pub properties: Vec<(String, String)>,
    pub exclude_from_sim: bool,
    /// Lines and colours.
    pub look: String,
    /// Settings that Antara has no name for.
    pub other: Vec<(String, String)>,
}

/// A marker that gives the net it touches a net class.
#[derive(Debug, Clone)]
pub struct Directive {
    pub at: Point,
    /// Such as `HV`.
    pub class: String,
}

/// Something that only matters for the drawing, or that Antara has no name for.
#[derive(Debug, Clone)]
pub struct Item {
    pub uuid: String,
    pub kind: String,
    pub source: String,
}

/// One schematic file.
#[derive(Debug, Default)]
pub struct Sheet {
    pub uuid: String,
    pub lib: BTreeMap<String, LibSymbol>,
    pub symbols: Vec<Symbol>,
    pub lines: Vec<Line>,
    pub junctions: Vec<Point>,
    pub no_connects: Vec<Point>,
    /// The two ends of each bus entry.
    pub entries: Vec<Line>,
    pub labels: Vec<Label>,
    pub sheets: Vec<SubSheet>,
    pub bus_aliases: HashMap<String, Vec<String>>,
    /// References of KiCad 6, which only the root file holds, by path of the
    /// symbol.
    pub symbol_instances: HashMap<String, Instance>,
    /// Net class markers.
    pub directives: Vec<Directive>,
    /// Wires, labels, texts and graphics, for comparison.
    pub items: Vec<Item>,
    /// Title block, paper and other settings of the page.
    pub page: BTreeMap<String, String>,
}

fn point(node: Option<Node>) -> Point {
    node.map_or((0, 0), |n| (n.nm(1), n.nm(2)))
}

fn text(node: Node, name: &str) -> String {
    node.value(name).unwrap_or_default().into_owned()
}

fn uuid(node: Node) -> String {
    text(node, "uuid")
}

/// A flag whose absence means "yes".
fn yes_unless_no(node: Node, name: &str) -> bool {
    node.value(name).is_none_or(|v| v != "no")
}

impl Sheet {
    /// Parses a schematic file.
    pub fn parse(src: &str) -> Result<Sheet> {
        let doc = Document::parse(src)?;
        let root = doc.root("kicad_sch")?;
        let mut sheet = Sheet::default();
        for node in root.items().skip(1) {
            sheet.item(node);
        }
        Ok(sheet)
    }

    fn item(&mut self, node: Node) {
        match node.name() {
            "uuid" => self.uuid = node.arg(1).into_owned(),
            "lib_symbols" => {
                let symbols = node.all("symbol");
                self.lib = symbols
                    .map(|n| (n.arg(1).into_owned(), lib_symbol(n)))
                    .collect();
            }
            "symbol" => self.symbols.push(symbol(node)),
            "sheet" => self.sheets.push(sub_sheet(node)),
            "symbol_instances" => {
                for path in node.all("path") {
                    self.symbol_instances
                        .insert(path.arg(1).into_owned(), instance(path));
                }
            }
            "bus_alias" => {
                let members = node.get("members");
                let members = members.iter().flat_map(|m| m.items().skip(1));
                let members = members.map(|m| m.text().into_owned()).collect();
                self.bus_aliases.insert(node.arg(1).into_owned(), members);
            }
            "wire" | "bus" => {
                let points: Vec<Point> = node
                    .get("pts")
                    .iter()
                    .flat_map(|p| p.all("xy"))
                    .map(|xy| point(Some(xy)))
                    .collect();
                let bus = node.is("bus");
                self.lines.extend(points.windows(2).map(|p| Line {
                    a: p[0],
                    b: p[1],
                    bus,
                }));
                self.other(node);
            }
            "junction" => {
                self.junctions.push(point(node.get("at")));
                self.other(node);
            }
            "no_connect" => {
                self.no_connects.push(point(node.get("at")));
                self.other(node);
            }
            "bus_entry" => {
                let (a, size) = (point(node.get("at")), point(node.get("size")));
                let b = (a.0 + size.0, a.1 + size.1);
                self.entries.push(Line { a, b, bus: false });
                self.other(node);
            }
            kind @ ("label" | "global_label" | "hierarchical_label") => {
                let kind = match kind {
                    "label" => LabelKind::Local,
                    "global_label" => LabelKind::Global,
                    _ => LabelKind::Hierarchical,
                };
                let (text, at) = (node.arg(1).into_owned(), point(node.get("at")));
                self.labels.push(Label { kind, text, at });
                self.other(node);
            }
            "netclass_flag" | "directive_label" => {
                let class = properties(node)
                    .into_iter()
                    .find(|(name, _)| name == "Netclass");
                let class = class.map_or_else(String::new, |(_, class)| class);
                self.directives.push(Directive {
                    at: point(node.get("at")),
                    class,
                });
                self.other(node);
            }
            // Page numbers are per project; KiCad rewrites them freely.
            "sheet_instances" | "" => {}
            "title_block" => {
                for field in node.items().skip(1) {
                    let (key, value) = match field.name() {
                        "comment" => (format!("comment {}", field.arg(1)), field.arg(2)),
                        name => (name.to_owned(), field.arg(1)),
                    };
                    self.page.insert(key, value.into_owned());
                }
            }
            name @ ("version" | "generator" | "generator_version" | "paper" | "embedded_fonts") => {
                let args: Vec<_> = node.items().skip(1).map(|n| n.text()).collect();
                self.page.insert(name.to_owned(), args.join(" "));
            }
            _ => self.other(node),
        }
    }

    fn other(&mut self, node: Node) {
        let (kind, source) = (node.name().to_owned(), squeeze(node, &["uuid"]));
        self.items.push(Item {
            uuid: uuid(node),
            kind,
            source,
        });
    }
}

/// The source of a node with single spaces and without the lists in `skip`,
/// so that only real differences remain.
pub fn squeeze(node: Node, skip: &[&str]) -> String {
    fn write(node: Node, skip: &[&str], out: &mut String) {
        if !node.is_list() {
            return out.push_str(node.source());
        }
        out.push('(');
        for (n, item) in node
            .items()
            .filter(|i| !skip.contains(&i.name()))
            .enumerate()
        {
            if n > 0 {
                out.push(' ');
            }
            write(item, skip, out);
        }
        out.push(')');
    }
    let mut out = String::new();
    write(node, skip, &mut out);
    out
}

fn instance(path: Node) -> Instance {
    let unit = path.value("unit").and_then(|u| u.parse().ok());
    Instance {
        reference: text(path, "reference"),
        unit,
        value: text(path, "value"),
        footprint: text(path, "footprint"),
    }
}

/// Children of a symbol that are read one by one, or that say nothing.
const SYMBOL: &[&str] = &[
    "at",
    "body_style",
    "convert",
    "default_instance",
    "dnp",
    "exclude_from_sim",
    "fields_autoplaced",
    "in_bom",
    "instances",
    "lib_id",
    "lib_name",
    "mirror",
    "on_board",
    "pin",
    "property",
    "unit",
    "uuid",
];

/// The same for a sheet.
const SHEET: &[&str] = &[
    "at",
    "dnp",
    "exclude_from_sim",
    "fields_autoplaced",
    "fill",
    "in_bom",
    "instances",
    "on_board",
    "pin",
    "property",
    "size",
    "stroke",
    "uuid",
];

/// Everything that is not in `known`, by name. What one use of a sheet has
/// beyond a reference and a unit, such as variants, counts as well.
fn other(node: Node, known: &[&str]) -> Vec<(String, String)> {
    let mut found: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for item in node
        .items()
        .skip(1)
        .filter(|i| i.is_list() && !known.contains(&i.name()))
    {
        found
            .entry(item.name().into())
            .or_default()
            .push(squeeze(item, &[]));
    }
    let paths = node.get("instances").into_iter().flat_map(|i| i.items());
    for path in paths.flat_map(|project| project.all("path")) {
        for item in path.items().skip(1).filter(|i| i.is_list()) {
            if !matches!(
                item.name(),
                "reference" | "unit" | "page" | "value" | "footprint"
            ) {
                found
                    .entry(item.name().into())
                    .or_default()
                    .push(squeeze(item, &[]));
            }
        }
    }
    found
        .into_iter()
        .map(|(name, all)| (name, all.join(" ")))
        .collect()
}

fn symbol(node: Node) -> Symbol {
    let at = node.get("at");
    let mirror = node.value("mirror").unwrap_or_default();
    let placement = Placement {
        at: point(at),
        angle: at.map_or(0, |a| a.nm(3) / 1_000_000),
        mirror_x: mirror == "x",
        mirror_y: mirror == "y",
    };
    let number = |name| node.value(name).and_then(|v| v.parse().ok()).unwrap_or(1);
    let lib_id = text(node, "lib_id");
    let mut instances = BTreeMap::new();
    for project in node.get("instances").iter().flat_map(|i| i.all("project")) {
        for path in project.all("path") {
            instances.insert(path.arg(1).into_owned(), instance(path));
        }
    }
    let mut look = String::new();
    for property in node.all("property") {
        // Without the name and value, which are compared on their own.
        property
            .items()
            .filter(|n| n.is_list() && !n.is("uuid"))
            .for_each(|n| {
                look.push_str(&squeeze(n, &[]));
            });
    }
    Symbol {
        uuid: uuid(node),
        lib_key: node
            .value("lib_name")
            .map_or_else(|| lib_id.clone(), |n| n.into_owned()),
        lib_id,
        placement,
        unit: number("unit"),
        style: if node.get("body_style").is_some() {
            number("body_style")
        } else {
            number("convert")
        },
        in_bom: yes_unless_no(node, "in_bom"),
        on_board: yes_unless_no(node, "on_board"),
        dnp: node.flag("dnp"),
        exclude_from_sim: node.flag("exclude_from_sim"),
        properties: properties(node),
        other: other(node, SYMBOL),
        alternates: node
            .all("pin")
            .filter_map(|p| Some((p.arg(1).into_owned(), p.value("alternate")?.into_owned())))
            .collect(),
        instances,
        look,
    }
}

fn properties(node: Node) -> Vec<(String, String)> {
    // `(property private "name" "value")` hides a property in the editor.
    let skip = |p: Node| usize::from(p.items().nth(1).is_some_and(|n| n.source() == "private"));
    let all = node.all("property");
    all.map(|p| {
        (
            p.arg(1 + skip(p)).into_owned(),
            p.arg(2 + skip(p)).into_owned(),
        )
    })
    .collect()
}

fn sub_sheet(node: Node) -> SubSheet {
    let mut properties = properties(node);
    // KiCad 6 wrote "Sheet name" and "Sheet file".
    let mut take = |names: [&str; 2]| {
        let found = properties.iter().position(|p| names.contains(&&*p.0));
        found.map_or_else(String::new, |i| properties.remove(i).1)
    };
    let (name, file) = (
        take(["Sheetname", "Sheet name"]),
        take(["Sheetfile", "Sheet file"]),
    );
    let pins = node.all("pin").map(|p| SheetPin {
        uuid: uuid(p),
        name: p.arg(1).into_owned(),
        shape: p.arg(2).into_owned(),
        at: point(p.get("at")),
    });
    SubSheet {
        uuid: uuid(node),
        name,
        file,
        pins: pins.collect(),
        in_bom: yes_unless_no(node, "in_bom"),
        on_board: yes_unless_no(node, "on_board"),
        dnp: node.flag("dnp"),
        at: point(node.get("at")),
        size: point(node.get("size")),
        properties,
        exclude_from_sim: node.flag("exclude_from_sim"),
        look: ["stroke", "fill"]
            .iter()
            .filter_map(|n| Some(squeeze(node.get(n)?, &[])))
            .collect(),
        other: other(node, SHEET),
    }
}

fn lib_symbol(node: Node) -> LibSymbol {
    let name = node.arg(1);
    let base = name.rsplit_once(':').map_or(&*name, |(_, base)| base);
    let mut pins = Vec::new();
    for part in node.all("symbol") {
        // Parts are called `<name>_<unit>_<style>`.
        let part_name = part.arg(1);
        let suffix = part_name.strip_prefix(base).unwrap_or(&part_name);
        let mut numbers = suffix.rsplit('_').map(|n| n.parse().unwrap_or(0));
        let (style, unit) = (numbers.next().unwrap_or(0), numbers.next().unwrap_or(0));
        for pin in part.all("pin") {
            pins.push(LibPin {
                number: text(pin, "number"),
                name: text(pin, "name"),
                kind: pin.arg(1).into_owned(),
                at: point(pin.get("at")),
                hidden: pin.flag("hide"),
                unit,
                style,
                alternates: pin
                    .all("alternate")
                    .map(|a| (a.arg(1).into_owned(), a.arg(2).into_owned()))
                    .collect(),
            });
        }
    }
    let power = node.get("power").map(|p| match &*p.arg(1) {
        "local" => Power::Sheet,
        _ => Power::Global,
    });
    LibSymbol {
        pins,
        power,
        source: squeeze(node, &[]),
    }
}
