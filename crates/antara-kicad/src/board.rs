//! What a `.kicad_pcb` file contains, reduced to what a comparison needs.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use antara_core::Result;
use antara_core::cbor::{Map, Value};
use antara_core::change::{Class, Field};
use antara_core::model::Object;

use crate::compare::{digest, is_note, text};
use crate::geometry::{self, Shape};
use crate::netlist::{Net, Pin, unescape};
use crate::schematic::Point;
use crate::sexpr::{Document, Node, parse_nm};

/// The copper that connects one net, apart from zones.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Route {
    /// Tracks and arcs.
    pub segments: i64,
    /// Their total length in nanometres.
    pub length: i64,
    /// Vias.
    pub vias: i64,
    /// Copper layers with a track.
    pub layers: BTreeSet<String>,
    /// One hash for each track, arc and via, in ascending order.
    pub pieces: Vec<u64>,
}

/// A drawing on the board itself, by layer group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Graphic {
    /// What to call this kind of drawing.
    pub group: String,
    /// Hash of its content.
    pub hash: u64,
}

/// A board.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Board {
    /// Version of the file format, a date such as 20241229.
    pub version: i64,
    /// Footprints, zones, net classes, page and the board itself.
    pub objects: Vec<Object>,
    /// Pads that belong together.
    pub nets: Vec<Net>,
    /// Routing by net name.
    pub routes: BTreeMap<String, Route>,
    /// Texts and drawings.
    pub graphics: Vec<Graphic>,
}

fn hash(text: &str) -> u64 {
    let bytes = blake3::hash(text.as_bytes());
    u64::from_le_bytes(*bytes.as_bytes().first_chunk().unwrap_or(&[0; 8])) >> 1
}

fn point(node: Option<Node>) -> Point {
    node.map_or((0, 0), |n| (n.nm(1), n.nm(2)))
}

/// Rotation as thousandths of a degree from 0 to 360.
fn angle(node: Option<Node>) -> i64 {
    (node.map_or(0, |n| n.nm(3)) / 1000).rem_euclid(360_000)
}

/// Identity of an item: `uuid`, or `tstamp` before KiCad 8. The eight digits
/// of KiCad 5 become the UUID that later versions turn them into.
fn id(node: Node) -> String {
    let id = node
        .value("uuid")
        .or_else(|| node.value("tstamp"))
        .unwrap_or_default();
    if id.len() == 8 && id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return format!("00000000-0000-0000-0000-0000{}", id.to_ascii_lowercase());
    }
    id.into_owned()
}

/// The layers of an item in a fixed order.
fn layers(node: Node) -> Vec<String> {
    let list = node.get("layers").or_else(|| node.get("layer"));
    let names = list
        .iter()
        .flat_map(|l| l.items().skip(1))
        .filter(|l| !l.is_list());
    let mut names: Vec<String> = names.map(|l| l.text().into_owned()).collect();
    names.sort();
    names
}

/// Describes a drawing in the same words for every KiCad version. `net` is the
/// net it belongs to if it is copper.
fn drawing(node: Node, net: &str) -> String {
    let stroke = node.get("stroke").unwrap_or(node);
    let width = stroke.get("width").map_or(0, |w| w.nm(1));
    let filled = node
        .value("fill")
        .is_some_and(|f| !matches!(&*f, "no" | "none"));
    let mut out = format!("{} {width} {filled} {net} ", layers(node).join(" "));
    match geometry::shape(node) {
        // Its ends and length: how a curve is stored has changed.
        Some(shape) => out.push_str(&shape.describe()),
        // Text boxes, tables, images, dimensions: whatever is there.
        None if !node.name().ends_with("_text") => canonical(node, &mut out),
        None => {
            let name = node.name();
            out.push_str(name.split_once('_').map_or(name, |n| n.1));
            for item in node.items().skip(1) {
                match item.name() {
                    "" => out.push_str(&item.text()),
                    // A rotation of 0 may be left out.
                    "at" => out.push_str(&format!("{:?} {}", point(Some(item)), angle(Some(item)))),

                    "effects" => {
                        let font = item.get("font");
                        for part in ["face", "size", "thickness", "line_spacing"] {
                            if let Some(part) = font.and_then(|f| f.get(part)) {
                                canonical(part, &mut out);
                            }
                        }
                        for style in ["bold", "italic"] {
                            if font.is_some_and(|f| f.flag(style)) {
                                out.push_str(style);
                            }
                        }
                        if let Some(justify) = item.get("justify") {
                            canonical(justify, &mut out);
                        }
                    }
                    _ => continue,
                }
                out.push(' ');
            }
        }
    }
    out
}

