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

/// A document with one edit.
fn edited(document: &Document, edit: impl FnOnce(&mut Value)) -> Document {
    let mut root = Value::Object(document.root.clone());
    edit(&mut root);
    let Value::Object(root) = root else {
        unreachable!()
    };
    let mut out = document.clone();
    out.root = root;
    out
}

fn important(old: &Document, new: &Document) -> Vec<String> {
    let records = compare("a.sc", Some(old.clone()), Some(new.clone()));
    let shown = records.iter().filter(|r| r.class <= Class::Placement);
    shown.map(line).collect()
}

fn add_param(root: &mut Value, name: &str, expr: &str) {
    let param = json!({"name": name, "expr": expr, "unit": "mm", "model": false});
    root["params"].as_array_mut().unwrap().push(param);
}

fn move_hole(root: &mut Value) {
    let x = &mut root["features"][2]["sketch"]["points"][1]["pos"][0];
    *x = json!(x.as_f64().unwrap() + 5.0);
}

/// Whatever SolidCraft writes into a design, a change of it must show up, also
/// beside other changes: in the same object, and elsewhere.
#[test]
fn no_value_can_change_unnoticed() {
    let mut count = 0;
    for name in ["base.sc", "looks.sc", "hinge-format-101.solidcraft"] {
        let old = load(name);
        let root = Value::Object(old.root.clone());
        let other = edited(&old, |root| add_param(root, "unrelated", "1 mm"));
        leaves(&root, "", &mut |path| {
            let mutate = |root: &mut Value| {
                let value = root.pointer_mut(path).unwrap();
                *value = match &*value {
                    Value::Number(n) => json!(n.as_f64().unwrap() + 0.001),
                    Value::String(s) => json!(format!("{s}x")),
                    Value::Bool(b) => json!(!b),
                    _ => json!("new"),
                };
            };
            let new = edited(&old, mutate);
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
            // One that is the same but for its number was made again.
            let number = path.matches('/').count() == 3 && path.ends_with("/id");
            let builds = !number
                && builds.iter().any(|b| path.starts_with(b))
                && !aside.iter().any(|a| path.contains(a));
            if builds {
                assert!(!important(&old, &new).is_empty(), "{name}{path}");
                // The same lines, and one for the other change.
                let both = important(&old, &edited(&other, mutate));
                for line in important(&old, &new) {
                    assert!(
                        both.contains(&line),
                        "{name}{path}: {line} is not in {both:?}"
                    );
                }
            }
            let sketch = path
                .split("/sketch/")
                .next()
                .filter(|_| path.contains("/sketch/"));
            // The number of a constraint means nothing by itself, and the value
            // of one with a parameter is a copy.
            let copy = path
                .strip_suffix("/value")
                .is_some_and(|constraint| root.pointer(&format!("{constraint}/param")).is_some());
            let number = copy || path.contains("/constraints/") && path.ends_with("/id");
            if let Some(feature) = sketch.filter(|_| builds && !number) {
                // Another circle in the same sketch.
                let circle = |root: &mut Value| {
                    let curves = root
                        .pointer_mut(&format!("{feature}/sketch/curves"))
                        .unwrap();
                    let circle = json!({"id": "c99", "type": "circle", "c": 0, "r": 1.0});
                    curves.as_array_mut().unwrap().push(circle);
                };
                let alone = important(&old, &edited(&old, circle));
                let both = important(&old, &edited(&edited(&old, mutate), circle));
                assert_ne!(alone, both, "{name}{path}");
                // The same if the constraint was deleted and made again.
                if let Some((list, rest)) = path.split_once("/constraints/") {
                    let n = rest.split('/').next().unwrap();
                    let again = |root: &mut Value| {
                        *root
                            .pointer_mut(&format!("{list}/constraints/{n}/id"))
                            .unwrap() = json!("k99");
                        circle(root);
                    };
                    let alone = important(&old, &edited(&old, again));
                    let both = important(&old, &edited(&edited(&old, mutate), again));
                    assert_ne!(alone, both, "{name}{path} made again");
                }
            }
            count += 1;
        });
    }
    assert!(count > 300, "{count}");
}

