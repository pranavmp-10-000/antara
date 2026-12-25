//! Differences between project files and custom design rules.

use std::collections::BTreeMap;

use antara_core::Result;
use antara_core::change::{Class, Field, Kind, Record};
use antara_core::driver::{Diff, Source};
use antara_core::model::{self, Object};
use serde_json::Value;

use crate::compare::{digest, text};
use crate::schematic::squeeze;
use crate::sexpr::Document;

/// Extension of project files.
pub const PROJECT: &str = ".kicad_pro";
/// Extension of files with custom design rules.
pub const RULES: &str = ".kicad_dru";
/// Window layout and other settings of one user.
pub const LOCAL: &str = ".kicad_prl";

type Fields = BTreeMap<String, (Class, Field)>;
type Objects = std::result::Result<Vec<Object>, String>;

/// Compares every project and rule file that changed.
pub fn rules(old: &Source, new: &Source, changed: &[&str], diff: &mut Diff) -> Result<()> {
    for path in changed.iter().copied() {
        let parse: fn(&str) -> Objects = match path {
            p if p.ends_with(PROJECT) => project,
            p if p.ends_with(RULES) => custom_rules,
            p if p.ends_with(LOCAL) => {
                let class = Class::Metadata;
                let record =
                    Record::new(Kind::Modify, class, path, "settings", "settings", "local");
                diff.records
                    .push(record.with("settings", None, Some(digest(""))));
                continue;
            }
            _ => continue,
        };
        let side = |source: &Source| -> Result<Objects> {
            Ok(match source.text(path)? {
                Some(text) => parse(&text),
                None if source.has(path) => Err("not UTF-8 text".into()),
                None => Ok(vec![]),
            })
        };
        match (side(old)?, side(new)?) {
            (Ok(a), Ok(b)) => {
                diff.records
                    .extend(model::records(path, &model::matching(&a, &b)));
                if path.ends_with(RULES) {
                    diff.records.extend(reordered(path, &a, &b));
                }
            }
            (Err(why), _) | (_, Err(why)) => diff.failed.push((path.to_owned(), why)),
        }
    }
    Ok(())
}

/// The last rule that matches wins, so their order matters.
fn reordered(path: &str, old: &[Object], new: &[Object]) -> Option<Record> {
    let common = |a: &[Object], b: &[Object]| -> Vec<String> {
        let both = a.iter().filter(|o| b.iter().any(|p| p.id == o.id));
        both.map(|o| o.name.clone()).collect()
    };
    let (before, after) = (common(old, new), common(new, old));
    let class = Class::Functional;
    let record = Record::new(Kind::Modify, class, path, "order", "design rules", "custom");
    let lists = (
        Some(Field::List(before.clone())),
        Some(Field::List(after.clone())),
    );
    (before != after).then(|| record.with("order", lists.0, lists.1))
}

/// The objects of a project or rule file.
pub fn objects(path: &str, text: &str) -> Vec<Object> {
    let parse = if path.ends_with(RULES) {
        custom_rules
    } else {
        project
    };
    parse(text).unwrap_or_default()
}

fn object(kind: &'static str, name: &str, class: Class, fields: Fields) -> Object {
    Object {
        id: format!("{kind}:{name}"),
        kind,
        name: name.into(),
        class,
        fields,
        key: None,
        at: None,
        reads: vec![],
        summary: None,
    }
}

/// A JSON number of millimetres.
fn length(value: &Value) -> Option<Field> {
    value
        .as_f64()
        .map(|mm| Field::Length((mm * 1e6).round() as i64))
}

/// Any other JSON value.
fn field(value: &Value) -> Field {
    match value {
        Value::Bool(b) => Field::Bool(*b),
        Value::String(s) => text(s),
        other => match other.as_i64() {
            Some(n) => Field::Int(n),
            None => text(&other.to_string()),
        },
    }
}

/// Net class settings that end up on the board, as opposed to in the drawing.
fn is_physical(name: &str) -> bool {
    ["clearance", "track", "via", "diff_pair"]
        .iter()
        .any(|part| name.contains(part))
}

fn project(source: &str) -> Objects {
    let json: Value = serde_json::from_str(source).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for class in json["net_settings"]["classes"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let name = class["name"].as_str().unwrap_or_default();
        let mut fields = Fields::new();
        for (key, value) in class
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(k, _)| *k != "name")
        {
            let entry = match (is_physical(key), length(value)) {
                (true, Some(length)) => (Class::Functional, length),
                _ => (Class::Cosmetic, field(value)),
            };
            fields.insert(key.replace('_', " "), entry);
        }
        out.push(object("net class", name, Class::Functional, fields));
    }

    let mut rules = Fields::new();
    for (key, value) in json["board"]["design_settings"]["rules"]
        .as_object()
        .into_iter()
        .flatten()
    {
        let value = if value.is_boolean() {
            None
        } else {
            length(value)
        }
        .unwrap_or(field(value));
        rules.insert(key.replace('_', " "), (Class::Functional, value));
    }
    out.push(object("design rules", "board", Class::Functional, rules));

    // Everything else, by its path in the file.
    let mut rest = Fields::new();
    flatten("", &json, &mut rest);
    rest.retain(|path, _| {
        !path.starts_with("net_settings.classes")
            && !path.starts_with("board.design_settings.rules")
    });
    out.push(object("settings", "project", Class::Metadata, rest));
    let mut seen = std::collections::BTreeSet::new();
    out.retain(|o| seen.insert(o.id.clone()));
    Ok(out)
}

/// Settings that change the design: which nets belong to a class, what a bus
/// carries, and the values of text variables.
const FUNCTIONAL: &[&str] = &[
    "net_settings.netclass_assignments",
    "net_settings.netclass_patterns",
    "schematic.bus_aliases",
    "text_variables",
];

fn flatten(path: &str, value: &Value, out: &mut Fields) {
    if let Value::Object(map) = value {
        for (key, value) in map {
            let path = if path.is_empty() {
                key.clone()
            } else {
                format!("{path}.{key}")
            };
            flatten(&path, value, out);
        }
        return;
    }
    let functional = FUNCTIONAL.iter().any(|p| path.starts_with(p));
    let class = if functional {
        Class::Functional
    } else {
        Class::Metadata
    };
    out.insert(path.to_owned(), (class, field(value)));
}

fn custom_rules(source: &str) -> Objects {
    let doc = Document::parse(source).map_err(crate::project::reason)?;
    let mut out = Vec::new();
    for rule in doc.items().filter(|n| n.is("rule")) {
        let parts = rule.items().skip(2).map(|n| squeeze(n, &[]));
        let content = text(&parts.collect::<Vec<_>>().join(" "));
        let fields = Fields::from([("rule".into(), (Class::Functional, content))]);
        out.push(object(
            "design rule",
            &rule.arg(1),
            Class::Functional,
            fields,
        ));
    }
    // Several rules can have the same name.
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    for rule in &mut out {
        let n = seen.entry(rule.id.clone()).or_default();
        if *n > 0 {
            rule.id = format!("{}#{n}", rule.id);
        }
        *n += 1;
    }
    Ok(out)
}
