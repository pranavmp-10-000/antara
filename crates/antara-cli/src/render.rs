//! Turns change records into text for people, agents and programs.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use antara_core::change::{Class, Field, Kind, Record};
use clap::{Args, ValueEnum};
use serde_json::{Value, json};

use antara_kicad::sheet_nets;
use antara_solidcraft::UNKNOWN;
use antara_step::{SHAPE, UNCHANGED};

use crate::geometry::SAME;
use crate::text::line;

/// Version of the JSON layout.
const SCHEMA: u32 = 1;

/// How to print results.
#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Format {
    /// Grouped text for people
    Human,
    /// All details for programs
    Json,
    /// One short line per change for AI agents
    Compact,
}

/// Options that choose the output format.
#[derive(Args)]
pub struct Output {
    /// Output format
    #[arg(long, value_enum, env = "ANTARA_FORMAT", default_value = "human")]
    format: Format,
    /// Same as --format json
    #[arg(long, conflicts_with = "agent")]
    json: bool,
    /// Same as --format compact
    #[arg(long)]
    agent: bool,
    /// Stop after about this many tokens and say how to go on (compact only)
    #[arg(long, value_name = "N")]
    max_tokens: Option<usize>,
    /// Leave out this many lines of changes (compact only)
    #[arg(long, value_name = "N", default_value_t = 0)]
    skip: usize,
}

impl Output {
    /// The chosen format.
    pub fn format(&self) -> Format {
        match self {
            Output { json: true, .. } => Format::Json,
            Output { agent: true, .. } => Format::Compact,
            Output { format, .. } => *format,
        }
    }

    /// Joins lines, leaving out those before `--skip` and beyond the token
    /// budget. The first `head` lines always stay.
    pub fn limit(&self, lines: Vec<String>, head: usize) -> String {
        let mut out = String::new();
        let (head, body) = lines.split_at(head.min(lines.len()));
        for text in head {
            let _ = writeln!(out, "{text}");
        }
        // English text has about four bytes per token; symbols have fewer.
        let budget = self.max_tokens.map_or(usize::MAX, |n| n.saturating_mul(3));
        for (n, text) in body.iter().enumerate().skip(self.skip) {
            // Always make progress, whatever the budget.
            if n > self.skip && out.len() + text.len() > budget {
                let _ = writeln!(
                    out,
                    "cut: {} more lines; repeat with --skip {n}",
                    body.len() - n
                );
                break;
            }
            let _ = writeln!(out, "{text}");
        }
        out
    }
}

/// Formats nanometres as millimetres without trailing zeros.
fn mm(nm: i64) -> String {
    decimal(nm, 6)
}