#[test]
fn a_move_shows_beside_other_changes_and_without_a_false_cause() {
    let old = load("base.sc");
    let moved = "modify sketch Sketch2: geometry: … > …";
    let new = edited(&old, |root| {
        move_hole(root);
        add_param(root, "unrelated", "1 mm");
    });
    assert!(important(&old, &new).contains(&moved.to_owned()));
    let new = edited(&old, |root| {
        move_hole(root);
        let circle = json!({"id": "c9", "type": "circle", "c": 0, "r": 1.0});
        root["features"][2]["sketch"]["curves"]
            .as_array_mut()
            .unwrap()
            .push(circle);
    });
    assert!(important(&old, &new).contains(&moved.to_owned()));
}

/// A constraint that is made again gets a new ID and can read the same.
#[test]
fn a_constraint_that_was_made_again_shows() {
    let with = |id: &str, more: Value, circle: bool| {
        edited(&load("base.sc"), |root| {
            let sketch = &mut root["features"][2]["sketch"];
            let mut constraint = json!({"id": id, "type": "point_along", "p": 1, "c": 0});
            let more = more.as_object().unwrap().clone();
            constraint.as_object_mut().unwrap().extend(more);
            sketch["constraints"]
                .as_array_mut()
                .unwrap()
                .push(constraint);
            if circle {
                let circle = json!({"id": "c9", "type": "circle", "c": 0, "r": 1.0});
                sketch["curves"].as_array_mut().unwrap().push(circle);
            }
        })
    };
    let geometry = "modify sketch Sketch2: geometry: … > …".to_owned();
    for (a, b) in [
        (json!({"at": 0.2}), json!({"at": 0.8})),
        (json!({"at": 0.2}), json!({"at": 0.2, "flip": true})),
        (json!({"far": false}), json!({"far": true})),
    ] {
        let shown = important(&with("k20", a.clone(), false), &with("k21", b, true));
        assert!(shown.contains(&geometry), "{shown:?}");
        let shown = important(&with("k20", a.clone(), false), &with("k21", a, true));
        assert!(!shown.contains(&geometry), "{shown:?}");
    }
}

#[test]
fn deleting_a_curve_does_not_change_the_others() {
    let sketch = |circle: bool| {
        edited(&load("base.sc"), |root| {
            let sketch = &mut root["features"][2]["sketch"];
            let point = |n: i32| json!({"id": format!("q{n}"), "pos": [n, 0.0], "fixed": false});
            let first = if circle { 1 } else { 0 };
            sketch["points"] = (0..first + 4).map(|n| point(n + 1 - first)).collect();
            let spline = json!({"id": "s1", "type": "spline", "pts": [first, first + 1],
                "handles": [first + 2, first + 3]});
            let line = json!({"id": "l1", "type": "line", "a": first, "b": first + 1});
            let circle = circle.then(|| json!({"id": "c1", "type": "circle", "c": 0, "r": 1.0}));
            sketch["curves"] = circle.into_iter().chain([spline, line]).collect();
            sketch["constraints"] = json!([{"id": "k1", "type": "pattern_point", "p": first,
                "q": first + 1, "directions": [[first + 1, [1.0, 0.0]], null]}]);
        })
    };
    assert_eq!(
        important(&sketch(true), &sketch(false)),
        ["modify sketch Sketch2: curves: circle c1,spline s1,line l1 > spline s1,line l1"]
    );
}

#[test]
fn a_reference_is_more_than_its_name() {
    let same = edited(&load("base.sc"), |root| {
        root["features"][0]["name"] = json!("Hole");
        root["features"][2]["name"] = json!("Hole");
    });
    let new = edited(&same, |root| {
        root["features"][3]["sketch"] = json!(1);
        add_param(root, "a", "1 mm");
    });
    let shown = important(&same, &new);
    let wanted = "modify feature Extrude2: sketch: Hole (#3) > Hole (#1)";
    assert!(shown.contains(&wanted.to_owned()), "{shown:?}");
    // A name that looks like that label.
    let odd = |to: i32| {
        edited(&same, |root| {
            root["features"][4]["name"] = json!("Hole (#1)");
            root["features"][3]["sketch"] = json!(to);
            root["features"][3]["features"] = json!([to]);
        })
    };
    assert_eq!(important(&odd(1), &odd(5)).len(), 2);
}

#[test]
fn a_parameter_without_a_known_value_is_not_forgotten() {
    let with = |a: &str| {
        edited(&load("base.sc"), |root| {
            add_param(root, "a", a);
            add_param(root, "b", "max(a, 2 mm)");
            add_param(root, "c", "b + 1 mm");
            add_param(root, "d", "max(1 mm, 2 mm)");
        })
    };
    assert_eq!(
        important(&with("1 mm"), &with("9 mm")),
        [
            "modify parameter a: value: 1 mm > 9 mm",
            "derived parameter b: depends on: - > a",
            "derived parameter c: depends on: - > b",
        ]
    );
}

