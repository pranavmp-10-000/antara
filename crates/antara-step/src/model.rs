//! What a STEP file describes: parts, their bodies and how they are put
//! together.
//!
//! What this leaves out on purpose, because it changes without an edit or
//! follows from the rest: the header, numbering and order of entities, people,
//! dates and approvals, the stated accuracy, and curves in the coordinates of
//! a surface. Every other entity that is not understood is kept as a hash, so
//! that a change of it is still noticed.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::part21::{Entity, File, Param};
use crate::shape::{Item, Point, add, cross, dot, scale, sub, undirected, unit};

type Result<T> = std::result::Result<T, String>;

/// Nesting limit of geometry.
const MAX_DEPTH: usize = 100;
/// How many entities to look at. A file can refer to the same ones over and
/// over, so its size does not limit this.
const MAX_VISITS: usize = 100_000_000;
/// Longest description of a single face or edge.
const MAX_TAG: usize = 16 << 20;
/// Directions and angles are multiplied by this before they are compared with
/// lengths, so that they are compared to 1e-8.
const DIRECTION: f64 = 100.0;
/// The same for numbers whose meaning is not known.
const PLAIN: f64 = 1000.0;
/// Name of a part or body without one.
pub const UNNAMED: &str = "unnamed";

/// Where a part is placed: three axes and the origin.
pub type Place = [Point; 4];

/// A solid or surface.
#[derive(Debug, Clone, PartialEq)]
pub struct Body {
    /// Its own name; often empty.
    pub name: String,
    /// Whether it is closed.
    pub solid: bool,
    /// Number of faces with each type of surface.
    pub kinds: BTreeMap<String, usize>,
    /// Number of cylinders with each diameter, in millionths of a millimetre.
    pub cylinders: BTreeMap<i64, usize>,
    /// The faces, then the edges.
    pub items: Vec<Item>,
    /// How many of the items are faces.
    pub faces: usize,
    /// Middle of its corners. Only good for telling whether it moved.
    pub center: Point,
    /// Colour, and a hash of everything about its looks.
    pub style: Option<(String, u64)>,
    /// The hash for each face that has its own looks, by its place.
    pub face_styles: BTreeMap<usize, u64>,
}

/// A part that is used in another one.
#[derive(Debug, Clone, PartialEq)]
pub struct Use {
    /// Name of this use, such as `Bolt_1`.
    pub name: String,
    /// Which part it is.
    pub part: usize,
    /// Where it is; `None` if the file says so in a way that is not
    /// understood.
    pub place: Option<Place>,
    /// Which one it is in drawings and parts lists; often empty.
    pub designator: String,
    /// What the file says about this use; often empty.
    pub description: String,
}

/// A part or assembly.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Part {
    /// Its name.
    pub name: String,
    /// Other things that the file says about it.
    pub info: BTreeMap<&'static str, String>,
    /// Its own bodies.
    pub bodies: Vec<Body>,
    /// Parts in it.
    pub uses: Vec<Use>,
}

/// Everything in a file.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Model {
    /// All parts; those that are not used in another are the top ones.
    pub parts: Vec<Part>,
    /// Hashes of what is not understood, by type. The second hash of each also
    /// depends on which faces it refers to.
    pub other: BTreeMap<String, Vec<(u64, u64)>>,
}

/// Entities that say nothing about the design.
const NOISE: [&str; 36] = [
    "APPLICATION_CONTEXT",
    "APPLICATION_PROTOCOL_DEFINITION",
    "APPROVAL",
    "APPROVAL_DATE_TIME",
    "APPROVAL_PERSON_ORGANIZATION",
    "APPROVAL_ROLE",
    "APPROVAL_STATUS",
    "APPLIED_APPROVAL_ASSIGNMENT",
    "APPLIED_DATE_AND_TIME_ASSIGNMENT",
    "APPLIED_ORGANIZATION_ASSIGNMENT",
    "APPLIED_PERSON_AND_ORGANIZATION_ASSIGNMENT",
    "APPLIED_SECURITY_CLASSIFICATION_ASSIGNMENT",
    "CALENDAR_DATE",
    "CC_DESIGN_APPROVAL",
    "CC_DESIGN_DATE_AND_TIME_ASSIGNMENT",
    "CC_DESIGN_PERSON_AND_ORGANIZATION_ASSIGNMENT",
    "CC_DESIGN_SECURITY_CLASSIFICATION",
    "COORDINATED_UNIVERSAL_TIME_OFFSET",
    "DATE_AND_TIME",
    "DATE_TIME_ROLE",
    "DESIGN_CONTEXT",
    "DIMENSIONAL_EXPONENTS",
    "LOCAL_TIME",
    "MECHANICAL_CONTEXT",
    "ORGANIZATION",
    "PERSON",
    "PERSON_AND_ORGANIZATION",
    "PERSON_AND_ORGANIZATION_ROLE",
    "PRODUCT_CATEGORY",
    "PRODUCT_CATEGORY_RELATIONSHIP",
    "PRODUCT_CONTEXT",
    "PRODUCT_DEFINITION_CONTEXT",
    "PRODUCT_RELATED_PRODUCT_CATEGORY",
    "SECURITY_CLASSIFICATION",
    "SECURITY_CLASSIFICATION_LEVEL",
    "UNCERTAINTY_MEASURE_WITH_UNIT",
];

/// Types of bodies and where their shells are.
fn is_body(kind: &str) -> bool {
    matches!(
        kind,
        "MANIFOLD_SOLID_BREP"
            | "BREP_WITH_VOIDS"
            | "FACETED_BREP"
            | "SHELL_BASED_SURFACE_MODEL"
            | "FACE_BASED_SURFACE_MODEL"
    )
}

/// Representations have to be looked at item by item, except those that hold
/// a curve in the coordinates of a surface.
fn is_representation(kind: &str) -> bool {
    kind.ends_with("REPRESENTATION") && kind != "DEFINITIONAL_REPRESENTATION"
}

/// Points, curves, surfaces and what bounds them. They mean nothing unless a
/// shape refers to them.
fn is_geometry(kind: &str) -> bool {
    is_position(kind)
        || kind.ends_with("_LOOP")
        || kind.ends_with("_SHELL")
        || kind.ends_with("_BOUND")
        || matches!(
            kind,
            "ADVANCED_FACE"
                | "FACE_SURFACE"
                | "EDGE_CURVE"
                | "ORIENTED_EDGE"
                | "VERTEX_POINT"
                | "DEFINITIONAL_REPRESENTATION"
        )
}

