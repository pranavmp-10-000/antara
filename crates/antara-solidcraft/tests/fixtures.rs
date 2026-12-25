//! Checks the driver on designs that SolidCraft saved.
#![allow(clippy::unwrap_used)]

use antara_core::change::{Class, Field, Kind, Record};
use antara_solidcraft::compare;
use antara_solidcraft::document::Document;
use serde_json::{Value, json};

fn load(name: &str) -> Document {
    let path = format!("{}/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    Document::read(&std::fs::read(path).unwrap()).unwrap()
}

fn show(field: &Option<Field>) -> String {
    match field {
        None => "-".into(),
        Some(Field::Text(s)) => s.clone(),
        Some(Field::Bool(b)) => b.to_string(),
        Some(Field::Int(n)) => n.to_string(),
        Some(Field::List(l)) => l.join(","),
        Some(_) => "…".into(),
    }
}

fn line(r: &Record) -> String {
    let field = r.field.as_deref().unwrap_or("-");
    let (kind, old, new) = (r.kind.name(), show(&r.old), show(&r.new));
    format!(
        "{kind} {} {}: {field}: {old} > {new}",
        r.object_kind, r.name
    )
}

/// The changes that are shown by default, in order.
fn changes(old: &str, new: &str) -> Vec<String> {
    let records = compare("bracket.sc", Some(load(old)), Some(load(new)));
    let mut out: Vec<String> = records
        .iter()
        .filter(|r| r.class <= Class::Placement)
        .map(line)
        .collect();
    out.sort();
    out
}

#[test]
fn saving_without_an_edit_changes_nothing() {
    assert_eq!(
        compare("a.sc", Some(load("base.sc")), Some(load("resaved.sc"))),
        []
    );
}

#[test]
fn a_parameter_shows_what_follows_from_it() {
    assert_eq!(
        changes("base.sc", "wall.sc"),
        [
            "derived dimension d1: result: 40 mm > 50 mm",
            "derived parameter width: result: 40 mm > 50 mm",
            "derived sketch Sketch1: geometry: … > …",
            "modify parameter wall: value: 4 mm > 5 mm",
        ]
    );
    let records = compare("a.sc", Some(load("base.sc")), Some(load("wall.sc")));
    let d1 = records.iter().find(|r| r.name == "d1").unwrap();
    assert_eq!(d1.about, ["Sketch1", "feature:1"]);
}

#[test]
fn only_the_feature_that_moved_is_reported() {
    let order = "modify feature Box2: order: after Box1 > after Extrude1";
    assert_eq!(changes("base.sc", "reordered.sc"), [order]);
    assert_eq!(changes("reordered.sc", "base.sc").len(), 1);
}

#[test]
fn a_new_name_is_not_a_new_object() {
    assert_eq!(
        changes("base.sc", "renamed.sc"),
        [
            "modify feature Extrude2: extent.distance: wall > thickness",
            "modify feature Plate: extent.distance: wall > thickness",
            "modify parameter width: value: wall * 10 (= 40 mm) > thickness * 10 (= 40 mm)",
            "rename feature Plate: -: - > -",
            "rename parameter thickness: -: - > -",
        ]
    );
}

#[test]
fn placement_sketches_materials_and_looks() {
    let moved = changes("base.sc", "moved.sc");
    assert!(
        moved.contains(&"modify occurrence Body2:1: position: (0, 0, 0) > (0, 20, 0)".into()),
        "{moved:?}"
    );
    assert_eq!(
        changes("base.sc", "sketch.sc"),
        ["modify sketch Sketch2: curves: circle c1 > circle c1,circle c2"]
    );
    // The colour is cosmetic, the material is not.
    assert_eq!(
        changes("base.sc", "looks.sc"),
        ["modify design bracket.sc: materials.Body1: - > Steel"]
    );
}

#[test]
fn a_newer_format_is_not_a_design_change() {
    let (old, new) = ("hinge-format-1.solidcraft", "hinge-format-101.solidcraft");
    assert_eq!(changes(old, new), [] as [String; 0]);
    let all = compare("a.solidcraft", Some(load(old)), Some(load(new)));
    assert!(all.iter().any(|r| r.field.as_deref() == Some("format")));
}

/// Calls `visit` with a pointer to every value that has no parts.
fn leaves(value: &Value, path: &str, visit: &mut dyn FnMut(&str)) {
    match value {
        Value::Object(map) if !map.is_empty() => {
            for (key, value) in map {
                let key = key.replace('~', "~0").replace('/', "~1");
                leaves(value, &format!("{path}/{key}"), visit);
            }
        }
        Value::Array(list) if !list.is_empty() => {
            for (n, value) in list.iter().enumerate() {
                leaves(value, &format!("{path}/{n}"), visit);
            }
        }
        _ => visit(path),
    }
}

/// Whatever SolidCraft writes into a design, a change of it must show up.
#[test]
fn no_value_can_change_unnoticed() {
    let mut count = 0;
    for name in ["base.sc", "looks.sc", "hinge-format-101.solidcraft"] {
        let old = load(name);
        let root = Value::Object(old.root.clone());
        leaves(&root, "", &mut |path| {
            let mut root = root.clone();
            let value = root.pointer_mut(path).unwrap();
            *value = match &*value {
                Value::Number(n) => json!(n.as_f64().unwrap() + 0.001),
                Value::String(s) => json!(format!("{s}x")),
                Value::Bool(b) => json!(!b),
                _ => json!("new"),
            };
            let Value::Object(root) = root else {
                unreachable!()
            };
            let mut new = old.clone();
            new.root = root;
            let records = compare("a.sc", Some(old.clone()), Some(new.clone()));
            assert!(!records.is_empty(), "{name}{path}");
            // What builds the part must not be filed under metadata.
            let builds = ["/features/", "/params/", "/occurrences/", "/assembly/"];
            let aside = [
                "/name",
                "names",
                "/counters",
                "/comment",
                "/model",
                "/param_names",
                "/view",
                "format",
                "name_kept",
            ];
            if builds.iter().any(|b| path.starts_with(b)) && !aside.iter().any(|a| path.contains(a))
            {
                assert!(
                    records.iter().any(|r| r.class <= Class::Placement),
                    "{name}{path}"
                );
            }
            count += 1;
        });
    }
    assert!(count > 300, "{count}");
}

#[test]
fn what_is_not_a_design_is_refused() {
    for text in [
        "",
        "{}",
        "[]",
        "PK\x03\x04",
        r#"{"format": "solidcraft/x", "features": []}"#,
        r#"{"format": "solidcraft/9"}"#,
    ] {
        assert!(Document::read(text.as_bytes()).is_err(), "{text}");
    }
    let deep = format!(
        r#"{{"format": "solidcraft/9", "features": {}{}}}"#,
        "[".repeat(10_000),
        "]".repeat(10_000)
    );
    assert!(Document::read(deep.as_bytes()).is_err());
}

#[test]
fn odd_documents_do_not_panic() {
    let read = |json: Value| Document::read(json.to_string().as_bytes()).unwrap();
    let odd = read(json!({
        "format": "solidcraft/101",
        "features": [1, null, {"id": 1, "name": "A"}, {"id": 1, "name": "B"}, {"type": "sketch", "sketch": {
            "points": 1, "curves": [1, {"id": 5}], "constraints": [{"type": "tangent", "a": 99, "b": -1, "value": {}}]}}],
        "params": [{"name": "a", "expr": "a"}, {"name": "a"}, 7],
        "occurrences": [{"id": 1, "transform": [[1], [], [], []]}, {"id": 1}],
        "assembly": [], "components": {"x": 1}
    }));
    let plain = read(json!({"format": "solidcraft/100", "features": []}));
    for (a, b) in [(&odd, &plain), (&plain, &odd), (&odd, &odd)] {
        compare("a.sc", Some(a.clone()), Some(b.clone()));
        compare("a.sc", None, Some(b.clone()));
        compare("a.sc", Some(a.clone()), None);
    }
    let added = compare("a.sc", None, Some(load("base.sc")));
    assert!(added.iter().all(|r| r.kind == Kind::Add));
}