fn fillet(id: i64, radius: &str, edges: Value) -> Value {
    json!({"id": id, "name": "Fillet1", "type": "fillet", "radius": radius, "edge_names": edges,
        "suppressed": false})
}

#[test]
fn a_feature_that_was_made_again_shows_what_is_different() {
    let with = |at: usize, fillet: Value| {
        edited(&load("base.sc"), |root| {
            root["features"].as_array_mut().unwrap().insert(at, fillet);
        })
    };
    let old = with(2, fillet(20, "2 mm", json!(["F2:a"])));
    assert_eq!(
        important(&load("base.sc"), &old),
        ["add feature Fillet1: -: - > fillet, radius 2 mm, 1 edge"]
    );
    let again = |at, radius| with(at, fillet(21, radius, json!(["F2:a"])));
    assert_eq!(
        important(&old, &again(2, "3 mm")),
        ["modify feature Fillet1: radius: 2 mm > 3 mm"]
    );
    // It goes to the end of the timeline.
    assert_eq!(
        important(&old, &again(7, "2 mm")),
        [
            "modify feature Fillet1: order: after Extrude1 > after Body Transfer"
                .replace("Body Transfer", "BodyTransfer1")
        ]
    );
    // It uses nothing any more.
    let none = with(2, fillet(20, "3 mm", json!([])));
    let records = compare("a.sc", Some(old.clone()), Some(none));
    assert!(
        records
            .iter()
            .all(|r| r.name != "Fillet1" || r.reads.is_empty())
    );
}

#[test]
fn a_body_with_another_name_is_the_same_body() {
    let name = |document: &Document, body: &str| {
        edited(document, |root| {
            root["features"][1]["body_names"] = json!([body]);
            root["materials"] = json!({ body: "Steel" });
            root["features"][3]["participants"] = json!([body]);
        })
    };
    let old = name(&load("base.sc"), "Body1");
    assert_eq!(
        important(&old, &name(&old, "Plate")),
        ["rename body Plate: -: - > -"]
    );
    let new = edited(&name(&old, "Plate"), |root| {
        root["materials"]["Plate"] = json!("Brass")
    });
    assert_eq!(important(&old, &new).len(), 2);
    // Two that change places are not renamed: everything about them changed.
    let two = |a: &str, b: &str| {
        edited(&load("base.sc"), |root| {
            root["features"][1]["body_names"] = json!([a]);
            root["features"][4]["body_names"] = json!([b]);
        })
    };
    let swapped = important(&two("A", "B"), &two("B", "A"));
    assert_eq!(swapped.len(), 2, "{swapped:?}");
    assert!(
        swapped.iter().all(|l| l.contains("body_names")),
        "{swapped:?}"
    );
}

/// The name of a body can also be that of a parameter, a material or a key.
#[test]
fn renaming_a_body_touches_nothing_else_of_that_name() {
    let with = |body: &str, distance: &str, material: &str| {
        edited(&load("base.sc"), |root| {
            add_param(root, "side", "9 mm");
            root["features"][1]["body_names"] = json!([body]);
            root["features"][1]["extent"]["distance"] = json!(distance);
            root["features"][3]["participants"] = json!([body]);
            root["materials"] = json!({ body: material });
        })
    };
    let renamed = |from: &str, to: &str| {
        let shown = important(&with(from, "wall", "Steel"), &with(to, "wall", "Steel"));
        assert_eq!(shown, [format!("rename body {to}: -: - > -")]);
    };
    renamed("wall", "side");
    renamed("Steel", "Plate");
    // `a` is a key of every line, `line` a type.
    renamed("a", "left");
    renamed("line", "circle");
    assert_eq!(
        important(
            &with("wall", "wall", "Steel"),
            &with("side", "side", "Steel")
        ),
        [
            "modify feature Extrude1: extent.distance: wall > side",
            "rename body side: -: - > -",
        ]
    );
    assert_eq!(
        important(
            &with("Steel", "wall", "Steel"),
            &with("Brass", "wall", "Brass")
        ),
        [
            "modify design a.sc: materials.Brass: Steel > Brass",
            "rename body Brass: -: - > -",
        ]
    );
}