/// Geometry that is known by its numbers, not by what it is part of.
fn is_position(kind: &str) -> bool {
    kind.starts_with("AXIS")
        || kind.ends_with("_SURFACE") && kind != "FACE_SURFACE"
        || kind.ends_with("_CURVE") && kind != "EDGE_CURVE"
        || kind.starts_with("B_SPLINE")
        || matches!(
            kind,
            "CARTESIAN_POINT"
                | "DIRECTION"
                | "VECTOR"
                | "LINE"
                | "CIRCLE"
                | "ELLIPSE"
                | "HYPERBOLA"
                | "PARABOLA"
                | "PLANE"
                | "PCURVE"
        )
}

fn hash(bytes: &[u8]) -> u64 {
    let hash = blake3::hash(bytes);
    let first = hash.as_bytes().first_chunk().copied();
    u64::from_le_bytes(first.unwrap_or_default())
}

/// Lengths in millimetres and angles in radians.
#[derive(Clone, Copy)]
struct Units {
    length: f64,
    angle: f64,
}

/// What a number of a curve or surface measures.
#[derive(Clone, Copy)]
enum Size {
    Length,
    Angle,
    /// Length of a vector that something is a multiple of.
    Step,
}

/// Which parameters of a curve or surface depend on the units of the file.
fn sizes(kind: &str) -> &'static [(usize, Size)] {
    use Size::{Angle, Length, Step};
    match kind {
        "VECTOR" => &[(2, Step)],
        "CIRCLE"
        | "PARABOLA"
        | "OFFSET_CURVE_3D"
        | "OFFSET_SURFACE"
        | "CYLINDRICAL_SURFACE"
        | "SPHERICAL_SURFACE" => &[(2, Length)],
        "ELLIPSE" | "HYPERBOLA" | "TOROIDAL_SURFACE" | "DEGENERATE_TOROIDAL_SURFACE" => {
            &[(2, Length), (3, Length)]
        }
        "CONICAL_SURFACE" => &[(2, Length), (3, Angle)],
        _ => &[],
    }
}

/// Collects what makes up an item.
#[derive(Default)]
struct Draft {
    tag: String,
    points: Vec<Point>,
    numbers: Vec<f64>,
    /// Whether something in it ends at a parameter.
    trimmed: bool,
}

impl Draft {
    fn item(self) -> Item {
        let points = self.points.len();
        let values = self.points.into_iter().flatten().chain(self.numbers);
        Item {
            tag: hash(self.tag.as_bytes()),
            points,
            values: values.collect(),
        }
    }
}

/// An edge as its faces see it.
#[derive(Clone)]
struct Edge {
    middle: Point,
    tag: u64,
}

struct Reader<'a> {
    file: &'a File<'a>,
    /// Entities that were understood, by their place in the file.
    known: Vec<bool>,
    /// Items of a shape that were not understood.
    unknown: HashSet<u64>,
    visits: usize,
}

/// Reads a model. The error says what is wrong with the file.
pub fn read(bytes: &[u8]) -> Result<Model> {
    let file = File::read(bytes)?;
    let known = vec![false; file.ids().count()];
    Reader {
        file: &file,
        known,
        unknown: HashSet::new(),
        visits: 0,
    }
    .model()
}

/// Drops the counter that OpenCascade adds to the name of a part without one:
/// `Open CASCADE STEP translator 7.8 1`.
fn part_name(name: &str) -> &str {
    match name.trim() {
        "" => UNNAMED,
        n if n.starts_with("Open CASCADE STEP translator") => UNNAMED,
        n => n,
    }
}

fn text(entity: &Entity, n: usize) -> String {
    entity.get(n).and_then(Param::text).unwrap_or_default()
}

fn id(entity: &Entity, n: usize) -> Option<u64> {
    entity.get(n).and_then(Param::id)
}

fn ids(param: Option<&Param>) -> Vec<u64> {
    let list = param.and_then(Param::list).unwrap_or_default();
    list.iter().filter_map(Param::id).collect()
}

fn millionths(n: f64) -> i64 {
    (n * 1e6).round() as i64
}

impl<'a> Reader<'a> {
    /// Counts what looking at an entity costs.
    fn visit(&mut self, id: u64) -> Result<()> {
        self.visits += 1 + self.file.len(id) / 256;
        match self.visits > MAX_VISITS {
            true => Err("the file is too complex".into()),
            false => Ok(()),
        }
    }