/// Writes a node so that equal content gives equal text whatever the KiCad
/// version: numbers as nanometres, no quotes, no IDs and nets.
fn canonical(node: Node, out: &mut String) {
    if !node.is_list() {
        let source = node.source();
        let number = source.starts_with(|c: char| c.is_ascii_digit() || c == '-')
            && source.parse::<f64>().is_ok();
        if number {
            out.push_str(&parse_nm(source).to_string());
        } else {
            out.push_str(&node.text());
        }
        return;
    }
    const SKIP: &[&str] = &[
        "uuid",
        "tstamp",
        "net",
        "net_name",
        "pinfunction",
        "pintype",
        "status",
        "locked",
    ];
    if SKIP.contains(&node.name()) {
        return;
    }
    out.push('(');
    for item in node.items() {
        canonical(item, out);
        out.push(' ');
    }
    out.push(')');
}

fn canonical_text(node: Node) -> String {
    let mut out = String::new();
    canonical(node, &mut out);
    out
}

/// Names of the nets. Up to KiCad 9 items refer to a net by a number that a
/// list at the top explains; since KiCad 10 they hold the name.
struct Nets(HashMap<String, String>);

impl Nets {
    fn of(&self, node: Node) -> String {
        let Some(net) = node.get("net") else {
            return String::new();
        };
        let value = net.arg(1);
        // KiCad 8 writes `/`, KiCad 10 `{slash}`.
        unescape(&match self.0.get(&*value) {
            Some(name) => name.clone(),
            None if net.items().count() > 2 => net.arg(2).into_owned(),
            // An old file with a number that the list lacks.
            None if !self.0.is_empty() => String::new(),
            None => value.into_owned(),
        })
    }
}

impl Board {
    /// Parses a board file.
    pub fn parse(src: &str) -> Result<Board> {
        let doc = Document::parse(src)?;
        let root = doc.root("kicad_pcb")?;
        let listed = root.all("net").filter(|n| n.items().count() > 2);
        let names = Nets(listed.map(|n| (n.arg(1).into(), n.arg(2).into())).collect());
        let mut board = Board::default();
        let mut whole = BTreeMap::new();
        let mut page = BTreeMap::new();
        let mut outline: Vec<Shape> = Vec::new();
        let mut pads: BTreeMap<String, BTreeSet<Pin>> = BTreeMap::new();
        for node in root.items().skip(1) {
            match node.name() {
                "footprint" | "module" => {
                    let footprint = footprint(node, &names);
                    for pad in node.all("pad") {
                        let net = names.of(pad);
                        let number = pad.arg(1).into_owned();
                        if !net.is_empty() && !number.is_empty() {
                            pads.entry(net).or_default().insert(Pin {
                                reference: footprint.name.clone(),
                                number,
                                // Shaped like the path of a schematic symbol.
                                symbol: format!("/board/{}", footprint.id),
                            });
                        }
                    }
                    board.objects.push(footprint);
                }
                "segment" | "arc" | "via" => {
                    board.routes.entry(names.of(node)).or_default().add(node);
                }
                "zone"
                    if node
                        .get("attr")
                        .is_some_and(|a| a.get("teardrop").is_some()) =>
                {
                    // KiCad draws these where a track meets a pad.
                    let outline = node.get("polygon").map(canonical_text).unwrap_or_default();
                    let hash = hash(&format!("{} {outline}", layers(node).join(" ")));
                    board.graphics.push(Graphic {
                        group: TEARDROPS.into(),
                        hash,
                    });
                }
                "zone" => board.objects.push(zone(node, &names)),
                "net_class" => board.objects.push(net_class(node)),
                "general" => {
                    if let Some(thickness) = node.get("thickness") {
                        let field = Field::Length(thickness.nm(1));
                        whole.insert("thickness".to_owned(), (Class::Functional, field));
                    }
                }
                "layers" => {
                    let copper = node.items().skip(1).map(|l| l.arg(1).into_owned());
                    let copper = copper.filter(|l| l.ends_with(".Cu")).collect();
                    whole.insert(
                        "copper layers".into(),
                        (Class::Functional, Field::List(copper)),
                    );
                }
                "setup" => setup(node, &mut whole),
                "title_block" => {
                    for field in node.items().skip(1) {
                        let (key, value) = match field.name() {
                            "comment" => (format!("comment {}", field.arg(1)), field.arg(2)),
                            name => (name.to_owned(), field.arg(1)),
                        };
                        page.insert(key, (Class::Metadata, text(&value)));
                    }
                }
                "version" => {
                    board.version = node.arg(1).parse().unwrap_or(0);
                    page.insert("version".into(), (Class::Metadata, text(&node.arg(1))));
                }
                "generator" | "generator_version" | "host" | "paper" | "page" => {
                    let args: Vec<_> = node.items().skip(1).map(|n| n.text()).collect();
                    page.insert(node.name().into(), (Class::Metadata, text(&args.join(" "))));
                }
                "net" | "embedded_fonts" | "" => {}
                "group" | "generated" | "embedded_files" => {
                    let hash = hash(&canonical_text(node));
                    board.graphics.push(Graphic {
                        group: GROUPS.into(),
                        hash,
                    });
                }
                _ => {
                    let layers = layers(node);
                    if layers.iter().any(|l| l == "Edge.Cuts")
                        && let Some(shape) = geometry::shape(node)
                    {
                        outline.push(shape);
                    }
                    let group = match node.name() {
                        name if name.starts_with("gr_") || DRAWN.contains(&name) => {
                            graphic_group(&layers)
                        }
                        _ => "unknown items",
                    };
                    let hash = hash(&drawing(node, &names.of(node)));
                    board.graphics.push(Graphic {
                        group: group.into(),
                        hash,
                    });
                }
            }
        }
        let (area, size) = geometry::outline(&outline);
        whole.insert(
            "outline area".into(),
            (Class::Functional, Field::Area(area)),
        );
        whole.insert(
            "outline size".into(),
            (Class::Functional, Field::Point(size.0, size.1)),
        );
        board.objects.push(single("board", whole));
        board.objects.push(single("page", page));
        for route in board.routes.values_mut() {
            route.pieces.sort_unstable();
        }
        board.nets = pads
            .into_iter()
            .map(|(name, pins)| {
                let automatic = name.starts_with("Net-(") || name.starts_with("unconnected-(");
                Net {
                    name,
                    automatic,
                    pins,
                    classes: BTreeSet::new(),
                }
            })
            .collect();
        identify(&mut board.objects);
        Ok(board)
    }
}