/// The same for every text in a design: it changes from the old name of a body
/// to the new one, while the body does too.
#[test]
fn no_text_can_change_behind_a_renamed_body() {
    let mut count = 0;
    for name in ["base.sc", "looks.sc", "hinge-format-101.solidcraft"] {
        let old = load(name);
        let root = Value::Object(old.root.clone());
        leaves(&root, "", &mut |path| {
            let value = root.pointer(path).unwrap();
            let key = path.trim_end_matches(|c: char| c.is_ascii_digit() || c == '/');
            // Names of bodies and features, and the format, are not such texts.
            let aside = [
                "body_names",
                "param_names",
                "participants",
                "body",
                "bodies",
                "/format",
                "/name",
                "/id",
            ];
            let (Value::String(text), false) = (value, aside.iter().any(|a| key.ends_with(a)))
            else {
                return;
            };
            if ![
                "/features/",
                "/params/",
                "/materials/",
                "/assembly/",
                "/units",
            ]
            .iter()
            .any(|b| path.starts_with(b))
            {
                return;
            }
            let body = |document: &Document, body: &str| {
                edited(document, |root| {
                    let last = root["features"].as_array_mut().unwrap().last_mut().unwrap();
                    last["body_names"] = json!([body]);
                })
            };
            let to = format!("{text}x");
            let both = body(
                &edited(&old, |root| *root.pointer_mut(path).unwrap() = json!(to)),
                &to,
            );
            let shown = important(&body(&old, text), &both);
            assert!(
                shown.iter().any(|l| l.starts_with("rename body")),
                "{name}{path}"
            );
            assert!(shown.len() >= 2, "{name}{path}: {shown:?}");
            count += 1;
        });
    }
    assert!(count > 60, "{count}");
}

#[test]
fn joints_and_placements_are_readable() {
    let with = |angle: f64, x: f64| {
        edited(&load("hinge-format-101.solidcraft"), |root| {
            root["assembly"]["joints"][0]["values"] = json!([angle]);
            root["occurrences"][0]["transform"][3][0] = json!(x);
        })
    };
    let half = std::f64::consts::FRAC_PI_4;
    let shown = important(&with(0.0, 1.1e-14), &with(half, 5.0));
    assert!(
        shown.contains(&"modify joint Hinge: values: 0° > 45°".to_owned()),
        "{shown:?}"
    );
    assert!(
        shown.contains(&"modify occurrence LeafA:1: position: (0, 0, 0) > (5, 0, 0)".to_owned()),
        "{shown:?}"
    );
    // What is shown as 0 still counts.
    assert_eq!(important(&with(0.0, 0.0), &with(0.0, 5e-10)).len(), 1);
}

#[test]
fn large_numbers_and_keys_with_nul_count() {
    let with = |n: u64, a: i64| {
        edited(&load("base.sc"), |root| {
            root["configs"] = json!({"n": n, "a": a, "a\0": a});
        })
    };
    let big = 12_286_972_441_041_787_001;
    assert_eq!(
        important(&with(big, 1), &with(big + 1, 1)),
        ["modify design a.sc: configs.n: 12286972441041787001 > 12286972441041787002"]
    );
    assert_eq!(important(&with(big, 1), &with(big, 2)).len(), 2);
}

/// Older versions named the features of a pattern, newer ones number them.
#[test]
fn a_name_and_the_number_it_stands_for_are_the_same() {
    let with = |features: Value| {
        edited(&load("base.sc"), |root| {
            root["features"][4]["features"] = features
        })
    };
    let by_name = with(json!(["Extrude1"]));
    assert!(important(&by_name, &with(json!([2]))).is_empty());
    assert_eq!(important(&by_name, &with(json!([4]))).len(), 1);
    let renamed = edited(&with(json!([2])), |root| {
        root["features"][1]["name"] = json!("Plate")
    });
    assert_eq!(
        important(&by_name, &renamed),
        ["rename feature Plate: -: - > -"]
    );
}

#[test]
fn an_edit_shows_although_the_format_is_newer() {
    let old = edited(&load("base.sc"), |root| {
        root["format"] = json!("solidcraft/90");
        root["features"][4]
            .as_object_mut()
            .unwrap()
            .remove("suppressed");
    });
    let new = edited(&load("base.sc"), |root| {
        root["features"][4]["suppressed"] = json!(true);
        root["features"][4]["new_setting"] = json!(true);
    });
    assert_eq!(
        important(&old, &new),
        ["modify feature Box1: suppressed: false > true"]
    );
}