    fn get(&mut self, id: u64) -> Result<Entity<'a>> {
        self.visit(id)?;
        self.file.get(id)
    }

    fn mark(&mut self, id: u64) -> bool {
        let at = self.file.index(id);
        at.is_some_and(|at| !std::mem::replace(&mut self.known[at], true))
    }

    /// Marks an entity and everything below it as understood, except what is
    /// in representations.
    fn flood(&mut self, id: u64) {
        let mut stack = vec![id];
        self.mark(id);
        let file = self.file;
        while let Some(next) = stack.pop() {
            if next == id || !is_representation(file.kind(next)) {
                file.refs(next, |r| {
                    if self.mark(r) {
                        stack.push(r);
                    }
                });
            }
        }
    }

    /// Marks an entity that says nothing about the design. What a date, person
    /// or approval is assigned to is not marked: it can be anything.
    fn noise(&mut self, id: u64) {
        let kind = self.file.kind(id);
        let assigns = kind.ends_with("_ASSIGNMENT") || kind.starts_with("CC_DESIGN_");
        match self.file.get(id) {
            Ok(entity) if assigns => {
                self.mark(id);
                let params = entity.parts.iter().flat_map(|(_, params)| params);
                for below in params.filter_map(Param::id) {
                    self.flood(below);
                }
            }
            _ => self.flood(id),
        }
    }

    fn model(mut self) -> Result<Model> {
        let mut found: BTreeMap<&str, Vec<u64>> = BTreeMap::new();
        for id in self.file.ids() {
            let kind = self.file.kind(id);
            if matches!(
                kind,
                "PRODUCT_DEFINITION"
                    | "PRODUCT_DEFINITION_WITH_ASSOCIATED_DOCUMENTS"
                    | "SHAPE_DEFINITION_REPRESENTATION"
                    | "SHAPE_REPRESENTATION_RELATIONSHIP"
                    | "NEXT_ASSEMBLY_USAGE_OCCURRENCE"
                    | "CONTEXT_DEPENDENT_SHAPE_REPRESENTATION"
                    | "STYLED_ITEM"
                    | "OVER_RIDING_STYLED_ITEM"
            ) || kind.ends_with("SHAPE_REPRESENTATION")
                || kind.ends_with("PRESENTATION_REPRESENTATION")
                || NOISE.contains(&kind)
            {
                found.entry(kind).or_default().push(id);
            }
        }
        let all = |kind: &str| found.get(kind).cloned().unwrap_or_default();
        for noise in NOISE.iter().flat_map(|kind| all(kind)) {
            self.noise(noise);
        }

        // Representations that belong to the same part.
        let mut linked: HashMap<u64, Vec<u64>> = HashMap::new();
        for link in all("SHAPE_REPRESENTATION_RELATIONSHIP") {
            let entity = self.get(link)?;
            if let (Some(a), Some(b)) = (id(&entity, 2), id(&entity, 3)) {
                linked.entry(a).or_default().push(b);
                linked.entry(b).or_default().push(a);
                self.mark(link);
            }
        }
        let mut parts: Vec<Part> = Vec::new();
        let mut by_definition: HashMap<u64, usize> = HashMap::new();
        for kind in ["", "_WITH_ASSOCIATED_DOCUMENTS"] {
            for definition in all(&format!("PRODUCT_DEFINITION{kind}")) {
                by_definition.insert(definition, parts.len());
                parts.push(self.part(definition)?);
                self.flood(definition);
            }
        }
        let mut owner: HashMap<u64, usize> = HashMap::new();
        let mut shapes: Vec<(usize, u64)> = Vec::new();
        for link in all("SHAPE_DEFINITION_REPRESENTATION") {
            let entity = self.get(link)?;
            let (Some(shape), Some(what)) = (id(&entity, 0), id(&entity, 1)) else {
                continue;
            };
            let definition = id(&self.get(shape)?, 2);
            if let Some(part) = definition.and_then(|d| by_definition.get(&d)) {
                owner.insert(what, *part);
                shapes.push((*part, what));
                self.flood(link);
            }
        }
        let mut next = 0;
        while let Some((part, shape)) = shapes.get(next).copied() {
            next += 1;
            for other in linked.get(&shape).into_iter().flatten() {
                if !owner.contains_key(other) {
                    owner.insert(*other, part);
                    shapes.push((part, *other));
                }
            }
        }
        // Some files have shapes that belong to no product.
        for (_, list) in found
            .iter()
            .filter(|(k, _)| k.ends_with("SHAPE_REPRESENTATION") && !k.starts_with("CONTEXT_"))
        {
            for shape in list.iter().filter(|s| !owner.contains_key(s)).copied() {
                let entity = self.get(shape)?;
                let items = ids(entity.get(1));
                let useful = |i: &u64| is_body(self.file.kind(*i));
                if items.iter().any(useful) {
                    shapes.push((parts.len(), shape));
                    parts.push(Part {
                        name: part_name(&text(&entity, 0)).to_owned(),
                        ..Part::default()
                    });
                }
            }
        }
        owner.extend(shapes.iter().map(|(part, shape)| (*shape, *part)));

        // Which body and face each of these is, for its looks.
        let mut places: HashMap<u64, (usize, usize, Option<usize>)> = HashMap::new();
        let mut done = HashSet::new();
        next = 0;
        while let Some((part, shape)) = shapes.get(next).copied() {
            next += 1;
            if !done.insert(shape) {
                continue;
            }
            let entity = self.get(shape)?;
            let units = self.representation(shape, &entity)?;
            for item in ids(entity.get(1)) {
                match self.file.kind(item) {
                    kind if is_body(kind) => {
                        let (body, faces) = self.body(item, units)?;
                        let at = parts[part].bodies.len();
                        parts[part].bodies.push(body);
                        places.insert(item, (part, at, None));
                        for (n, face) in faces.into_iter().enumerate() {
                            places.entry(face).or_insert((part, at, Some(n)));
                        }
                        self.flood(item);
                    }
                    "AXIS2_PLACEMENT_3D" => self.flood(item),
                    "MAPPED_ITEM" => {
                        let entity = self.get(item)?;
                        let (Some(map), Some(target)) = (id(&entity, 1), id(&entity, 2)) else {
                            continue;
                        };
                        let map = self.get(map)?;
                        let (Some(origin), Some(source)) = (id(&map, 0), id(&map, 1)) else {
                            continue;
                        };
                        let child = match owner.get(&source) {
                            Some(child) => *child,
                            None => {
                                let name = text(&self.get(source)?, 0);
                                owner.insert(source, parts.len());
                                shapes.push((parts.len(), source));
                                parts.push(Part {
                                    name: part_name(&name).to_owned(),
                                    ..Part::default()
                                });
                                parts.len() - 1
                            }
                        };
                        let from = self.units_of(source)?;
                        let place = self.between((origin, from), (target, units))?;
                        match place {
                            Some(_) => self.flood(item),
                            None => drop(self.unknown.insert(item)),
                        }
                        let name = text(&entity, 0);
                        parts[part].uses.push(Use {
                            name,
                            part: child,
                            place,
                            designator: String::new(),
                            description: String::new(),
                        });
                    }
                    _ => drop(self.unknown.insert(item)),
                }
            }
        }

        // Where the parts of an assembly are.
        let mut placed: HashMap<u64, Option<Place>> = HashMap::new();
        for link in all("CONTEXT_DEPENDENT_SHAPE_REPRESENTATION") {
            let entity = self.get(link)?;
            let (Some(relation), Some(shape)) = (id(&entity, 0), id(&entity, 1)) else {
                continue;
            };
            let Some(usage) = id(&self.get(shape)?, 2) else {
                continue;
            };
            let place = self.placement(relation, usage, &owner, &by_definition)?;
            if place.is_some() {
                self.flood(link);
            }
            placed.insert(usage, place);
        }
        for usage in all("NEXT_ASSEMBLY_USAGE_OCCURRENCE") {
            let entity = self.get(usage)?;
            let part = |n| id(&entity, n).and_then(|d| by_definition.get(&d)).copied();
            if let (Some(parent), Some(child)) = (part(3), part(4)) {
                self.flood(usage);
                let place = placed.remove(&usage).flatten();
                parts[parent].uses.push(Use {
                    name: text(&entity, 1),
                    part: child,
                    place,
                    designator: text(&entity, 5),
                    description: text(&entity, 2),
                });
            }
        }
        // Programs that have no name for a use write nothing or the name of
        // the part.
        for part in 0..parts.len() {
            for at in 0..parts[part].uses.len() {
                let usage = &parts[part].uses[at];
                let name = match part_name(&usage.name) {
                    UNNAMED => parts[usage.part].name.clone(),
                    name => name.to_owned(),
                };
                parts[part].uses[at].name = name;
            }
        }

        for kind in ["STYLED_ITEM", "OVER_RIDING_STYLED_ITEM"] {
            for style in all(kind) {
                self.style(style, &places, &mut parts)?;
            }
        }
        for (_, list) in found
            .iter()
            .filter(|(kind, _)| kind.ends_with("PRESENTATION_REPRESENTATION"))
        {
            for id in list {
                let entity = self.get(*id)?;
                self.representation(*id, &entity)?;
            }
        }
        let other = self.other()?;
        Ok(Model { parts, other })
    }

    fn part(&mut self, definition: u64) -> Result<Part> {
        let entity = self.get(definition)?;
        let mut info = BTreeMap::new();
        let Some(version) = id(&entity, 2) else {
            return Err(format!("#{definition} has no product"));
        };
        let version = self.get(version)?;
        let Some(product) = id(&version, 2) else {
            return Err(format!("#{definition} has no product"));
        };
        let product = self.get(product)?;
        let (number, name) = (text(&product, 0), text(&product, 1));
        let name = if name.trim().is_empty() {
            &number
        } else {
            &name
        };
        let name = part_name(name).to_owned();
        let mut put = |key, value: String| {
            if !value.trim().is_empty() && part_name(&value) != UNNAMED && value != name {
                info.insert(key, value);
            }
        };
        put("number", number);
        put("description", text(&product, 2));
        put("version", text(&version, 0));
        Ok(Part {
            name,
            info,
            ..Part::default()
        })
    }

    /// Marks a representation without its items and returns its units.
    fn representation(&mut self, id: u64, entity: &Entity) -> Result<Units> {
        self.mark(id);
        if let Some(context) = entity.get(2).and_then(Param::id) {
            self.flood(context);
        }
        self.units(entity)
    }

    fn units_of(&mut self, representation: u64) -> Result<Units> {
        let entity = self.get(representation)?;
        self.units(&entity)
    }

    fn units(&mut self, representation: &Entity) -> Result<Units> {
        let mut out = Units {
            length: 1.0,
            angle: 1.0,
        };
        let Some(context) = representation.get(2).and_then(Param::id) else {
            return Ok(out);
        };
        let context = self.get(context)?;
        let assigned = context.part("GLOBAL_UNIT_ASSIGNED_CONTEXT");
        for unit in ids(assigned.and_then(<[Param]>::first)) {
            let entity = self.get(unit)?;
            if entity.part("LENGTH_UNIT").is_some() {
                out.length = 1000.0 * self.unit(&entity, 0)?;
            } else if entity.part("PLANE_ANGLE_UNIT").is_some() {
                out.angle = self.unit(&entity, 0)?;
            }
        }
        Ok(out)
    }

    /// Size of a unit in metres or radians.
    fn unit(&mut self, entity: &Entity, depth: usize) -> Result<f64> {
        if let Some(si) = entity.part("SI_UNIT") {
            return Ok(match si.first() {
                Some(Param::Enum(prefix)) => match *prefix {
                    "KILO" => 1e3,
                    "DECI" => 1e-1,
                    "CENTI" => 1e-2,
                    "MILLI" => 1e-3,
                    "MICRO" => 1e-6,
                    "NANO" => 1e-9,
                    other => return Err(format!("unknown unit prefix {other}")),
                },
                _ => 1.0,
            });
        }
        let converted = entity.part("CONVERSION_BASED_UNIT");
        let measure = converted.and_then(|c| c.get(1)?.id());
        let Some(measure) = measure.filter(|_| depth < 8) else {
            return Err("unknown unit".into());
        };
        let measure = self.get(measure)?;
        // Usually `LENGTH_MEASURE_WITH_UNIT`, but it can be a complex entity.
        let all = match measure.kind() {
            "" => measure.part("MEASURE_WITH_UNIT"),
            kind => measure.part(kind),
        };
        let [value, base] = all.unwrap_or_default() else {
            return Err("unknown unit".into());
        };
        let (Some(value), Some(base)) = (value.number(), base.id()) else {
            return Err("unknown unit".into());
        };
        let base = self.get(base)?;
        Ok(value * self.unit(&base, depth + 1)?)
    }

    fn triple(&mut self, id: u64) -> Result<Point> {
        let entity = self.get(id)?;
        let list = entity.get(1).and_then(Param::list).unwrap_or_default();
        let number = |n: usize| list.get(n).map_or(Some(0.0), Param::number);
        match (number(0), number(1), number(2)) {
            (Some(x), Some(y), Some(z)) if !list.is_empty() => Ok([x, y, z]),
            _ => Err(format!("#{id} has no coordinates")),
        }
    }

    fn point(&mut self, id: u64, units: Units) -> Result<Point> {
        Ok(scale(self.triple(id)?, units.length))
    }

    /// Origin, axis and first direction of a placement.
    fn axes(&mut self, id: u64, units: Units) -> Result<(Point, Point, Point)> {
        let entity = self.get(id)?;
        let param = |n: usize| entity.get(n).and_then(Param::id);
        let Some(origin) = param(1).filter(|_| entity.kind() == "AXIS2_PLACEMENT_3D") else {
            return Err(format!("#{id} is not a placement"));
        };
        let origin = self.point(origin, units)?;
        let mut direction = |id: Option<u64>| -> Result<Option<Point>> {
            Ok(match id {
                Some(id) => unit(self.triple(id)?),
                None => None,
            })
        };
        let z = direction(param(2))?.unwrap_or([0.0, 0.0, 1.0]);
        let x = direction(param(3))?.unwrap_or([1.0, 0.0, 0.0]);
        let flat = |x: Point| unit(sub(x, scale(z, dot(x, z))));
        // The standard picks another axis if the usual one is no good.
        let x = flat(x)
            .or_else(|| flat([1.0, 0.0, 0.0]))
            .or_else(|| flat([0.0, 1.0, 0.0]));
        Ok((origin, z, x.unwrap_or([1.0, 0.0, 0.0])))
    }

    /// The movement that takes one placement to another; `None` if it is not
    /// given by two placements.
    fn between(&mut self, from: (u64, Units), to: (u64, Units)) -> Result<Option<Place>> {
        let is_placement = |id| self.file.kind(id) == "AXIS2_PLACEMENT_3D";
        if !is_placement(from.0) || !is_placement(to.0) {
            return Ok(None);
        }
        let (a, az, ax) = self.axes(from.0, from.1)?;
        let (b, bz, bx) = self.axes(to.0, to.1)?;
        let (ay, by) = (cross(az, ax), cross(bz, bx));
        let turn = |v: Point| {
            let parts = [
                scale(bx, dot(v, ax)),
                scale(by, dot(v, ay)),
                scale(bz, dot(v, az)),
            ];
            parts.into_iter().fold([0.0; 3], add)
        };
        Ok(Some([
            turn([1.0, 0.0, 0.0]),
            turn([0.0, 1.0, 0.0]),
            turn([0.0, 0.0, 1.0]),
            sub(b, turn(a)),
        ]))
    }

    fn placement(
        &mut self,
        relation: u64,
        usage: u64,
        owner: &HashMap<u64, usize>,
        by_definition: &HashMap<u64, usize>,
    ) -> Result<Option<Place>> {
        let relation = self.get(relation)?;
        let usage = self.get(usage)?;
        let part = |n| id(&usage, n).and_then(|d| by_definition.get(&d));
        let sides = relation.part("REPRESENTATION_RELATIONSHIP");
        let side = |n: usize| sides?.get(n)?.id();
        let operator = relation.part("REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION");
        let operator = operator.and_then(|o| o.first()?.id());
        let (Some(a), Some(b), Some(operator)) = (side(2), side(3), operator) else {
            return Ok(None);
        };
        if self.file.kind(operator) != "ITEM_DEFINED_TRANSFORMATION" {
            return Ok(None);
        }
        let operator = self.get(operator)?;
        let (Some(x), Some(y)) = (id(&operator, 2), id(&operator, 3)) else {
            return Ok(None);
        };
        let (from, to) = ((x, self.units_of(a)?), (y, self.units_of(b)?));
        // From the child to its parent, whichever way the file has it.
        let parent = part(3);
        let reversed = parent.is_some() && owner.get(&a) == parent && owner.get(&b) != parent;
        match reversed {
            true => self.between(to, from),
            false => self.between(from, to),
        }
    }

    /// Reads a body; also returns its faces in the order of the items.
    fn body(&mut self, id: u64, units: Units) -> Result<(Body, Vec<u64>)> {
        let entity = self.get(id)?;
        let mut shells: Vec<(u64, &str)> = Vec::new();
        let solid = !entity.kind().ends_with("SURFACE_MODEL");
        match entity.get(1) {
            Some(Param::Ref(shell)) => shells.push((*shell, "")),
            list => shells.extend(ids(list).into_iter().map(|s| (s, ""))),
        }
        if entity.kind() == "BREP_WITH_VOIDS" {
            shells.extend(ids(entity.get(2)).into_iter().map(|s| (s, "void ")));
        }
        let mut out = Body {
            name: text(&entity, 0),
            solid,
            kinds: BTreeMap::new(),
            cylinders: BTreeMap::new(),
            items: vec![],
            faces: 0,
            center: [0.0; 3],
            style: None,
            face_styles: BTreeMap::new(),
        };
        let mut cylinders = HashSet::new();
        let mut edges: HashMap<u64, Edge> = HashMap::new();
        let mut edge_items = Vec::new();
        let mut order = Vec::new();
        let mut center = ([0.0; 3], 0.0);
        for (mut shell, place) in shells {
            let mut entity = self.get(shell)?;
            if entity.kind() == "ORIENTED_CLOSED_SHELL" || entity.kind() == "ORIENTED_OPEN_SHELL" {
                shell = entity
                    .get(2)
                    .and_then(Param::id)
                    .ok_or("a shell is missing")?;
                entity = self.get(shell)?;
            }
            for face in ids(entity.get(1)) {
                let mut draft = Draft {
                    tag: place.into(),
                    ..Draft::default()
                };
                let mut use_edge = |reader: &mut Self, id: u64| -> Result<Edge> {
                    if let Some(edge) = edges.get(&id) {
                        return Ok(edge.clone());
                    }
                    let (edge, item) = reader.edge(id, units)?;
                    edge_items.push(item);
                    center = (add(center.0, edge.middle), center.1 + 1.0);
                    edges.insert(id, edge.clone());
                    Ok(edge)
                };
                let kind = self.face(face, units, &mut draft, &mut use_edge, &mut cylinders)?;
                *out.kinds.entry(kind).or_default() += 1;
                out.items.push(draft.item());
                order.push(face);
            }
        }
        if out.items.is_empty() {
            return Err(format!("#{id} has no faces"));
        }
        out.faces = out.items.len();
        if center.1 == 0.0 {
            for item in &out.items {
                if let [x, y, z, ..] = item.values[..] {
                    center = (add(center.0, [x, y, z]), center.1 + 1.0);
                }
            }
        }
        out.items.extend(edge_items);
        out.center = scale(center.0, 1.0 / f64::max(center.1, 1.0));
        for (diameter, _) in cylinders {
            *out.cylinders.entry(diameter).or_default() += 1;
        }
        Ok((out, order))
    }

    /// Adds a face to `draft` and returns its type of surface.
    fn face(
        &mut self,
        id: u64,
        units: Units,
        draft: &mut Draft,
        use_edge: &mut dyn FnMut(&mut Self, u64) -> Result<Edge>,
        cylinders: &mut HashSet<(i64, [i64; 9])>,
    ) -> Result<String> {
        let entity = self.get(id)?;
        let surface = entity.get(2).and_then(Param::id);
        let sense = entity.get(3).and_then(Param::truth);
        let (Some(surface), Some(sense)) = (surface, sense) else {
            return Err(format!("#{id} is not a face that Antara knows"));
        };
        let mut tags = Vec::new();
        let mut sides = Vec::new();
        let mut turns: [Vec<f64>; 3] = Default::default();
        let mut middle = ([0.0; 3], 0.0);
        let mut touch = |point: Point| middle = (add(middle.0, point), middle.1 + 1.0);
        let bounds = ids(entity.get(1));
        for bound in &bounds {
            let entity = self.get(*bound)?;
            let round = entity
                .get(1)
                .and_then(Param::id)
                .ok_or("an outline is missing")?;
            let round = self.get(round)?;
            match round.kind() {
                "EDGE_LOOP" => {
                    for edge in ids(round.get(1)) {
                        let entity = self.get(edge)?;
                        let edge = match entity.kind() {
                            "ORIENTED_EDGE" => entity.get(3).and_then(Param::id),
                            _ => Some(edge),
                        };
                        let edge = use_edge(self, edge.ok_or("an edge is missing")?)?;
                        touch(edge.middle);
                        tags.push(edge.tag);
                    }
                }
                "VERTEX_LOOP" => {
                    let vertex = round
                        .get(1)
                        .and_then(Param::id)
                        .ok_or("a corner is missing")?;
                    touch(self.vertex(vertex, units)?);
                    tags.push(0);
                }
                "POLY_LOOP" => {
                    let corners = ids(round.get(1));
                    for corner in &corners {
                        touch(self.point(*corner, units)?);
                    }
                    // Where it starts does not matter, but which way it turns
                    // and in what order the corners come does.
                    let mut around = [0.0; 3];
                    for (n, corner) in corners.iter().enumerate() {
                        let next = corners[(n + 1) % corners.len()];
                        let (a, b) = (self.point(*corner, units)?, self.point(next, units)?);
                        around = add(around, cross(a, sub(b, a)));
                        let side = sub(b, a);
                        sides.push(dot(side, side).sqrt());
                    }
                    for (all, n) in turns.iter_mut().zip(around) {
                        all.push(n);
                    }
                    tags.push(corners.len() as u64);
                }
                kind => return Err(format!("unknown outline {kind}")),
            }
        }
        // The order of the outlines does not matter. Each list is sorted by
        // itself, so that rounding cannot swap numbers that differ.
        for mut all in [sides].into_iter().chain(turns) {
            all.sort_by(f64::total_cmp);
            draft.numbers.extend(all);
        }
        tags.sort_unstable();
        draft.tag += &format!("{} {tags:?} ", bounds.len());
        let around = (middle.1 > 0.0).then(|| scale(middle.0, 1.0 / middle.1));
        draft.points.extend(around);
        self.surface(surface, sense, around, units, draft, cylinders)
    }

    /// Adds a surface. A plane, cylinder or cone has no beginning, so its
    /// place is given as the point next to the middle of the face.
    fn surface(
        &mut self,
        id: u64,
        sense: bool,
        around: Option<Point>,
        units: Units,
        draft: &mut Draft,
        cylinders: &mut HashSet<(i64, [i64; 9])>,
    ) -> Result<String> {
        let entity = self.get(id)?;
        let kind = entity.kind();
        let elementary = matches!(
            kind,
            "PLANE"
                | "CYLINDRICAL_SURFACE"
                | "CONICAL_SURFACE"
                | "SPHERICAL_SURFACE"
                | "TOROIDAL_SURFACE"
        );
        if !elementary {
            draft.tag += &format!("{sense} ");
            self.anything(id, units, draft, 0)?;
            let kind = match entity.parts.iter().find(|p| p.0.starts_with("B_SPLINE")) {
                Some(_) => "spline".into(),
                None => entity.parts[0].0.to_lowercase().replace('_', " "),
            };
            return Ok(kind);
        }
        let placement = entity
            .get(1)
            .and_then(Param::id)
            .ok_or("a surface has no place")?;
        let (origin, axis, _) = self.axes(placement, units)?;
        let number = |n: usize| -> Result<f64> {
            let number = entity.get(n).and_then(Param::number);
            number.ok_or_else(|| format!("#{id} has no size"))
        };
        let along = dot(sub(around.unwrap_or(origin), origin), axis);
        let foot = add(origin, scale(axis, along));
        let any_way = undirected(axis).map(|n| n * DIRECTION);
        let name = match kind {
            "PLANE" => {
                let to = around.unwrap_or(origin);
                draft.points.push(sub(to, scale(axis, along)));
                let normal = if sense { axis } else { scale(axis, -1.0) };
                draft.numbers.extend(normal.map(|n| n * DIRECTION));
                draft.tag += "plane";
                return Ok("plane".into());
            }
            "CYLINDRICAL_SURFACE" => {
                let radius = number(2)? * units.length;
                draft.points.push(foot);
                draft.numbers.extend(any_way);
                draft.numbers.push(radius);
                // Halves of the same hole count once.
                let root = sub(origin, scale(axis, dot(origin, axis)));
                let mut line = [0; 9];
                for (to, from) in line
                    .iter_mut()
                    .zip(root.into_iter().chain(undirected(axis)))
                {
                    *to = (from * 1e4).round() as i64;
                }
                cylinders.insert((millionths(2.0 * radius), line));
                "cylinder"
            }
            "CONICAL_SURFACE" => {
                let angle = number(3)? * units.angle;
                draft.points.push(foot);
                draft.numbers.extend(axis.map(|n| n * DIRECTION));
                let radius = number(2)? * units.length + along * angle.tan();
                draft.numbers.extend([radius, angle * DIRECTION]);
                "cone"
            }
            "SPHERICAL_SURFACE" => {
                draft.points.push(origin);
                draft.numbers.push(number(2)? * units.length);
                "sphere"
            }
            _ => {
                draft.points.push(origin);
                draft.numbers.extend(any_way);
                draft
                    .numbers
                    .extend([number(2)? * units.length, number(3)? * units.length]);
                "torus"
            }
        };
        draft.tag += &format!("{name} {sense}");
        Ok(name.into())
    }

    fn vertex(&mut self, id: u64, units: Units) -> Result<Point> {
        let entity = self.get(id)?;
        let point = entity.get(1).and_then(Param::id);
        self.point(point.ok_or_else(|| format!("#{id} has no place"))?, units)
    }

    fn edge(&mut self, edge: u64, units: Units) -> Result<(Edge, Item)> {
        let entity = self.get(edge)?;
        let param = |n: usize| id(&entity, n).ok_or_else(|| format!("#{edge} is not an edge"));
        let (a, b) = (
            self.vertex(param(1)?, units)?,
            self.vertex(param(2)?, units)?,
        );
        let sense = entity.get(4).and_then(Param::truth).unwrap_or(true);
        // Some programs leave out a curve that shrank to a point.
        let mut curve = id(&entity, 3).unwrap_or_default();
        for _ in 0..8 {
            match self.file.kind(curve) {
                "SURFACE_CURVE" | "SEAM_CURVE" | "INTERSECTION_CURVE" => {
                    let entity = self.get(curve)?;
                    curve = id(&entity, 1).ok_or("a curve is missing")?;
                }
                _ => break,
            }
        }
        let mut middle = scale(add(a, b), 0.5);
        let mut draft = Draft::default();
        match self.file.kind(curve) {
            // Its ends say it all.
            "LINE" => {
                draft.tag = "line".into();
                let side = sub(b, a);
                let length = dot(side, side).sqrt();
                let way = unit(side).unwrap_or_default();
                draft.points.push(middle);
                draft.numbers.extend(undirected(way).map(|n| n * DIRECTION));
                draft.numbers.push(length);
            }
            "CIRCLE" => {
                let entity = self.get(curve)?;
                let place = id(&entity, 1).ok_or("a circle has no place")?;
                let (center, axis, _) = self.axes(place, units)?;
                let radius = entity
                    .get(2)
                    .and_then(Param::number)
                    .ok_or("a circle has no size")?;
                let gap = sub(b, a);
                if dot(gap, gap).sqrt() > 1e-5 {
                    // Two arcs join the same ends; the middle tells which.
                    let (from, to) = if sense { (a, b) } else { (b, a) };
                    let (u, v) = (sub(from, center), sub(to, center));
                    let angle = f64::atan2(dot(axis, cross(u, v)), dot(u, v));
                    let half = angle.rem_euclid(std::f64::consts::TAU) / 2.0;
                    let turned = add(scale(u, half.cos()), scale(cross(axis, u), half.sin()));
                    middle = add(center, turned);
                    draft.tag = "arc".into();
                    draft.points.push(scale(add(a, b), 0.5));
                } else {
                    middle = center;
                    draft.tag = "circle".into();
                }
                draft.points.extend([center, middle]);
                draft
                    .numbers
                    .extend(undirected(axis).map(|n| n * DIRECTION));
                draft.numbers.push(radius * units.length);
            }
            _ if id(&entity, 3).is_none() => {
                draft.tag = "no curve".into();
                draft.points.push(middle);
            }
            _ => {
                draft.tag = format!("{sense} ");
                draft.points.extend([a, b]);
                self.anything(curve, units, &mut draft, 0)?;
            }
        }
        let tag = hash(draft.tag.as_bytes());
        Ok((Edge { middle, tag }, draft.item()))
    }

    /// Adds geometry of any type: its points, its other numbers and, as part
    /// of the tag, everything else but names.
    fn anything(&mut self, id: u64, units: Units, draft: &mut Draft, depth: usize) -> Result<()> {
        if depth > MAX_DEPTH || draft.tag.len() > MAX_TAG {
            return Err(format!("#{id} is too complex"));
        }
        match self.file.kind(id) {
            "CARTESIAN_POINT" => draft.points.push(self.point(id, units)?),
            "DIRECTION" => {
                let way = unit(self.triple(id)?).unwrap_or_default();
                draft.numbers.extend(way.map(|n| n * DIRECTION));
            }
            _ => {
                for (kind, params) in self.get(id)?.parts {
                    draft.tag += kind;
                    draft.trimmed |= kind.contains("TRIMMED");
                    let sizes = sizes(kind);
                    if sizes.is_empty() {
                        self.params(&params, units, draft, depth)?;
                        continue;
                    }
                    for (n, param) in params.iter().enumerate() {
                        let size = sizes.iter().find(|s| s.0 == n).map(|s| s.1);
                        match (size, param.number()) {
                            (Some(Size::Length), Some(n)) => {
                                draft.numbers.push(n * units.length);
                            }
                            (Some(Size::Angle), Some(n)) => {
                                draft.numbers.push(n * units.angle * DIRECTION);
                            }
                            // How long it is only matters where a curve or
                            // surface ends at a multiple of it.
                            (Some(Size::Step), Some(n)) => {
                                if draft.trimmed {
                                    draft.numbers.push(n * units.length);
                                }
                            }
                            _ => {
                                let param = std::slice::from_ref(param);
                                self.params(param, units, draft, depth)?;
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn params(
        &mut self,
        params: &[Param],
        units: Units,
        draft: &mut Draft,
        depth: usize,
    ) -> Result<()> {
        draft.tag.push('(');
        for param in params {
            match param {
                Param::Text(_) => {}
                Param::Unset => draft.tag.push('$'),
                Param::Int(n) => draft.tag += &format!("{n},"),
                Param::Real(n) => {
                    draft.tag.push('r');
                    draft.numbers.push(n * PLAIN);
                }
                // Others, such as the type of knots, only describe the numbers.
                Param::Enum(name) if matches!(*name, "T" | "F") => draft.tag += name,
                Param::Enum(_) => {}
                Param::Binary(bits) => draft.tag += &String::from_utf8_lossy(bits),
                Param::Ref(id) => {
                    draft.tag.push('#');
                    self.anything(*id, units, draft, depth + 1)?;
                }
                Param::List(all) => self.params(all, units, draft, depth + 1)?,
                Param::Typed(kind, all) => {
                    draft.tag += kind;
                    self.params(all, units, draft, depth + 1)?;
                }
            }
        }
        draft.tag.push(')');
        Ok(())
    }

    fn style(
        &mut self,
        style: u64,
        places: &HashMap<u64, (usize, usize, Option<usize>)>,
        parts: &mut [Part],
    ) -> Result<()> {
        let entity = self.get(style)?;
        let Some((part, body, face)) = id(&entity, 2).and_then(|i| places.get(&i)) else {
            return Ok(());
        };
        let mut digest = Digest {
            digits: 5,
            done: HashMap::new(),
            places: None,
        };
        let mut all = Vec::new();
        let mut colour = None;
        for id in ids(entity.get(1)) {
            all.extend(self.digest(id, &mut digest, 0)?.to_le_bytes());
            colour = colour.or(self.colour(id)?);
            self.flood(id);
        }
        self.mark(style);
        let (body, digest) = (&mut parts[*part].bodies[*body], hash(&all));
        match face {
            Some(face) => drop(body.face_styles.insert(*face, digest)),
            None => body.style = Some((colour.unwrap_or_default(), digest)),
        }
        Ok(())
    }

    /// The first colour below a style.
    fn colour(&mut self, style: u64) -> Result<Option<String>> {
        let (mut stack, mut seen) = (vec![style], HashSet::new());
        while let Some(next) = stack.pop() {
            if !seen.insert(next) {
                continue;
            }
            self.visit(next)?;
            match self.file.kind(next) {
                "COLOUR_RGB" => {
                    let entity = self.get(next)?;
                    let part = |n: usize| {
                        let share = entity.get(n).and_then(Param::number).unwrap_or_default();
                        (share.clamp(0.0, 1.0) * 255.0).round() as u8
                    };
                    let [r, g, b] = [part(1), part(2), part(3)];
                    return Ok(Some(format!("#{r:02x}{g:02x}{b:02x}")));
                }
                "DRAUGHTING_PRE_DEFINED_COLOUR" => {
                    return Ok(Some(text(&self.get(next)?, 0)));
                }
                _ => self.file.refs(next, |r| stack.push(r)),
            }
        }
        Ok(None)
    }

    /// A hash of an entity and what it refers to, without numbers and names of
    /// entities.
    fn digest(&mut self, id: u64, digest: &mut Digest, depth: usize) -> Result<u64> {
        if let Some(done) = digest.done.get(&id) {
            return Ok(*done);
        }
        if depth > MAX_DEPTH {
            return Err(format!("#{id} is nested too deeply"));
        }
        let mut out = String::new();
        if let (Some(places), Some(at)) = (&digest.places, self.file.index(id))
            && self.known[at]
            && !is_position(self.file.kind(id))
        {
            // Compared elsewhere, so only which one it is matters.
            out = format!("{} {}", self.file.kind(id), places[at]);
        } else {
            // In case it refers to itself.
            digest.done.insert(id, 0);
            for (kind, params) in self.get(id)?.parts {
                out += kind;
                self.digest_params(&params, digest, depth, &mut out)?;
            }
        }
        let hash = hash(out.as_bytes());
        digest.done.insert(id, hash);
        Ok(hash)
    }

    fn digest_params(
        &mut self,
        params: &[Param],
        digest: &mut Digest,
        depth: usize,
        out: &mut String,
    ) -> Result<()> {
        out.push('(');
        for param in params {
            match param {
                Param::Unset => out.push('$'),
                Param::Int(n) => *out += &n.to_string(),
                // Adding zero turns -0 into 0.
                Param::Real(n) => *out += &format!("{:.*e}", digest.digits, n + 0.0),
                Param::Text(raw) => *out += &format!("{:?}", crate::part21::text(raw)),
                Param::Enum(name) => *out += &format!(".{name}."),
                Param::Binary(bits) => *out += &String::from_utf8_lossy(bits),
                Param::Ref(id) => {
                    let hash = self.digest(*id, digest, depth + 1)?;
                    *out += &format!("#{hash:x}");
                }
                Param::List(all) => self.digest_params(all, digest, depth, out)?,
                Param::Typed(kind, all) => {
                    *out += kind;
                    self.digest_params(all, digest, depth, out)?;
                }
            }
            out.push(',');
        }
        out.push(')');
        Ok(())
    }

    /// Hashes everything that was not understood.
    fn other(&mut self) -> Result<BTreeMap<String, Vec<(u64, u64)>>> {
        let file = self.file;
        let all = || file.ids().enumerate();
        let mut below = vec![false; self.known.len()];
        for (at, id) in all().filter(|(at, _)| !self.known[*at]) {
            file.refs(id, |r| {
                if let Some(to) = file.index(r).filter(|to| *to != at) {
                    below[to] = true;
                }
            });
        }
        // Programs leave geometry behind that no shape uses.
        let matters = |id: &u64| {
            let entity = file.get(*id);
            let kind = entity.as_ref().map_or("", |e| e.parts[0].0);
            let is_curve = |e: &Entity| e.parts.iter().any(|p| is_geometry(p.0));
            self.unknown.contains(id) || !(is_geometry(kind) || entity.as_ref().is_ok_and(is_curve))
        };
        let roots: Vec<u64> = all()
            .filter(|(at, _)| !self.known[*at] && !below[*at])
            .map(|(_, id)| id)
            .filter(matters)
            .collect();
        let mut out: BTreeMap<String, Vec<(u64, u64)>> = BTreeMap::new();
        if self.known.iter().all(|known| *known) {
            return Ok(out);
        }
        // Which face it is, counted in the order of the file.
        let mut counts: HashMap<&str, usize> = HashMap::new();
        let ranks = all().map(|(_, id)| {
            let count = counts.entry(file.kind(id)).or_default();
            *count += 1;
            *count
        });
        let start = |places| Digest {
            digits: 8,
            done: HashMap::new(),
            places: Some(places),
        };
        let mut exact = start(ranks.collect());
        let mut loose = start(vec![0; self.known.len()]);
        // Entities that refer to each other in a circle are below others, but
        // not below a root.
        let rest = all().filter(|(at, _)| below[*at]);
        let rest: Vec<u64> = rest
            .filter(|(at, _)| !self.known[*at])
            .map(|r| r.1)
            .filter(matters)
            .collect();
        for (is_root, id) in roots
            .into_iter()
            .map(|id| (true, id))
            .chain(rest.into_iter().map(|id| (false, id)))
        {
            if !is_root && loose.done.contains_key(&id) {
                continue;
            }
            let hashes = (
                self.digest(id, &mut loose, 0)?,
                self.digest(id, &mut exact, 0)?,
            );
            let kind = self.get(id)?.parts[0].0.to_lowercase().replace('_', " ");
            out.entry(kind).or_default().push(hashes);
        }
        out.values_mut().for_each(|list| list.sort_unstable());
        Ok(out)
    }
}

/// How to hash entities, and those that are done.
struct Digest {
    /// Decimals that count.
    digits: usize,
    done: HashMap<u64, u64>,
    /// What to say about entities that were understood; without it, they are
    /// treated like the others.
    places: Option<Vec<usize>>,
}