/// Gives objects that lack an ID, or share one, an ID made from their content.
/// Counting them instead would give every later one another ID as soon as one
/// goes. One that changed gets a new ID and is then found by name or position.
fn identify(objects: &mut [Object]) {
    let mut uses: HashMap<(&'static str, String), usize> = HashMap::new();
    for object in &*objects {
        *uses.entry((object.kind, object.id.clone())).or_default() += 1;
    }
    let mut same: HashMap<String, usize> = HashMap::new();
    for object in objects {
        if object.id.is_empty() || uses[&(object.kind, object.id.clone())] > 1 {
            let content = object.to_cbor().encode();
            let id = format!("content:{}", &blake3::hash(&content).to_hex()[..16]);
            let n = same.entry(id.clone()).or_default();
            object.id = if *n == 0 { id } else { format!("{id}#{n}") };
            *n += 1;
        }
    }
}

/// Name of the group for the copper that KiCad adds around pads.
const TEARDROPS: &str = "teardrops";

/// Name of the group for tuning patterns and other editor aids.
pub const GROUPS: &str = "groups";

/// Drawings whose name does not start with `gr_`.
const DRAWN: &[&str] = &["barcode", "dimension", "image", "point", "table", "target"];

/// What to call drawings on a layer. The outline is compared by its shape as
/// well, but an unclosed one has none.
fn graphic_group(layers: &[String]) -> &'static str {
    let on = |ends: &[&str]| {
        layers
            .iter()
            .any(|l| ends.iter().any(|end| l.ends_with(end)))
    };
    match () {
        () if on(&["Edge.Cuts"]) => "outline drawings",
        // Copper can have its opening in the solder mask with it.
        () if on(&[".Cu"]) => "drawings on copper",
        () if on(&[".Mask", ".Paste"]) => "drawings on mask and paste",
        () => "texts and graphics",
    }
}

/// How much a change to a group of drawings matters.
pub fn graphic_class(group: &str) -> Class {
    match group {
        "texts and graphics" => Class::Cosmetic,
        GROUPS | TEARDROPS => Class::Metadata,
        _ => Class::Functional,
    }
}

fn single(kind: &'static str, fields: BTreeMap<String, (Class, Field)>) -> Object {
    Object {
        id: kind.into(),
        kind,
        name: kind.into(),
        class: Class::Metadata,
        fields,
        key: None,
        at: None,
        reads: vec![],
        summary: None,
    }
}

