//! Compares files that real programs wrote.
#![allow(clippy::unwrap_used, clippy::type_complexity)]

use antara_core::change::{Class, Field, Kind, Record};
use antara_step::model::{self, Model};
use antara_step::{SHAPE, UNCHANGED, cache, compare};

fn fixture(name: &str) -> String {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/");
    std::fs::read_to_string(format!("{dir}{name}.step")).unwrap()
}

fn read(text: &str) -> Model {
    model::read(text.as_bytes()).unwrap()
}

fn diff(old: &str, new: &str) -> Vec<Record> {
    compare("a.step", Some(read(old)), Some(read(new)))
}

fn unchanged(records: &[Record]) -> bool {
    matches!(records, [r] if r.field.as_deref() == Some(UNCHANGED))
}

/// What a person sees: object, field and both values.
fn important(old: &str, new: &str) -> Vec<String> {
    let show = |f: &Option<Field>| match f {
        Some(Field::Text(s)) => s.clone(),
        Some(Field::Int(n)) => n.to_string(),
        Some(Field::List(all)) => all.join(", "),
        Some(_) => "?".into(),
        None => "-".into(),
    };
    let line = |r: &Record| {
        let field = r.field.as_deref().unwrap_or(r.kind.name());
        let (old, new) = (show(&r.old), show(&r.new));
        format!("{} {} {field} {old} > {new}", r.object_kind, r.name)
    };
    let all = diff(&fixture(old), &fixture(new));
    let mut out: Vec<String> = all
        .iter()
        .filter(|r| r.class <= Class::Placement)
        .map(line)
        .collect();
    out.sort();
    out
}

#[test]
fn exporting_again_is_no_change() {
    for (old, new) in [
        ("occ", "occ-again"),
        ("occ", "occ-reimport"),
        ("occ-again", "occ-reimport"),
        ("solidcraft", "solidcraft-again"),
    ] {
        let (a, b) = (fixture(old), fixture(new));
        assert_ne!(a, b);
        assert!(unchanged(&diff(&a, &b)), "{new}");
        assert!(unchanged(&diff(&b, &a)), "{new}");
    }
}

#[test]
fn edits_are_described() {
    assert_eq!(
        important("occ", "occ-hole"),
        [
            "body Plate cylinders ⌀4 mm, 2 × ⌀6 mm > ⌀4 mm, 2 × ⌀7 mm",
            "body Plate shape 2 > 2"
        ]
    );
    assert_eq!(
        important("occ", "occ-moved"),
        ["occurrence Bolt_2 position (28, 15, -4) mm > (28, 15, 4) mm"]
    );
    assert_eq!(
        important("occ", "occ-renamed"),
        [
            "occurrence Screw_1 rename - > -",
            "occurrence Screw_2 rename - > -",
            "part Screw rename - > -"
        ]
    );
    assert_eq!(
        important("occ", "occ-added"),
        [
            "body Washer add - > 4 faces",
            "occurrence Washer_1 add - > Washer in Fixture",
            "part Washer add - > -"
        ]
    );
    assert_eq!(
        important("solidcraft", "solidcraft-moved"),
        ["occurrence Body2:1 position (0, 0, 0) mm > (0, 20, 0) mm"]
    );
    assert_eq!(
        important("solidcraft", "solidcraft-wall"),
        ["body bracket/Body1 shape 7 > 7"]
    );
}

/// Splits the data of a file into entities, `#1=...` without the semicolon.
fn entities(text: &str) -> (&str, Vec<String>, &str) {
    let start = text.find("DATA;").unwrap() + 5;
    let end = start + text[start..].find("ENDSEC;").unwrap();
    let all = text[start..end].split(";\n").map(|s| s.trim().to_owned());
    (
        &text[..start],
        all.filter(|s| !s.is_empty()).collect(),
        &text[end..],
    )
}

fn join((head, entities, tail): (&str, Vec<String>, &str)) -> String {
    format!("{head}\n{};\n{tail}", entities.join(";\n"))
}