#[test]
fn small_values_and_odd_keys_count() {
    let old = edited(&load("base.sc"), |root| {
        root["sheet"] = json!({"tolerance": 1e-10, "A": {"B": 1}, "A.B": 1, "n": 40.0});
    });
    let set = |path: &str, value: Value| {
        let new = edited(&old, |root| {
            *root.pointer_mut(path).unwrap() = value;
            add_param(root, "a", "1 mm");
        });
        important(&old, &new).len()
    };
    assert_eq!(set("/sheet/tolerance", json!(9e-10)), 2);
    // Closer than what is shown.
    assert_eq!(set("/sheet/n", json!(40.000_000_1)), 2);
    let old_n = edited(&old, |root| root["sheet"]["n"] = json!(0.001_234_567_801));
    let new_n = edited(&old_n, |root| {
        root["sheet"]["n"] = json!(0.001_234_567_809);
        add_param(root, "a", "1 mm");
    });
    assert_eq!(important(&old_n, &new_n).len(), 2);
    assert_eq!(set("/sheet/A/B", json!(2)), 2);
    assert_eq!(set("/sheet/A.B", json!(2)), 2);
    assert_eq!(set("/sheet/n", json!(40.000_000_000_000_01)), 1, "noise");
}

/// A long key around many values must not cost the product of the two.
#[test]
fn long_keys_and_names_stay_cheap() {
    let long = "k".repeat(100_000);
    let many: serde_json::Map<String, Value> =
        (0..20_000).map(|n| (format!("a{n}"), json!(n))).collect();
    // Keys that are short each, but not together.
    let mut deep = json!(many);
    for _ in 0..100 {
        deep = json!({ "k".repeat(60): deep });
    }
    let design = |component: i64, sheet: Value| {
        edited(&load("base.sc"), |root| {
            let place = |n| json!({"id": n, "component": component, "name": "x"});
            root["sheet"] = sheet;
            root["components"] = json!([{"id": 1, "name": long}, {"id": 2, "name": "b"}]);
            root["occurrences"] = (0..20_000).map(place).collect();
        })
    };
    let wide = json!({ long.clone(): many });
    for sheet in [wide, deep] {
        let (old, new) = (design(2, json!({})), design(1, sheet));
        let records = compare("a.sc", Some(old), Some(new));
        let text = |f: &Option<Field>| show(f).len();
        let size: usize = records
            .iter()
            .map(|r| text(&r.old) + text(&r.new) + r.field.as_ref().map_or(0, String::len))
            .sum();
        assert!(records.len() > 20_000 && size < 10_000_000, "{size}");
    }

    // The same for what every change of a feature repeats.
    let feature = |n: i64, name: &str| {
        let fields: serde_json::Map<String, Value> =
            (0..20_000).map(|i| (format!("a{i}"), json!(n))).collect();
        let uses: Vec<String> = (0..20_000).map(|i| format!("F{i}:top")).collect();
        edited(&load("base.sc"), |root| {
            let more = json!({"id": name, "name": name, "type": "x", "more": fields, "uses": uses});
            root["features"].as_array_mut().unwrap().push(more);
        })
    };
    let records = compare("a.sc", Some(feature(1, &long)), Some(feature(2, &long)));
    let size =
        |r: &Record| r.name.len() + r.object.len() + r.reads.iter().map(String::len).sum::<usize>();
    let size: usize = records.iter().map(size).sum();
    assert!(records.len() >= 20_000 && size < 20_000_000, "{size}");
    assert!(records.iter().any(|r| r.reads.len() > 10_000));
}

/// If one side is too large to list, the other must stop at the same places.
#[test]
fn reaching_the_limit_does_not_look_like_deletions() {
    let with = |n: usize, bend: i64| {
        let many: serde_json::Map<String, Value> =
            (0..n).map(|i| (format!("a{i}"), json!(i))).collect();
        edited(&load("base.sc"), |root| {
            root["aaa"] = json!(many);
            root["sheet"] = json!({"rule": {"bend": bend, "gap": 1}});
        })
    };
    let records = compare("a.sc", Some(with(10, 2)), Some(with(1_100_000, 9)));
    let sheet = |r: &&Record| r.field.as_deref().is_some_and(|f| f.starts_with("sheet"));
    let sheet: Vec<String> = records.iter().filter(sheet).map(line).collect();
    assert_eq!(sheet, ["modify design a.sc: sheet: … > …"]);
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