impl Route {
    fn add(&mut self, node: Node) {
        let names = layers(node);
        let layers = names.join(" ");
        let piece = if node.is("via") {
            self.vias += 1;
            let (at, size, drill) = (point(node.get("at")), node.get("size"), node.get("drill"));
            let (size, drill) = (size.map_or(0, |n| n.nm(1)), drill.map_or(0, |n| n.nm(1)));
            // `blind` or `micro` stands bare after the name.
            let kind = node.arg(1);
            let mut piece = format!("via {at:?} {size} {drill} {layers} {kind}");
            for item in node.items().filter(|i| VIA.contains(&i.name())) {
                add_setting(item, &mut piece);
            }
            piece
        } else {
            self.segments += 1;
            self.layers.extend(names);
            let (a, b) = (point(node.get("start")), point(node.get("end")));
            let middle = node.get("mid").map(|m| point(Some(m)));
            self.length += geometry::length(a, middle, b);
            let width = node.get("width").map_or(0, |n| n.nm(1));
            format!(
                "track {:?} {:?} {middle:?} {width} {layers}",
                a.min(b),
                a.max(b)
            )
        };
        self.pieces.push(hash(&piece));
    }
}

fn footprint(node: Node, names: &Nets) -> Object {
    let at = node.get("at");
    let rotation = angle(at);
    let library = node.arg(1).into_owned();
    let layer = node.value("layer").unwrap_or_default();
    let side = if layer.starts_with("B.") {
        "back"
    } else {
        "front"
    };
    let mut properties: BTreeMap<String, String> = BTreeMap::new();
    for p in node.all("property") {
        properties.insert(p.arg(1).into_owned(), p.arg(2).into_owned());
    }
    // Before KiCad 8, reference and value were texts.
    for t in node.all("fp_text") {
        let name = match &*t.arg(1) {
            "reference" => "Reference",
            "value" => "Value",
            _ => continue,
        };
        properties
            .entry(name.into())
            .or_insert(t.arg(2).into_owned());
    }
    let reference = properties.remove("Reference").unwrap_or_default();
    let attribute = |name: &str| {
        node.get("attr")
            .is_some_and(|a| a.items().skip(1).any(|w| w.source() == name))
    };
    // KiCad 5 had one word for both exclusions.
    let old_virtual = attribute("virtual");
    let (x, y) = point(at);
    let mut fields = BTreeMap::from([
        ("footprint".to_owned(), (Class::Functional, text(&library))),
        ("side".into(), (Class::Functional, text(side))),
        ("position".into(), (Class::Placement, Field::Point(x, y))),
        (
            "rotation".into(),
            (Class::Placement, Field::Angle(rotation)),
        ),
        (
            "locked".into(),
            (Class::Metadata, Field::Bool(node.flag("locked"))),
        ),
        (
            "in BOM".into(),
            (
                Class::Functional,
                Field::Bool(!attribute("exclude_from_bom") && !old_virtual),
            ),
        ),
        (
            "in position file".into(),
            (
                Class::Functional,
                Field::Bool(!attribute("exclude_from_pos_files") && !old_virtual),
            ),
        ),
        (
            "do not populate".into(),
            (Class::Functional, Field::Bool(attribute("dnp"))),
        ),
        ("pads".into(), (Class::Functional, pads(node, rotation))),
    ]);
    for name in OVERRIDES {
        if let Some(value) = node.get(name) {
            let value = match *name {
                "clearance"
                | "solder_mask_margin"
                | "solder_paste_margin"
                | "thermal_width"
                | "thermal_gap" => Field::Length(value.nm(1)),
                _ => {
                    let args = value.items().skip(1).map(|a| a.text().into_owned());
                    text(&args.collect::<Vec<_>>().join("; "))
                }
            };
            // Renamed in KiCad 8.
            let name = name.replace("paste_ratio", "paste_margin_ratio");
            fields.insert(name.replace('_', " "), (Class::Functional, value));
        }
    }
    let mut looks: Vec<String> = Vec::new();
    let mut copper: Vec<String> = Vec::new();
    let mut openings: Vec<String> = Vec::new();
    for item in node.items().skip(2) {
        let name = item.name();
        if name == "property" {
            // Where the text is, not what it says.
            let mut look = String::new();
            item.items()
                .filter(|n| n.is_list())
                .for_each(|n| canonical(n, &mut look));
            looks.push(look);
        } else if name.starts_with("fp_") {
            let drawing = drawing(item, &names.of(item));
            match graphic_group(&layers(item)) {
                "outline drawings" | "drawings on copper" => copper.push(drawing),
                "drawings on mask and paste" => openings.push(drawing),
                _ => looks.push(drawing),
            }
        } else if name == "zone" {
            copper.push(own_zone(item, (x, y), rotation));
        }
    }
    let mut join = |name: &str, class, mut parts: Vec<String>| {
        if !parts.is_empty() {
            parts.sort_unstable();
            fields.insert(name.into(), (class, digest(&parts.join("\n"))));
        }
    };
    join("texts and graphics", Class::Cosmetic, looks);
    join("copper drawings", Class::Functional, copper);
    join("mask and paste drawings", Class::Functional, openings);
    join(
        "3D model",
        Class::Cosmetic,
        node.all("model").map(canonical_text).collect(),
    );
    let value = properties.get("Value").cloned().unwrap_or_default();
    for (name, value) in properties {
        let class = match name.as_str() {
            "Sheetname" | "Sheetfile" | "Sheet name" | "Sheet file" | "Footprint" => continue,
            note if is_note(note) => Class::Metadata,
            _ => Class::Functional,
        };
        if !value.is_empty() && value != "~" {
            let name = if name == "Value" {
                "value".into()
            } else {
                name
            };
            fields.entry(name).or_insert((class, text(&value)));
        }
    }
    // `REF**` is the reference of a footprint that no symbol belongs to.
    let known = !reference.is_empty() && !reference.contains(['*', '?']);
    Object {
        id: id(node),
        kind: "footprint",
        key: known.then(|| reference.clone()),
        name: if reference.is_empty() {
            "footprint".into()
        } else {
            reference
        },
        class: Class::Functional,
        fields,
        at: Some((x, y)),
        reads: vec![],
        summary: Some(if value.is_empty() {
            library
        } else {
            format!("{value}, {library}")
        }),
    }
}