#[test]
fn numbering_and_order_do_not_matter() {
    for name in ["occ-added", "solidcraft"] {
        let text = fixture(name);
        let (head, mut all, tail) = entities(&text);
        for entity in &mut all {
            // `#12` becomes `#9088`, so what came first comes last.
            let mut out = String::new();
            let mut parts = entity.split('#');
            out.push_str(parts.next().unwrap());
            for part in parts {
                let digits = part.bytes().take_while(u8::is_ascii_digit).count();
                match part[..digits].parse::<u64>() {
                    Ok(id) => out.push_str(&format!("#{}{}", 9_100 - id, &part[digits..])),
                    Err(_) => out.push_str(&format!("#{part}")),
                }
            }
            *entity = out;
        }
        all.sort_by_key(|e| e.bytes().rev().map(u64::from).sum::<u64>() % 97);
        let shuffled = join((head, all, tail));
        assert!(unchanged(&diff(&text, &shuffled)), "{name}");
    }
}

/// Changes every number of a file, one at a time, by a thousandth. Whatever
/// goes unnoticed must be of a kind that has no effect.
#[test]
fn no_edit_goes_unnoticed() {
    for name in ["occ", "solidcraft"] {
        let text = fixture(name);
        let (head, all, tail) = entities(&text);
        let old = read(&text);
        let kind = |e: &str| {
            let kind = e.split_once('=').unwrap().1.trim_start();
            kind.split('(').next().unwrap().trim().to_owned()
        };
        let id = |e: &str| e[1..].split([' ', '=']).next().unwrap().to_owned();
        // Points that are corners, and the control points of curves.
        let refs = |e: &str| -> Vec<String> {
            let parts = e.split('#').skip(2);
            let digits = |p: &str| p.chars().take_while(char::is_ascii_digit).collect();
            parts.map(digits).collect()
        };
        let corners: Vec<String> = all
            .iter()
            .filter(|e| kind(e) == "VERTEX_POINT" || e.contains("B_SPLINE_CURVE"))
            .flat_map(|e| refs(e))
            .collect();
        let (mut tried, mut corners_tried) = (0, 0);
        for n in 0..all.len() {
            let entity = &all[n];
            let what = kind(entity);
            // Two coordinates are a place on a surface.
            let corner = corners.contains(&id(entity)) && entity.matches(',').count() == 3;
            let size = matches!(
                what.as_str(),
                "CIRCLE" | "CYLINDRICAL_SURFACE" | "CONICAL_SURFACE" | "SPHERICAL_SURFACE"
            );
            // A circle in the coordinates of a surface follows from the others.
            let flat = || {
                let place = refs(entity).first().cloned();
                let place = place.and_then(|p| all.iter().find(|e| id(e) == p));
                place.is_some_and(|e| kind(e) == "AXIS2_PLACEMENT_2D")
            };
            if !corner && (!size || flat()) {
                continue;
            }
            let open = entity.find('(').unwrap();
            let mut at = open;
            while let Some(next) = entity[at..].find(['(', ',']) {
                let start = at + next + 1;
                at = start;
                let len = entity[start..].find([',', ')']).unwrap_or(0);
                let word = &entity[start..start + len];
                let Ok(number) = word.trim().parse::<f64>() else {
                    continue;
                };
                let mut edited = all.clone();
                edited[n] = format!(
                    "{}{:?}{}",
                    &entity[..start],
                    number + 1e-3,
                    &entity[start + len..]
                );
                let edited = join((head, edited, tail));
                let found = compare("a.step", Some(old.clone()), Some(read(&edited)));
                assert!(
                    found.iter().any(|r| r.field.as_deref() == Some(SHAPE)),
                    "{name}: {entity} {word}: {found:?}"
                );
                tried += 1;
                corners_tried += usize::from(corner);
            }
        }
        assert!(
            corners_tried > 40 && tried > corners_tried,
            "{tried} {corners_tried}"
        );
    }
}

