//! Compares what `solidcraft-cli eval` measured on two versions of a design.

use std::collections::BTreeMap;

use antara_core::change::{Class, Field, Kind, Record};
use antara_core::model::{Object, matching, records};
use serde_json::Value;

use crate::document::number;

/// Share by which a measured volume, area or mass can differ without a change.
const SHARE: f64 = 1e-9;
/// Distance that does not count, in millimetres.
const DISTANCE: f64 = 1e-6;

/// One body of a design.
#[derive(Debug, Clone, PartialEq)]
struct Body {
    name: String,
    /// Volume in mm³, area in mm² and mass in g.
    amounts: [f64; 3],
    /// Lower and upper corner of the box around it, and the centre of mass.
    points: [[f64; 3]; 3],
    faces: i64,
    /// Number of faces of each type.
    types: BTreeMap<String, i64>,
    closed: bool,
}

/// What a design evaluates to.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Report {
    bodies: Vec<Body>,
    /// Identity, name and error of each feature.
    features: Vec<(String, String, Option<String>)>,
    /// Identity, name and degrees of freedom of each sketch.
    sketches: Vec<(String, String, i64)>,
}

fn point(value: &Value) -> Option<[f64; 3]> {
    let list = value.as_array()?;
    let all: Option<Vec<f64>> = list.iter().map(Value::as_f64).collect();
    all?.try_into().ok()
}

fn body(value: &Value) -> Option<Body> {
    let amount = |key: &str| value.get(key)?.as_f64();
    let bounds = value.get("bbox")?;
    let types = value.get("face_types").and_then(Value::as_object);
    let types = types.into_iter().flatten();
    Some(Body {
        name: value.get("name")?.as_str()?.to_owned(),
        amounts: [
            amount("volume_mm3")?,
            amount("area_mm2")?,
            amount("mass_g").unwrap_or_default(),
        ],
        points: [
            point(bounds.get("min")?)?,
            point(bounds.get("max")?)?,
            point(value.get("center_of_mass")?)?,
        ],
        faces: value.get("faces")?.as_i64()?,
        types: types
            .filter_map(|(k, n)| Some((k.clone(), n.as_i64()?)))
            .collect(),
        closed: value.get("closed").and_then(Value::as_bool).unwrap_or(true),
    })
}

impl Report {
    /// The first feature that fails. Its bodies can be missing or old, so
    /// finding no difference would mean little.
    pub fn failed(&self) -> Option<&str> {
        let failed = self.features.iter().find(|f| f.2.is_some());
        failed.map(|f| f.1.as_str())
    }

    /// Reads the JSON that `eval` prints; `None` if it is not a report, or if
    /// a body in it was not measured.
    pub fn read(json: &[u8]) -> Option<Report> {
        let json: Value = serde_json::from_slice(json).ok()?;
        let list = |key: &str| json.get(key).and_then(Value::as_array);
        let named = |v: &Value| {
            let id = format!("feature:{}", v.get("id")?.as_u64()?);
            Some((id, v.get("name")?.as_str()?.to_owned()))
        };
        let feature = |v: &Value| {
            let (id, name) = named(v)?;
            let error = v.get("error").and_then(Value::as_str);
            Some((id, name, error.map(str::to_owned)))
        };
        let sketch = |v: &Value| {
            let (id, name) = named(v)?;
            Some((id, name, v.get("dof")?.as_i64()?))
        };
        let empty = vec![];
        Some(Report {
            bodies: list("bodies")?.iter().map(body).collect::<Option<_>>()?,
            features: list("timeline")
                .unwrap_or(&empty)
                .iter()
                .filter_map(feature)
                .collect(),
            sketches: list("sketches")
                .unwrap_or(&empty)
                .iter()
                .filter_map(sketch)
                .collect(),
        })
    }
}

fn same_amount(a: f64, b: f64) -> bool {
    (a - b).abs() <= SHARE * a.abs().max(b.abs())
}

fn same_point(a: &[f64; 3], b: &[f64; 3]) -> bool {
    a.iter().zip(b).all(|(a, b)| (a - b).abs() <= DISTANCE)
}

/// An amount in millionths, or as text if it is too large for that.
fn amount(n: f64, unit: &str, field: fn(i64) -> Field) -> Field {
    let millionths = (n * 1e6).round();
    match millionths.abs() < 9e18 {
        true => field(millionths as i64),
        false => Field::Text(format!("{} {unit}", number(n))),
    }
}

fn object(body: &Body) -> Object {
    let [volume, area, mass] = body.amounts;
    let [min, max, center] = &body.points;
    let size: Vec<String> = min.iter().zip(max).map(|(a, b)| short(b - a)).collect();
    let place = |p: &[f64; 3]| {
        let all: Vec<String> = p.iter().map(|n| short(*n)).collect();
        Field::Text(format!("({}) mm", all.join(", ")))
    };
    let volume = amount(volume, "mm³", Field::Volume);
    let (what, place_class) = (Class::Functional, Class::Placement);
    let fields = [
        ("volume", what, volume),
        ("area", what, amount(area, "mm²", Field::Area)),
        ("mass", what, Field::Text(format!("{} g", short(mass)))),
        (
            "size",
            what,
            Field::Text(format!("{} mm", size.join(" × "))),
        ),
        ("faces", what, Field::Int(body.faces)),
        ("closed", what, Field::Bool(body.closed)),
        ("center", place_class, place(center)),
        ("lower corner", place_class, place(min)),
    ];
    let types = body
        .types
        .iter()
        .map(|(name, n)| (format!("{name} faces"), (what, Field::Int(*n))));
    Object {
        id: format!("body:{}", body.name),
        kind: "body",
        name: body.name.clone(),
        class: what,
        fields: fields
            .into_iter()
            .map(|(k, c, f)| (k.to_owned(), (c, f)))
            .chain(types)
            .collect(),
        // Finds a body that only has another name.
        key: Some(format!("{:.3} {:.3} {}", body.amounts[0], area, body.faces)),
        at: None,
        reads: vec![],
        summary: Some(format!("{} mm³", short(body.amounts[0]))),
    }
}