/// Describes a zone inside a footprint. KiCad stores its corners as positions
/// on the board, so turn them back to where they are in the footprint.
fn own_zone(node: Node, at: Point, rotation: i64) -> String {
    let (sin, cos) = (rotation as f64 / 1000.0).to_radians().sin_cos();
    let back = |p: Point| {
        let (x, y) = ((p.0 - at.0) as f64, (p.1 - at.1) as f64);
        (
            (x * cos - y * sin).round() as i64,
            (x * sin + y * cos).round() as i64,
        )
    };
    let mut out = layers(node).join(" ");
    for contour in contours(node) {
        out.push_str(&Shape::closed(contour.into_iter().map(back).collect()).describe());
    }
    for item in node.items().skip(1) {
        if ["keepout", "connect_pads", "min_thickness", "priority"].contains(&item.name()) {
            canonical(item, &mut out);
        }
    }
    out
}

/// The outline of a zone, then its cut-outs.
fn contours(zone: Node) -> Vec<Vec<Point>> {
    zone.all("polygon")
        .filter_map(|p| p.get("pts"))
        .map(geometry::points)
        .collect()
}

/// Settings of a footprint that apply to all its pads.
const OVERRIDES: &[&str] = &[
    "clearance",
    "solder_mask_margin",
    "solder_paste_margin",
    "solder_paste_ratio",
    "solder_paste_margin_ratio",
    "zone_connect",
    "thermal_width",
    "thermal_gap",
    "net_tie_pad_groups",
];

/// How a via is covered, and on which layers it has a ring.
const VIA: &[&str] = &[
    "tenting",
    "covering",
    "plugging",
    "capping",
    "filling",
    "remove_unused_layers",
    "keep_end_layers",
    "padstack",
    "backdrill",
    "tertiary_drill",
    "front_post_machining",
    "back_post_machining",
];

/// Whether a setting says no more than leaving it out would, such as
/// `(tenting (front none) (back none))`.
fn is_off(node: Node) -> bool {
    // Standing alone, a name means yes.
    node.items().count() > 1
        && node.items().skip(1).all(|n| match n.is_list() {
            true => is_off(n),
            false => matches!(n.source(), "no" | "none"),
        })
}

/// The sides of the board that a setting such as `tenting` is on for. KiCad 9
/// writes `(tenting front back)`, KiCad 10 `(tenting (front yes) (back yes))`.
fn sides(node: Node) -> Option<String> {
    let sided = matches!(node.name(), "tenting" | "covering" | "plugging");
    let on = ["front", "back"].into_iter().filter(|side| node.flag(side));
    sided.then(|| on.collect::<Vec<_>>().join(" and "))
}