#[test]
fn a_file_that_comes_or_goes_lists_its_parts() {
    let model = read(&fixture("occ"));
    let added = compare("a.step", None, Some(model.clone()));
    assert!(added.iter().all(|r| r.kind == Kind::Add));
    let count = |kind: &str| added.iter().filter(|r| r.object_kind == kind).count();
    assert_eq!(
        [count("part"), count("body"), count("occurrence")],
        [3, 2, 3]
    );
    assert!(
        compare("a.step", Some(model), None)
            .iter()
            .all(|r| r.kind == Kind::Delete)
    );
}

#[test]
fn the_cache_gives_the_same_model() {
    for name in ["occ-added", "solidcraft"] {
        let model = read(&fixture(name));
        let bytes = cache::encode(&model);
        assert_eq!(cache::decode(&bytes).as_ref(), Some(&model));
        for n in 0..bytes.len() {
            assert_eq!(cache::decode(&bytes[..n]), None);
        }
    }
}

#[test]
fn hostile_files_are_errors_and_not_a_crash() {
    // Any damage: bytes that change, go or come twice.
    let text = fixture("occ-added");
    let mut seed = 1u32;
    let mut next = |below: usize| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as usize % below
    };
    for _ in 0..400 {
        let mut bytes = text.clone().into_bytes();
        for _ in 0..3 {
            let (at, other) = (next(bytes.len()), next(bytes.len()));
            match next(3) {
                0 => bytes[at] = bytes[other],
                1 => drop(bytes.drain(at..(at + next(40)).min(bytes.len()))),
                _ => {
                    let piece = bytes[at..(at + next(40)).min(bytes.len())].to_vec();
                    bytes.splice(other..other, piece);
                }
            }
        }
        if let Ok(new) = model::read(&bytes) {
            compare("a.step", Some(read(&text)), Some(new));
        }
    }

    // Small files that stand for a lot of work.
    let wrap = |data: String| format!("ISO-10303-21;DATA;{data}ENDSEC;END-ISO-10303-21;");
    let head = "#1=SHAPE_REPRESENTATION('',(#2),$);#2=MANIFOLD_SOLID_BREP('',#3);\
                #3=CLOSED_SHELL('',(#4));#4=ADVANCED_FACE('',(),#10,.T.);";
    let doubling: String = (10..80)
        .map(|n| format!("#{n}=X((#{0},#{0}));", n + 1))
        .collect();
    let bomb = wrap(format!("{head}{doubling}#80=DIRECTION('',(1.,0.));"));
    assert!(model::read(bomb.as_bytes()).is_err());
    let circle = wrap(format!("{head}#10=X(#11);#11=X(#10);"));
    assert!(model::read(circle.as_bytes()).is_err());
    let assembly = "#1=PRODUCT('a','a','',());#2=PRODUCT_DEFINITION_FORMATION('','',#1);\
                    #3=PRODUCT_DEFINITION('','',#2,$);\
                    #4=NEXT_ASSEMBLY_USAGE_OCCURRENCE('1','a','',#3,#3,$);";
    let own_part = read(&wrap(assembly.into()));
    assert!(unchanged(&compare(
        "a.step",
        Some(own_part.clone()),
        Some(own_part)
    )));
}

#[test]
fn bodies_with_the_same_name_are_told_apart() {
    let mut old = read(&fixture("occ"));
    let body = old.parts.iter().find(|p| p.name == "Bolt").unwrap().bodies[0].clone();
    let mut bodies: Vec<_> = (0..2000)
        .map(|n| {
            let mut body = body.clone();
            body.center[0] += f64::from(n) * 20.0;
            for item in &mut body.items {
                for x in item.values[..item.points * 3].iter_mut().step_by(3) {
                    *x += f64::from(n) * 20.0;
                }
            }
            body
        })
        .collect();
    let mut new = old.clone();
    old.parts[1].bodies = bodies.clone();
    bodies.reverse();
    let first = bodies.remove(700);
    new.parts[1].bodies = bodies;
    let found = compare("a.step", Some(old.clone()), Some(new.clone()));
    let kinds: Vec<_> = found
        .iter()
        .map(|r| (r.kind, r.object_kind.as_str()))
        .collect();
    assert_eq!(kinds, [(Kind::Delete, "body")]);
    new.parts[1].bodies.insert(0, first);
    assert!(unchanged(&compare("a.step", Some(old), Some(new))));
}