/// Formats `n` divided by ten to the power of `digits`.
fn decimal(n: i64, digits: usize) -> String {
    let sign = if n < 0 { "-" } else { "" };
    let (n, unit) = (n.unsigned_abs(), 10u64.pow(digits as u32));
    let text = format!("{sign}{}.{:0digits$}", n / unit, n % unit);
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// The value of a field as text; `units` adds the unit.
pub fn value(field: &Field, units: bool) -> String {
    let unit = |name| if units { name } else { "" };
    match field {
        Field::Text(s) => line(s),
        Field::Bool(b) => if *b { "yes" } else { "no" }.into(),
        Field::Int(n) => n.to_string(),
        Field::Length(n) => format!("{}{}", mm(*n), unit(" mm")),
        Field::Point(x, y) => format!("({}, {}){}", mm(*x), mm(*y), unit(" mm")),
        Field::Angle(n) => format!("{}{}", decimal(*n, 3), unit("°")),
        Field::Area(n) => format!("{}{}", decimal(*n, 6), unit(" mm²")),
        Field::Volume(n) => format!("{}{}", decimal(*n, 6), unit(" mm³")),
        Field::List(items) => line(&items.join(" ")),
        Field::Digest(_) => "…".into(),
    }
}

pub fn json_field(field: &Field) -> Value {
    match field {
        Field::Text(s) => json!(s),
        Field::Bool(b) => json!(b),
        Field::Int(n) => json!(n),
        Field::Length(n) => json!({ "mm": *n as f64 / 1e6 }),
        Field::Point(x, y) => json!({ "x_mm": *x as f64 / 1e6, "y_mm": *y as f64 / 1e6 }),
        Field::Angle(n) => json!({ "deg": *n as f64 / 1e3 }),
        Field::Area(n) => json!({ "mm2": *n as f64 / 1e6 }),
        Field::Volume(n) => json!({ "mm3": *n as f64 / 1e6 }),
        Field::List(items) => json!(items),
        Field::Digest(s) => json!({ "digest": s }),
    }
}

/// A record in the layout that `--json` documents.
pub fn json_record(r: &Record) -> Value {
    let mut out = json!({
        "kind": r.kind.name(),
        "class": r.class.name(),
        "file": r.file,
        "object": r.object,
        "object_kind": r.object_kind,
        "name": r.name,
    });
    let mut put = |key: &str, value: Option<Value>| {
        if let Some(value) = value {
            out[key] = value;
        }
    };
    put("old_name", r.old_name.as_ref().map(|s| json!(s)));
    put("field", r.field.as_ref().map(|s| json!(s)));
    put("old", r.old.as_ref().map(json_field));
    put("new", r.new.as_ref().map(json_field));
    put("probable", r.probable.then_some(Value::Bool(true)));
    put("old_object", r.old_object.as_ref().map(|s| json!(s)));
    put("reads", (!r.reads.is_empty()).then(|| json!(r.reads)));
    out
}

/// Pretty JSON with the schema version first.
pub fn json(body: Value) -> String {
    let mut out = json!({ "schema": SCHEMA });
    if let (Some(out), Value::Object(body)) = (out.as_object_mut(), body) {
        out.extend(body);
    }
    format!("{out:#}\n")
}

/// Whether a record says that the geometry is the same. It is no change, but
/// worth telling.
fn says_same(r: &Record) -> bool {
    matches!(r.field.as_deref(), Some(SAME | UNCHANGED))
}

fn visible(r: &Record, shown: &BTreeSet<Class>) -> bool {
    shown.contains(&r.class) || says_same(r)
}

/// Name of the object with its kind where the name alone is not clear.
pub fn label(r: &Record) -> String {
    let name = line(&r.name);
    match r.object_kind.as_str() {
        "design" if sheet_nets(r).is_some() => "nets".into(),
        "symbol" | "part" | "footprint" | "drawing" | "page" | "design" | "board" => name,
        "geometry" => "geometry".into(),
        "dimension" if !r.about.is_empty() => format!("dimension {name} of {}", line(&r.about[0])),
        kind => format!("{kind} {name}"),
    }
}

/// `n` things of a kind: "2 sketches".
fn count(n: usize, kind: &str) -> String {
    if let Some(stem) = kind.strip_suffix("body").filter(|_| n != 1) {
        return format!("{n} {stem}bodies");
    }
    let end = match kind {
        _ if n == 1 => "",
        _ if kind.ends_with("ch") || kind.ends_with('s') => "es",
        _ => "s",
    };
    format!("{n} {kind}{end}")
}

/// What a record says about its object, for people.
pub fn sentence(r: &Record) -> String {
    if let Some((root, nets)) = sheet_nets(r) {
        return format!("{} changed in {}", nets.len(), line(root));
    }
    let show = |f: &Option<Field>| f.as_ref().map(|f| value(f, true));
    let (old, new) = (show(&r.old), show(&r.new));
    let field = line(r.field.as_deref().unwrap_or_default());
    let detail = |v: Option<String>| {
        v.filter(|v| !v.is_empty())
            .map_or(String::new(), |v| format!(" ({v})"))
    };
    let text = match (r.kind, field.as_str()) {
        (Kind::Delete, "merged into") => {
            format!("merged into {}", new.unwrap_or_default())
        }
        (Kind::Add, "split from") => {
            format!(
                "split from {} with {}",
                old.unwrap_or_default(),
                new.unwrap_or_default()
            )
        }
        (_, "unreadable") => format!("cannot be read as a design: {}", new.unwrap_or_default()),
        (_, "not compared") => format!("not compared: {}", new.unwrap_or_default()),
        (Kind::Add, _) => format!("added{}", detail(new)),
        (Kind::Delete, _) => format!("deleted{}", detail(old)),
        (Kind::Rename, _) => {
            format!(
                "renamed from {}",
                line(r.old_name.as_deref().unwrap_or_default())
            )
        }
        (Kind::Derived, "pins") => pins(r),
        (Kind::Derived, "geometry") => "geometry changed, as did parameters it uses".into(),
        (Kind::Derived, UNKNOWN) => {
            format!("may have changed: it uses {}", new.unwrap_or_default())
        }
        (_, SAME) => "no difference measured in volume, area, size, faces or centre of mass".into(),
        (_, UNCHANGED) => UNCHANGED.into(),
        (_, "formatting") => "saved again without a design change".into(),
        (_, "unexplained") => "changed in a way Antara cannot explain; see --raw".into(),
        (_, "id") => "has a new ID".into(),
        (_, "rerouted") => {
            let count = |f: Option<String>| f.unwrap_or_else(|| "0".into());
            format!("rerouted: {} removed, {} added", count(old), count(new))
        }
        _ if r.object_kind == "drawing" => {
            format!("{} {field} changed", new.unwrap_or_default())
        }
        _ => match (&r.old, &r.new) {
            (Some(Field::Int(0)), Some(Field::Int(0))) if field == SHAPE => {
                "shape changed: the same faces with other edges".into()
            }
            (Some(Field::Int(a)), Some(Field::Int(b))) if field == SHAPE => {
                let count = |n: &i64| count(usize::try_from(*n).unwrap_or(0), "face");
                format!("shape changed: {} replaced by {}", count(a), count(b))
            }
            (Some(Field::Digest(_)), _) | (_, Some(Field::Digest(_))) => {
                format!("{field} changed")
            }
            (Some(Field::List(a)), Some(Field::List(b))) => format!("{field} {}", items(a, b)),
            (Some(Field::Area(a)), Some(Field::Area(b))) if r.object_kind == "body" => {
                format!("{field} {}", change(*a, *b, "mm²"))
            }
            (Some(Field::Volume(a)), Some(Field::Volume(b))) => {
                format!("{field} {}", change(*a, *b, "mm³"))
            }
            _ => {
                let none = || "(none)".to_owned();
                format!(
                    "{field} {} → {}",
                    old.unwrap_or_else(none),
                    new.unwrap_or_else(none)
                )
            }
        },
    };
    if r.probable {
        format!("{text} (probable match)")
    } else {
        text
    }
}

/// Two amounts in millionths and by how much they differ. Shows three
/// decimals if that is enough to see it.
fn change(old: i64, new: i64, unit: &str) -> String {
    let by = new.saturating_sub(old);
    let sign = if by > 0 { "+" } else { "" };
    let show = |n: i64| match by.unsigned_abs() {
        0..10_000 => decimal(n, 6),
        _ => decimal((n as f64 / 1e3).round() as i64, 3),
    };
    format!("{} → {} {unit} ({sign}{})", show(old), show(new), show(by))
}

/// Added and removed pins of a net.
fn pins(r: &Record) -> String {
    let list = |f: &Option<Field>, sign: &str| match f {
        Some(Field::List(pins)) => pins.iter().map(|p| format!("{sign}{}", line(p))).collect(),
        _ => vec![],
    };
    [list(&r.new, "+"), list(&r.old, "-")].concat().join(" ")
}

/// Added and removed items of a list.
fn items(old: &[String], new: &[String]) -> String {
    let only = |a: &[String], b: &[String], sign: &str| -> Vec<String> {
        a.iter()
            .filter(|i| !b.contains(i))
            .map(|i| format!("{sign}{}", line(i)))
            .collect()
    };
    let changed = [only(new, old, "+"), only(old, new, "-")].concat();
    if changed.is_empty() {
        "reordered".into()
    } else {
        changed.join(", ")
    }
}

/// The hidden classes and their counts, such as "14 cosmetic".
fn hidden(records: &[Record], shown: &BTreeSet<Class>) -> Vec<String> {
    let count = |c: &Class| {
        records
            .iter()
            .filter(|r| r.class == *c && !says_same(r))
            .map(weight)
            .sum::<usize>()
    };
    let rest = Class::ALL.iter().filter(|c| !shown.contains(c));
    rest.map(|c| (c, count(c)))
        .filter(|(_, n)| *n > 0)
        .map(|(c, n)| format!("{n} {}", c.name()))
        .collect()
}

/// How many changes a record stands for.
fn weight(r: &Record) -> usize {
    match &r.new {
        Some(Field::Int(n)) if r.object_kind == "drawing" => usize::try_from(*n).unwrap_or(1),
        _ => 1,
    }
}

fn by_file(records: &[Record]) -> BTreeMap<&str, Vec<Record>> {
    let mut out: BTreeMap<&str, Vec<Record>> = BTreeMap::new();
    for record in records {
        out.entry(&record.file).or_default().push(record.clone());
    }
    out
}

/// For a file that is new or gone as a whole: how many objects of each kind
/// it had. Listing each of them would say little, so that takes `--all`.
fn whole_file(records: &[Record], shown: &BTreeSet<Class>) -> Option<(Kind, String)> {
    let file = records
        .iter()
        .find(|r| r.object_kind == "file" && matches!(r.kind, Kind::Add | Kind::Delete))?;
    if records.len() == 1 || shown.len() == Class::ALL.len() {
        return None;
    }
    let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
    for r in records
        .iter()
        .filter(|r| r.kind == file.kind && r.class == Class::Functional)
    {
        if !matches!(
            r.object_kind.as_str(),
            "file" | "routing" | "drawing" | "board" | "design"
        ) {
            *kinds.entry(&r.object_kind).or_default() += 1;
        }
    }
    let words: Vec<String> = kinds.into_iter().map(|(kind, n)| count(n, kind)).collect();
    Some((file.kind, words.join(", ")))
}

/// Grouped by file and object, with the classes in `shown`.
pub fn human(records: &[Record], shown: &BTreeSet<Class>) -> String {
    let mut out = String::new();
    for (file, records) in by_file(records) {
        if !out.is_empty() {
            out.push('\n');
        }
        let _ = writeln!(out, "{}", line(file));
        if let Some((kind, words)) = whole_file(&records, shown) {
            let verb = if kind == Kind::Add {
                "added"
            } else {
                "deleted"
            };
            let words = if words.is_empty() {
                words
            } else {
                format!(" with {words}")
            };
            let _ = writeln!(out, "  {verb}{words}");
            continue;
        }
        let mut objects: Vec<(String, Vec<&Record>)> = Vec::new();
        for record in records.iter().filter(|r| visible(r, shown)) {
            let label = match record.object_kind.as_str() {
                "file" => String::new(),
                _ => label(record),
            };
            match objects
                .iter_mut()
                .find(|(l, all)| *l == label && all[0].object == record.object)
            {
                Some((_, all)) => all.push(record),
                None => objects.push((label, vec![record])),
            }
        }
        let width = objects
            .iter()
            .map(|(l, _)| l.chars().count())
            .max()
            .unwrap_or(0)
            .min(24);
        for (label, records) in objects {
            for (n, record) in records.iter().enumerate() {
                let label = if n == 0 { label.as_str() } else { "" };
                let text = format!("  {label:width$}  {}", sentence(record));
                let _ = writeln!(out, "{}", text.trim_end());
            }
        }
        let hidden = hidden(&records, shown);
        if !hidden.is_empty() {
            let _ = writeln!(out, "  ({} not shown; use --all)", hidden.join(", "));
        }
    }
    out
}

/// Counts per file and class.
pub fn stat(records: &[Record]) -> String {
    let mut out = String::new();
    for (file, records) in by_file(records) {
        let all = hidden(&records, &BTreeSet::new());
        let _ = writeln!(out, "{}: {}", line(file), all.join(", "));
    }
    out
}

/// Quotes a value if it would not read as one word.
pub fn word(s: &str) -> String {
    let plain = !s.is_empty() && !s.contains(char::is_whitespace) && !s.contains('"');
    if plain { line(s) } else { json!(s).to_string() }
}

/// One record as a line for agents.
pub fn compact_record(r: &Record) -> String {
    if let Some((root, nets)) = sheet_nets(r) {
        return format!("~ nets {} in {}", nets.len(), word(root));
    }
    let sign = match r.kind {
        Kind::Add => '+',
        Kind::Delete => '-',
        _ => '~',
    };
    let kind = match r.object_kind.as_str() {
        "symbol" | "part" | "footprint" | "drawing" | "page" | "design" | "board" | "file" => {
            String::new()
        }
        kind => format!("{} ", kind.replace(' ', "-")),
    };
    let name = if r.object_kind == "file" {
        "file".into()
    } else {
        word(&r.name)
    };
    let mut out = format!("{sign} {kind}{name}");
    let show = |f: &Option<Field>| f.as_ref().map(|f| word(&value(f, false)));
    let field = r.field.as_deref().unwrap_or_default();
    let words = match (r.kind, field) {
        (Kind::Rename, _) => format!("was {}", word(r.old_name.as_deref().unwrap_or_default())),
        (Kind::Derived, "pins") => pins(r),
        (Kind::Add | Kind::Delete, "pins") => match r.new.as_ref().or(r.old.as_ref()) {
            Some(Field::List(pins)) => line(&pins.join(" ")),
            _ => String::new(),
        },
        (Kind::Delete, "merged into") => format!("into {}", show(&r.new).unwrap_or_default()),
        (Kind::Add, "split from") => {
            let pins = r.new.as_ref().map_or(String::new(), |f| value(f, false));
            format!("{pins} from {}", show(&r.old).unwrap_or_default())
        }
        (Kind::Add, "" | "part" | "content") => show(&r.new).unwrap_or_default(),
        (Kind::Delete, "" | "part" | "content") => show(&r.old).unwrap_or_default(),
        (_, "formatting" | "id" | "unexplained") => field.to_owned(),
        (_, SAME | UNCHANGED) => word(field),
        (_, "unreadable") => format!("unreadable {}", show(&r.new).unwrap_or_default()),
        (_, "not compared") => format!("not-compared {}", show(&r.new).unwrap_or_default()),
        (_, "rerouted") => format!(
            "pieces -{} +{}",
            show(&r.old).unwrap_or_default(),
            show(&r.new).unwrap_or_default()
        ),
        _ if r.object_kind == "drawing" => {
            format!("{} {}", word(field), show(&r.new).unwrap_or_default())
        }
        _ => match (&r.old, &r.new) {
            (Some(Field::Digest(_)), _) | (_, Some(Field::Digest(_))) => word(field),
            (Some(Field::List(a)), Some(Field::List(b))) => {
                format!("{} {}", word(field), items(a, b))
            }
            (old, new) => {
                let none = || "none".to_owned();
                let (old, new) = (show(old), show(new));
                format!(
                    "{} {} > {}",
                    word(field),
                    old.unwrap_or_else(none),
                    new.unwrap_or_else(none)
                )
            }
        },
    };
    if !words.is_empty() {
        let _ = write!(out, " {words}");
    }
    if r.probable {
        out.push_str(" probable");
    }
    out
}

/// Summary line, then one line per change.
pub fn compact(records: &[Record], shown: &BTreeSet<Class>, title: &str) -> Vec<String> {
    let files = by_file(records);
    let mut head = format!("{title} files={}", files.len());
    for class in Class::ALL {
        let n: usize = records
            .iter()
            .filter(|r| r.class == class)
            .map(weight)
            .sum();
        let _ = write!(head, " {}={n}", class.name());
    }
    head.push_str(" units=mm,deg");
    let mut out = vec![head];
    for (file, records) in files {
        if let Some((kind, words)) = whole_file(&records, shown) {
            let sign = if kind == Kind::Add { '+' } else { '-' };
            out.push(format!("@ {}", line(file)));
            out.push(format!("{sign} file {words}"));
            continue;
        }
        let shown: Vec<_> = records.iter().filter(|r| visible(r, shown)).collect();
        if !shown.is_empty() {
            out.push(format!("@ {}", line(file)));
        }
        out.extend(shown.into_iter().map(compact_record));
    }
    if !hidden(records, shown).is_empty() {
        out.push("more: add --all".into());
    }
    out
}

/// What changed in a file, in a few words: "2 symbols, 1 net".
pub fn summary(records: &[&Record]) -> String {
    let mut kinds: BTreeMap<(Class, &str), BTreeSet<&str>> = BTreeMap::new();
    for r in records.iter().filter(|r| r.object_kind != "file") {
        if r.class <= Class::Placement && sheet_nets(r).is_none() {
            kinds
                .entry((r.class, &r.object_kind))
                .or_default()
                .insert(&r.object);
        }
    }
    let mut words = Vec::new();
    for ((class, kind), objects) in kinds {
        let what = if class == Class::Placement {
            " moved"
        } else {
            ""
        };
        words.push(format!("{}{what}", count(objects.len(), kind)));
    }
    for (root, nets) in records.iter().filter_map(|r| sheet_nets(r)) {
        words.push(format!("{} of {}", count(nets.len(), "net"), line(root)));
    }
    if let Some(r) = records
        .iter()
        .find(|r| r.object_kind == "file" && r.kind == Kind::Modify)
    {
        words.push(match r.field.as_deref() {
            Some("formatting") => "no design change".into(),
            Some("unexplained") => "changed in an unknown way".into(),
            Some("unreadable") => "cannot be read as a design".into(),
            _ => return String::new(),
        });
    } else if words.is_empty() && records.iter().any(|r| r.object_kind != "file") {
        let cosmetic = records.iter().any(|r| r.class == Class::Cosmetic);
        words.push(
            if records
                .iter()
                .any(|r| r.field.as_deref() == Some(UNCHANGED))
                && !cosmetic
            {
                UNCHANGED
            } else if cosmetic {
                "only cosmetic"
            } else {
                "only metadata"
            }
            .into(),
        );
    }
    words.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_numbers() {
        assert_eq!(
            [1_270_000, -500_000, 0, 1, 100_000_000].map(mm),
            ["1.27", "-0.5", "0", "0.000001", "100"]
        );
        assert_eq!(decimal(90_000, 3), "90");
    }

    #[test]
    fn json_and_text_agree_on_units() {
        let cases = [
            (Field::Length(1_500_000), json!({ "mm": 1.5 }), "1.5 mm"),
            (Field::Angle(90_500), json!({ "deg": 90.5 }), "90.5°"),
            (Field::Area(2_250_000), json!({ "mm2": 2.25 }), "2.25 mm²"),
            (
                Field::Volume(3_000_001),
                json!({ "mm3": 3.000001 }),
                "3.000001 mm³",
            ),
        ];
        for (field, json, text) in cases {
            assert_eq!(json_field(&field), json);
            assert_eq!(value(&field, true), text);
        }
        assert_eq!(
            change(1_000_000_000, 1_500_000_000, "mm³"),
            "1000 → 1500 mm³ (+500)"
        );
        assert_eq!(
            change(1_000_000, 1_000_001, "mm³"),
            "1 → 1.000001 mm³ (+0.000001)"
        );
    }

    #[test]
    fn compact_values_stay_one_word_each() {
        let r = Record::new(Kind::Modify, Class::Functional, "f", "id", "symbol", "R1").with(
            "MPN \n",
            Some(Field::Text("a \"b\"".into())),
            Some(Field::Text(String::new())),
        );
        assert_eq!(compact_record(&r), r#"~ R1 "MPN \n" "a \"b\"" > """#);
    }
}