/// Adds a setting unless it is off, in the same words with and without `yes`.
fn add_setting(node: Node, out: &mut String) {
    if node.items().count() == 1 {
        out.push_str(&format!("({} yes )", node.name()));
    } else if let Some(sides) = sides(node) {
        if !sides.is_empty() {
            out.push_str(&format!("({} {sides} )", node.name()));
        }
    } else if !is_off(node) {
        canonical(node, out);
    }
}

/// The shapes and positions of all pads, relative to the footprint.
fn pads(footprint: Node, rotation: i64) -> Field {
    const SHAPE: &[&str] = &[
        "size",
        "drill",
        "roundrect_rratio",
        "chamfer_ratio",
        "chamfer",
        "rect_delta",
        "primitives",
        "clearance",
        "solder_mask_margin",
        "solder_paste_margin",
        "solder_paste_margin_ratio",
        "zone_connect",
        "thermal_width",
        "thermal_bridge_width",
        "thermal_gap",
        "thermal_bridge_angle",
        "options",
        "property",
        "padstack",
        "tenting",
        "backdrill",
        "tertiary_drill",
        "front_post_machining",
        "back_post_machining",
        "remove_unused_layers",
        "keep_end_layers",
    ];
    let mut all: Vec<String> = Vec::new();
    for pad in footprint.all("pad") {
        let at = pad.get("at");
        // The file has the rotation on the board, not in the footprint.
        let turn = (angle(at) - rotation).rem_euclid(360_000);
        let (number, kind, shape) = (pad.arg(1), pad.arg(2), pad.arg(3));
        let mut layers = layers(pad);
        if kind == "np_thru_hole" {
            // A hole without copper; KiCad 10 writes this one differently.
            for layer in layers.iter_mut().filter(|l| *l == "F&B.Cu") {
                *layer = "*.Cu".into();
            }
            layers.sort();
        }
        let layers = layers.join(" ");
        let mut out = format!("{number} {kind} {shape} {:?} {turn} {layers}", point(at));

        for item in pad.items().filter(|i| SHAPE.contains(&i.name())) {
            add_setting(item, &mut out);
        }
        all.push(out);
    }
    all.sort_unstable();
    digest(&all.join("\n"))
}