/// Records that a person sees, as `kind object field`.
fn seen(old: &str, new: &str) -> Vec<String> {
    let all = diff(old, new).into_iter();
    let all = all.filter(|r| r.class <= Class::Placement);
    let field = |r: &Record| r.field.clone().unwrap_or(r.kind.name().into());
    all.map(|r| format!("{} {} {}", r.object_kind, r.name, field(&r)))
        .collect()
}

/// Replaces something that must be there.
fn edit(text: &str, from: &str, to: &str) -> String {
    assert!(text.contains(from), "{from}");
    text.replace(from, to)
}

/// Adds entities, before or after the others.
fn with(text: &str, before: &str, after: &str) -> String {
    let (head, all, tail) = entities(text);
    format!("{head}\n{before}{};\n{after}{tail}", all.join(";\n"))
}

#[test]
fn bodies_renamed_in_two_parts_are_renames() {
    let old = fixture("solidcraft");
    let new = edit(&old, "BREP('Body1'", "BREP('Frame'");
    let new = edit(&new, "BREP('Body2'", "BREP('Pin'");
    let found = diff(&old, &new);
    let renamed = found.iter().filter(|r| r.kind == Kind::Rename).count();
    assert_eq!(renamed, 2, "{found:?}");
    assert_eq!(seen(&old, &new), [""; 0]);
}

#[test]
fn a_date_does_not_hide_what_it_is_assigned_to() {
    let base = fixture("occ");
    for assignment in [
        "APPLIED_DATE_AND_TIME_ASSIGNMENT(#9004,#9005,(#9001))",
        "CC_DESIGN_DATE_AND_TIME_ASSIGNMENT(#9004,#9005,(#9001))",
        "APPLIED_APPROVAL_ASSIGNMENT(#9009,(#9001))",
    ] {
        let file = |name: &str, day: u32| {
            let data = format!(
                "#9001=DOCUMENT_FILE('{name}','','',#9002,'','');\n#9002=DOCUMENT_TYPE('x');\n\
                 #9003={assignment};\n#9004=DATE_AND_TIME(#9006,#9007);\n\
                 #9005=DATE_TIME_ROLE('creation_date');\n#9006=CALENDAR_DATE(2026,{day},1);\n\
                 #9007=LOCAL_TIME(1,1,1.,#9008);\n\
                 #9008=COORDINATED_UNIVERSAL_TIME_OFFSET(0,0,.AHEAD.);\n\
                 #9009=APPROVAL(#9010,'{day}');\n#9010=APPROVAL_STATUS('approved');\n"
            );
            with(&base, "", &data)
        };
        let old = file("old.pdf", 1);
        assert!(unchanged(&diff(&old, &file("old.pdf", 2))), "{assignment}");
        assert_eq!(
            seen(&old, &file("new.pdf", 1)),
            ["data document file content"],
            "{assignment}"
        );
    }
}

#[test]
fn reference_designators_are_compared() {
    let old = fixture("occ");
    let usage = "'Bolt_1','',#5,#692,$)";
    let new = edit(&old, usage, "'Bolt_1','',#5,#692,'R99')");
    assert_eq!(seen(&old, &new), ["occurrence Bolt_1 reference designator"]);
    let model = read(&new);
    assert_eq!(cache::decode(&cache::encode(&model)), Some(model));
    let new = edit(&old, usage, "'Bolt_1','spare',#5,#692,$)");
    let found = diff(&old, &new);
    let field = |r: &Record| r.field.as_deref() == Some("description");
    assert!(found.iter().any(field), "{found:?}");
}