/// Six decimals, which is as far as measurements are compared.
fn short(n: f64) -> String {
    number((n * 1e6).round() / 1e6)
}

impl Report {
    /// Gives bodies their new names.
    pub fn rename_bodies(&mut self, names: &BTreeMap<String, String>) {
        for body in &mut self.bodies {
            if let Some(name) = names.get(&body.name) {
                body.name.clone_from(name);
            }
        }
    }
}

/// What changed in the evaluated design.
pub fn compare(path: &str, old: &Report, new: &Report) -> Vec<Record> {
    let before: Vec<Object> = old.bodies.iter().map(object).collect();
    let after: Vec<Object> = new.bodies.iter().map(object).collect();
    let find = |bodies: &[Body], id: &str| -> Option<Body> {
        bodies
            .iter()
            .find(|b| format!("body:{}", b.name) == id)
            .cloned()
    };
    let mut out = records(path, &matching(&before, &after));
    out.retain_mut(|r| {
        if r.kind != Kind::Modify {
            return true;
        }
        r.kind = Kind::Derived;
        let old_id = r.old_object.as_ref().unwrap_or(&r.object);
        let (Some(a), Some(b)) = (find(&old.bodies, old_id), find(&new.bodies, &r.object)) else {
            return true;
        };
        let amount = |n: usize| same_amount(a.amounts[n], b.amounts[n]);
        let noise = match r.field.as_deref() {
            Some("volume") => amount(0),
            Some("area") => amount(1),
            Some("mass") => amount(2),
            Some("size") => (0..3).all(|n| {
                let size = |b: &Body| b.points[1][n] - b.points[0][n];
                (size(&a) - size(&b)).abs() <= 2.0 * DISTANCE
            }),
            Some("lower corner") => same_point(&a.points[0], &b.points[0]),
            Some("center") => same_point(&a.points[2], &b.points[2]),
            _ => false,
        };
        if r.class == Class::Placement && !(amount(0) && amount(1)) {
            // Follows from the other changes.
            r.class = Class::Metadata;
        }
        !noise
    });
    let none = || Field::Text("none".into());
    for (id, name, error) in &new.features {
        let before = old.features.iter().find(|f| f.0 == *id);
        let before = before.and_then(|f| f.2.clone());
        if before != *error {
            let text = |e: Option<String>| Some(e.map_or_else(none, Field::Text));
            let record = Record::new(Kind::Derived, Class::Functional, path, id, "feature", name);
            out.push(record.with("error", text(before), text(error.clone())));
        }
    }
    for (id, name, dof) in &new.sketches {
        if let Some((_, _, before)) = old.sketches.iter().find(|s| s.0 == *id)
            && before != dof
        {
            let record = Record::new(Kind::Derived, Class::Functional, path, id, "sketch", name);
            let (a, b) = (Field::Int(*before), Field::Int(*dof));
            out.push(record.with("degrees of freedom", Some(a), Some(b)));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(name: &str, volume: f64, x: f64, error: &str) -> Report {
        let json = format!(
            r#"{{"bodies": [{{"name": "{name}", "volume_mm3": {volume}, "area_mm2": 6, "faces": 6,
                "bbox": {{"min": [{x}, 0, 0], "max": [{}, 1, 1]}}, "center_of_mass": [{x}, 0, 0]}}],
                "timeline": [{{"id": 1, "name": "Box1", "error": {error}}}],
                "sketches": [{{"id": 2, "name": "Sketch1", "dof": {}}}]}}"#,
            x + 1.0,
            error.len()
        );
        Report::read(json.as_bytes()).unwrap()
    }

    fn fields(old: &Report, new: &Report) -> Vec<String> {
        let all = compare("a.sc", old, new);
        let field = |r: &Record| format!("{} {}", r.name, r.field.as_deref().unwrap_or("-"));
        all.iter()
            .filter(|r| r.class <= Class::Placement)
            .map(field)
            .collect()
    }

    #[test]
    fn ignores_noise_and_reports_changes() {
        let old = report("Body1", 1000.0, 0.0, "null");
        assert!(fields(&old, &report("Body1", 1000.0000009, 0.0000009, "null")).is_empty());
        assert_eq!(
            fields(&old, &report("Body1", 1000.0001, 0.0, "null")),
            ["Body1 volume"]
        );
        assert_eq!(
            fields(&old, &report("Body1", 1000.0, 2.0, "null")),
            ["Body1 center", "Body1 lower corner"]
        );
        assert_eq!(fields(&old, &report("Lid", 1000.0, 0.0, "null")), ["Lid -"]);
        assert_eq!(
            fields(&old, &report("Body1", 1000.0, 0.0, "\"too large\"")),
            ["Box1 error", "Sketch1 degrees of freedom"]
        );
    }

    #[test]
    fn very_large_bodies_are_compared_too() {
        let (old, new) = (
            report("Hall", 2.7e13, 0.0, "null"),
            report("Hall", 2.79e13, 0.0, "null"),
        );
        assert_eq!(fields(&old, &new), ["Hall volume"]);
    }

    #[test]
    fn a_body_that_was_not_measured_is_not_equal() {
        assert_eq!(Report::read(br#"{"bodies": [{"name": "Body1"}]}"#), None);
        assert_eq!(Report::read(b"{}"), None);
    }
}