fn zone(node: Node, names: &Nets) -> Object {
    let net = match node.value("net_name") {
        Some(name) if !name.is_empty() => unescape(&name),
        _ => names.of(node),
    };
    let layers = layers(node);
    let contours = contours(node);
    let (left, top) = geometry::bounds(contours.first().map_or(&[], Vec::as_slice)).0;
    let shapes: Vec<Shape> = contours.iter().cloned().map(Shape::closed).collect();
    let (area, size) = geometry::outline(&shapes);
    let length = |n: Option<Node>| Field::Length(n.map_or(0, |n| n.nm(1)));
    let functional = |field| (Class::Functional, field);
    let mut fields = BTreeMap::from([
        ("layers".to_owned(), functional(Field::List(layers.clone()))),
        ("area".into(), functional(Field::Area(area))),
        ("size".into(), functional(Field::Point(size.0, size.1))),
        (
            "outline".into(),
            functional(digest(&format!("{contours:?}"))),
        ),
    ]);
    if let Some(keepout) = node.get("keepout") {
        // Older versions list fewer things, so only name what is forbidden.
        let forbidden = keepout
            .items()
            .skip(1)
            .filter(|r| r.arg(1) == "not_allowed");
        let forbidden = forbidden
            .map(|r| r.name().replace("copperpour", "copper pour"))
            .collect();
        fields.insert("keep out".into(), functional(Field::List(forbidden)));
    } else {
        let priority = node
            .value("priority")
            .and_then(|p| p.parse().ok())
            .unwrap_or(0);
        let pads = node.get("connect_pads");
        let fill = node.get("fill");
        let style = pads.and_then(|p| p.items().nth(1)).filter(|n| !n.is_list());
        let style = style.map_or("thermal relief", |s| match s.source() {
            "yes" => "solid",
            "no" => "none",
            "thru_hole_only" => "thermal relief for through holes",
            other => other,
        });
        if style.starts_with("thermal") {
            let setting = |name| length(fill.and_then(|f| f.get(name)));
            fields.insert("thermal gap".into(), functional(setting("thermal_gap")));
            fields.insert(
                "thermal width".into(),
                functional(setting("thermal_bridge_width")),
            );
        }
        fields.extend([
            ("net".into(), functional(text(&net))),
            ("priority".into(), functional(Field::Int(priority))),
            ("pad connection".into(), functional(text(style))),
            (
                "clearance".into(),
                functional(length(pads.and_then(|p| p.get("clearance")))),
            ),
            (
                "minimum width".into(),
                functional(length(node.get("min_thickness"))),
            ),
            (
                "filled".into(),
                functional(Field::Bool(fill.is_some_and(|f| f.arg(1) == "yes"))),
            ),
        ]);
        // Only written where it is not the default.
        let hatched = fill.is_some_and(|f| f.value("mode").is_some_and(|m| m == "hatch"));
        for item in fill.iter().flat_map(|f| f.items().skip(1)) {
            let name = item.name();
            let shown = match name {
                "smoothing" => item.arg(1) != "none",
                // Mode 0, to remove all islands, is the default.
                "island_removal_mode" => item.arg(1) != "0",
                // The size only counts for the mode that removes small islands.
                "island_area_min" => {
                    fill.is_some_and(|f| f.value("island_removal_mode").is_some_and(|m| m == "2"))
                }
                "radius" => true,
                _ => name.starts_with("hatch") && hatched,
            };
            if shown {
                let value = if matches!(name, "smoothing" | "island_removal_mode") {
                    text(&item.arg(1))
                } else {
                    text(&canonical_text(item))
                };
                fields.insert(name.replace('_', " "), functional(value));
            }
        }
        let pattern = if hatched { "hatched" } else { "solid" };
        fields.insert("fill".into(), functional(text(pattern)));
    }
    let filled: Vec<String> = node.all("filled_polygon").map(canonical_text).collect();
    if !filled.is_empty() {
        // KiCad computes it from everything else; it changes with every edit.
        fields.insert(
            "filled copper".into(),
            (Class::Metadata, digest(&filled.join("\n"))),
        );
    }
    let given = node.value("name").filter(|n| !n.is_empty());
    let name = given.map(|n| n.into_owned()).unwrap_or_else(|| {
        let what = match () {
            () if node.get("keepout").is_some() => "keep-out",
            () if net.is_empty() => "(no net)",
            () => &net,
        };
        format!("{what} on {}", layers.join(" "))
    });
    Object {
        id: id(node),
        kind: "zone",
        name,
        class: Class::Functional,
        fields,
        key: None,
        at: Some((left, top)),
        reads: if net.is_empty() {
            vec![]
        } else {
            vec![format!("net:{net}")]
        },
        summary: Some(format!("{:.1} mm²", area as f64 / 1e6)),
    }
}

/// Net classes were part of the board before KiCad 6.
fn net_class(node: Node) -> Object {
    let mut fields = BTreeMap::new();
    let mut members = Vec::new();
    for item in node.items().skip(3) {
        if item.is("add_net") {
            members.push(item.arg(1).into_owned());
        } else {
            let name = item.name().replace('_', " ");
            fields.insert(name, (Class::Functional, Field::Length(item.nm(1))));
        }
    }
    members.sort();
    fields.insert("nets".into(), (Class::Functional, Field::List(members)));
    let name = node.arg(1).into_owned();
    Object {
        id: format!("class:{name}"),
        kind: "net class",
        name,
        class: Class::Functional,
        fields,
        key: None,
        at: None,
        reads: vec![],
        summary: None,
    }
}

/// Stackup and board-wide rules.
fn setup(node: Node, fields: &mut BTreeMap<String, (Class, Field)>) {
    for item in node.items().skip(1) {
        match item.name() {
            "stackup" => {
                for layer in item.items().skip(1) {
                    let (name, first) = match layer.name() {
                        "layer" => (format!("stackup {}", layer.arg(1)), 2),
                        other => (other.replace('_', " "), 1),
                    };
                    let words: Vec<String> = layer
                        .items()
                        .skip(first)
                        .map(|p| match p.is_list() {
                            true => format!("{} {}", p.name(), p.arg(1)),
                            false => p.text().into_owned(),
                        })
                        .collect();
                    fields.insert(name, (Class::Functional, text(&words.join(", "))));
                }
            }
            "pcbplotparams" | "aux_axis_origin" | "grid_origin" | "visible_elements"
            | "user_trace_width" | "user_via" | "user_diff_pair" | "" => {}
            name => {
                // Such as the clearance of the solder mask.
                let field = match item.items().nth(1).map(|v| v.source().parse::<f64>()) {
                    Some(Ok(_)) if item.items().count() == 2 => Field::Length(item.nm(1)),
                    _ => match sides(item) {
                        Some(sides) if sides.is_empty() => text("none"),
                        Some(sides) => text(&sides),
                        None => text(&canonical_text(item)),
                    },
                };
                fields.insert(name.replace('_', " "), (Class::Functional, field));
            }
        }
    }
}