#[test]
fn made_up_names_do_not_clash_with_real_ones() {
    let name = |text: String| {
        let text = edit(&text, "'Plate_1'", "'B #2'");
        let text = edit(&text, "'Bolt_1'", "'B'");
        edit(&text, "'Bolt_2'", "'B'")
    };
    let old = name(fixture("occ"));
    assert!(unchanged(&diff(&old, &name(fixture("occ-reimport")))));
    assert_eq!(
        seen(&old, &name(fixture("occ-moved"))),
        ["occurrence B #3 position"]
    );
}

#[test]
fn a_new_part_does_not_change_the_layers_of_others() {
    let layer = "#9500=PRESENTATION_LAYER_ASSIGNMENT('1','',(#698));\n";
    let old = with(&fixture("occ"), "", layer);
    // Another part, whose entities come first.
    let part = "#9601=PRODUCT('Shim','Shim','',());\n\
                #9602=PRODUCT_DEFINITION_FORMATION('','',#9601);\n\
                #9603=PRODUCT_DEFINITION('','',#9602,$);\n\
                #9604=PRODUCT_DEFINITION_SHAPE('','',#9603);\n\
                #9605=SHAPE_DEFINITION_REPRESENTATION(#9604,#9606);\n\
                #9606=SHAPE_REPRESENTATION('',(#9607),$);\n\
                #9607=MANIFOLD_SOLID_BREP('',#9608);\n#9608=CLOSED_SHELL('',(#9609));\n\
                #9609=ADVANCED_FACE('',(),#9610,.T.);\n#9610=SPHERICAL_SURFACE('',#9611,3.);\n\
                #9611=AXIS2_PLACEMENT_3D('',#9612,$,$);\n#9612=CARTESIAN_POINT('',(0.,0.,0.));\n";
    // Entities count in the order of their numbers.
    let low = part.replace("#96", "#");
    let shifted = |text: &str| {
        let mut parts = text.split('#');
        let mut out = parts.next().unwrap().to_owned();
        for part in parts {
            let digits = part.bytes().take_while(u8::is_ascii_digit).count();
            match part[..digits].parse::<u64>() {
                Ok(id) => out += &format!("#{}{}", id + 100, &part[digits..]),
                Err(_) => out += &format!("#{part}"),
            }
        }
        out
    };
    let moved = shifted(&old);
    assert!(unchanged(&diff(&old, &moved)));
    let new = with(&moved, &low, "");
    for (a, b) in [(&old, &new), (&new, &old)] {
        let found = seen(a, b);
        assert!(
            found.iter().any(|r| r.starts_with("part Shim")),
            "{found:?}"
        );
        assert!(!found.iter().any(|r| r.starts_with("data")), "{found:?}");
    }
}

/// A file with one body, whose only face has these entities from `#10` on.
fn one_face(face: &str, unit: &str) -> String {
    format!(
        "ISO-10303-21;DATA;#1=SHAPE_REPRESENTATION('',(#2),#5);\
         #2=MANIFOLD_SOLID_BREP('a',#3);#3=CLOSED_SHELL('',(#4));\
         #5=(GEOMETRIC_REPRESENTATION_CONTEXT(3)GLOBAL_UNIT_ASSIGNED_CONTEXT((#6))\
         REPRESENTATION_CONTEXT('',''));#6=(LENGTH_UNIT()NAMED_UNIT(*)SI_UNIT(.{unit}.,.METRE.));\
         {face}ENDSEC;END-ISO-10303-21;"
    )
}