// The cache keeps boards as CBOR arrays. It is thrown away when `FORMAT`
// changes, so the layout needs no field numbers.

/// Version of the cached form and of what the parser puts into it. Raise it
/// whenever either changes.
pub const FORMAT: u32 = 1;

fn texts<'a>(items: impl IntoIterator<Item = &'a String>) -> Value {
    Value::Array(items.into_iter().map(|s| s.as_str().into()).collect())
}

impl Board {
    /// Encodes the board for the cache.
    pub fn encode(&self) -> Vec<u8> {
        let nets = self.nets.iter().map(|n| {
            let pins = n
                .pins
                .iter()
                .flat_map(|p| [&p.reference, &p.number, &p.symbol]);
            Value::Array(vec![
                n.name.as_str().into(),
                Value::Bool(n.automatic),
                texts(pins),
            ])
        });
        let routes = self.routes.iter().map(|(name, r)| {
            let pieces = r.pieces.iter().flat_map(|p| p.to_le_bytes()).collect();
            Value::Array(vec![
                name.as_str().into(),
                Value::Int(r.segments),
                Value::Int(r.length),
                Value::Int(r.vias),
                texts(&r.layers),
                Value::Bytes(pieces),
            ])
        });
        let graphics = self.graphics.iter();
        let graphics = graphics
            .map(|g| Value::Array(vec![g.group.as_str().into(), Value::Int(g.hash as i64)]));
        let map = Map::from([
            (
                0,
                Value::Array(self.objects.iter().map(Object::to_cbor).collect()),
            ),
            (1, Value::Array(nets.collect())),
            (2, Value::Array(routes.collect())),
            (3, Value::Array(graphics.collect())),
            (4, Value::Int(self.version)),
        ]);
        Value::Map(map).encode()
    }

    /// Decodes a cached board; `None` if it is not valid.
    pub fn decode(bytes: &[u8]) -> Option<Board> {
        let map = Value::decode_map(bytes).ok()?;
        let list = |key: u64| map.get(&key).and_then(Value::as_array);
        let owned = |v: &Value| v.as_text().map(str::to_owned);
        const KINDS: &[&str] = &["footprint", "zone", "net class", "board", "page"];
        let objects = list(0)?
            .iter()
            .map(|o| Object::from_cbor(o, KINDS))
            .collect::<Option<_>>()?;
        let net = |v: &Value| {
            let [name, automatic, pins] = v.as_array()? else {
                return None;
            };
            let mut set = BTreeSet::new();
            for pin in pins.as_array()?.chunks(3) {
                let [reference, number, symbol] = pin else {
                    return None;
                };
                let (reference, number) = (owned(reference)?, owned(number)?);
                set.insert(Pin {
                    reference,
                    number,
                    symbol: owned(symbol)?,
                });
            }
            Some(Net {
                name: owned(name)?,
                automatic: *automatic == Value::Bool(true),
                pins: set,
                classes: BTreeSet::new(),
            })
        };
        let route = |v: &Value| {
            let [name, segments, length, vias, layers, pieces] = v.as_array()? else {
                return None;
            };
            let pieces = pieces.as_bytes()?.as_chunks().0;
            let route = Route {
                segments: segments.as_int()?,
                length: length.as_int()?,
                vias: vias.as_int()?,
                layers: layers
                    .as_array()?
                    .iter()
                    .map(owned)
                    .collect::<Option<_>>()?,
                pieces: pieces.iter().map(|p| u64::from_le_bytes(*p)).collect(),
            };
            Some((owned(name)?, route))
        };
        let graphic = |v: &Value| {
            let [group, hash] = v.as_array()? else {
                return None;
            };
            Some(Graphic {
                group: owned(group)?,
                hash: hash.as_u64()?,
            })
        };
        Some(Board {
            version: map.get(&4)?.as_int()?,
            objects,
            nets: list(1)?.iter().map(net).collect::<Option<_>>()?,
            routes: list(2)?.iter().map(route).collect::<Option<_>>()?,
            graphics: list(3)?.iter().map(graphic).collect::<Option<_>>()?,
        })
    }
}