#[test]
fn the_order_of_holes_does_not_matter() {
    let file = |bounds: &str, size: f64| {
        let mut face = format!(
            "#4=FACE_SURFACE('',({bounds}),#10,.T.);#10=PLANE('',#11);\
             #11=AXIS2_PLACEMENT_3D('',#12,$,$);#12=CARTESIAN_POINT('',(0.,0.,0.));"
        );
        for (n, x, size) in [(20, 0.0, 20.0), (30, 2.0, 3.0), (40, 9.0, size)] {
            let ends = [(0.0, 0.0), (size, 0.0), (size, size), (0.0, size)];
            for (i, (dx, dy)) in ends.into_iter().enumerate() {
                let (id, x, y) = (n + 2 + i, x + dx, x + dy);
                face += &format!("#{id}=CARTESIAN_POINT('',({x:?},{y:?},0.));");
            }
            let [a, b, c, d] = [n + 2, n + 3, n + 4, n + 5];
            face += &format!(
                "#{n}=FACE_BOUND('',#{},.T.);#{}=POLY_LOOP('',(#{a},#{b},#{c},#{d}));",
                n + 1,
                n + 1
            );
        }
        one_face(&face, "MILLI")
    };
    let old = file("#20,#30,#40", 5.0);
    for order in ["#20,#40,#30", "#40,#30,#20"] {
        assert!(unchanged(&diff(&old, &file(order, 5.0))), "{order}");
        assert!(!unchanged(&diff(&old, &file(order, 5.001))), "{order}");
    }
}

#[test]
fn the_unit_of_length_does_not_matter() {
    // The size of the outline and of the surface, in the unit of the file.
    let file = |curve: &dyn Fn(f64) -> String, surface: &dyn Fn(f64) -> String, unit| {
        let by = if unit == "CENTI" { 0.1 } else { 1.0 };
        let (curve, surface, x) = (curve(by), surface(by), 10.0 * by);
        one_face(
            &format!(
                "#4=ADVANCED_FACE('',(#20),#10,.T.);#10={surface};\
                 #11=AXIS2_PLACEMENT_3D('',#12,$,$);#12=CARTESIAN_POINT('',(0.,0.,0.));\
                 #13=DIRECTION('',(0.,0.,1.));#14=VECTOR('',#13,{by:?});\
                 #20=FACE_BOUND('',#21,.T.);#21=EDGE_LOOP('',(#22));\
                 #22=ORIENTED_EDGE('',*,*,#23,.T.);#23=EDGE_CURVE('',#24,#24,#26,.T.);\
                 #24=VERTEX_POINT('',#25);#25=CARTESIAN_POINT('',({x:?},0.,0.));#26={curve};"
            ),
            unit,
        )
    };
    let plane = |_: f64| "PLANE('',#11)".to_owned();
    let ellipse = |a: f64| move |by: f64| format!("ELLIPSE('',#11,{:?},{:?})", a * by, 5.0 * by);
    let extrusion = |_: f64| "SURFACE_OF_LINEAR_EXTRUSION('',#26,#14)".to_owned();
    let offset = |d: f64| {
        move |by: f64| format!("OFFSET_SURFACE('',#15,{:?},.F.);#15=PLANE('',#11)", d * by)
    };
    let cone = |d: f64| {
        move |by: f64| {
            format!(
                "OFFSET_SURFACE('',#15,1.,.F.);#15=CONICAL_SURFACE('',#11,{:?},0.5)",
                d * by
            )
            .replace("1.,.F.", &format!("{by:?},.F."))
        }
    };
    let surfaces: [&dyn Fn(f64) -> String; 4] = [&plane, &extrusion, &offset(2.0), &cone(2.0)];
    for surface in surfaces {
        let old = file(&ellipse(10.0), surface, "MILLI");
        let same = diff(&old, &file(&ellipse(10.0), surface, "CENTI"));
        assert!(unchanged(&same), "{}: {same:?}", surface(1.0));
        let other = file(&ellipse(10.001), surface, "CENTI");
        assert!(!unchanged(&diff(&old, &other)), "{}", surface(1.0));
    }
    let old = file(&ellipse(10.0), &offset(2.0), "MILLI");
    let new = file(&ellipse(10.0), &offset(2.001), "CENTI");
    assert!(!unchanged(&diff(&old, &new)));
}
