//! `log --item`, `log --net` and `blame`: the history of one object.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::path::PathBuf;

use antara_core::change::{Class, Field, Kind, Record};
use antara_core::driver::Source;
use antara_core::history::{self, Blame, Trace};
use antara_core::object::Commit;
use antara_core::{Error, Hash, Repo, Result, is_under};
use clap::Args;
use serde_json::{Value, json};

use crate::commands::title;
use crate::design::{Paths, drivers, is_made, nets_made, schematic_roots};
use crate::render::{self, Format, Output, compact_record, label, sentence, word};
use crate::text::{line, time};

pub fn day(commit: &Commit) -> String {
    time(commit.time)
        .split(' ')
        .next()
        .unwrap_or_default()
        .to_owned()
}

/// The part of an author before the address.
pub fn name(commit: &Commit) -> String {
    line(commit.author.split(" <").next().unwrap_or_default())
}

pub fn json_commit(hash: &Hash, commit: &Commit) -> Value {
    json!({
        "commit": hash.to_string(),
        "author": commit.author,
        "time": commit.time,
        "title": title(commit),
    })
}

/// Which commits and changes to show.
pub struct Limits {
    /// Only files at or below this path.
    pub path: Option<String>,
    /// Number of commits.
    pub max: usize,
    /// Cosmetic and metadata changes too.
    pub all: bool,
}

/// `antara log --item` and `antara log --net`
pub fn log(
    repo: &Repo,
    rev: &str,
    limits: &Limits,
    mut trace: Trace,
    output: &Output,
) -> Result<String> {
    let start = repo.resolve(rev)?;
    let snapshot = repo.snapshot_commit(Some(&start))?;
    let source = Source::new(repo, &snapshot);
    let within = |path: &str| limits.path.as_ref().is_none_or(|p| is_under(path, p));
    // Roots of designs of which only lower sheets were asked for. They list
    // the nets of those sheets.
    let mut roots = BTreeSet::new();
    if limits.path.is_some() {
        let designs = schematic_roots(repo, &snapshot)?.into_iter();
        let above =
            designs.filter(|(root, sheets)| !within(root) && sheets.iter().any(|s| within(s)));
        roots.extend(above.map(|(root, _)| root));
    }
    for path in source.paths() {
        let (own, root) = (within(path), roots.contains(path));
        for driver in drivers()
            .iter()
            .filter(|d| (own || root) && d.handles(path))
        {
            for object in driver.objects(&source, path)? {
                if own || object.kind == "net" {
                    trace.seed(path, &object);
                }
            }
        }
    }
    let mut found: Vec<(Hash, Commit, Vec<Record>)> = Vec::new();
    for (hash, commit) in repo.log(&start)? {
        if found.len() == limits.max {
            break;
        }
        let mut records = history::records(repo, &drivers(), &hash)?;
        let asked = |r: &Record| within(&r.file);
        let nets = nets_made(&records, &asked);
        roots.extend(nets.iter().map(|(root, _)| root.clone()));
        // Parts of sheets that came or went here, and with them their nets.
        let whole: BTreeSet<&str> = records
            .iter()
            .filter(|r| r.object_kind == "file" && matches!(r.kind, Kind::Add | Kind::Delete))
            .map(|r| r.file.as_str())
            .collect();
        let parts: BTreeSet<String> = records
            .iter()
            .filter(|r| asked(r) && r.object_kind == "symbol" && whole.contains(r.file.as_str()))
            .map(|r| r.object.clone())
            .collect();
        // Follow a net through what other sheets did to it, but do not show that.
        records.retain(|r| asked(r) || (r.object_kind == "net" && roots.contains(&r.file)));
        let mut picked = trace.step(&records);
        picked.retain(|r| {
            let came = r.object_kind == "net" && r.about.iter().any(|id| parts.contains(id));
            (asked(r) || is_made(r, &nets) || came) && (limits.all || r.class <= Class::Placement)
        });
        if !picked.is_empty() {
            found.push((hash, commit, picked));
        }
    }
    if output.format() == Format::Json {
        let entry = |(hash, commit, records): &(Hash, Commit, Vec<Record>)| {
            let mut entry = json_commit(hash, commit);
            entry["records"] = records.iter().map(render::json_record).collect();
            entry
        };
        return Ok(render::json(
            json!({ "commits": found.iter().map(entry).collect::<Vec<_>>() }),
        ));
    }
    let compact = output.format() == Format::Compact;
    let mut lines = Vec::new();
    if compact {
        lines.push(format!("log commits={} units=mm,deg", found.len()));
    }
    for (hash, commit, records) in &found {
        let (short, day, name) = (hash.short(), day(commit), name(commit));
        let mut files: BTreeMap<&str, Vec<&Record>> = BTreeMap::new();
        for record in records {
            files.entry(&record.file).or_default().push(record);
        }
        if compact {
            // One line per commit, however much it changed.
            let change = |(file, records): (&&str, &Vec<&Record>)| {
                let all: Vec<String> = records.iter().map(|r| compact_record(r)).collect();
                format!("@ {} {}", line(file), all.join("; "))
            };
            let changes: Vec<String> = files.iter().map(change).collect();
            lines.push(format!(
                "{short} {day} {} {}",
                word(&name),
                changes.join(" ")
            ));
            continue;
        }
        lines.push(format!("{short} {day} {name}  {}", title(commit)));
        for (file, records) in files {
            lines.push(format!("  {}", line(file)));
            for record in records {
                lines.push(format!("    {}  {}", label(record), sentence(record)));
            }
        }
    }
    if compact {
        return Ok(output.limit(lines, 1));
    }
    if lines.is_empty() {
        return Err(Error::NotFound("no commit changed that".into()));
    }
    Ok(lines.join("\n") + "\n")
}

/// Options of `antara blame`.
#[derive(Args)]
pub struct BlameArgs {
    /// Design file that holds the object
    path: PathBuf,
    /// Object, such as R12
    #[arg(long, value_name = "NAME", required_unless_present = "net")]
    item: Option<String>,
    /// Net; shows who connected each pin
    #[arg(long, value_name = "NAME", conflicts_with = "item")]
    net: Option<String>,
    /// Start from this revision
    #[arg(long, default_value = "HEAD")]
    rev: String,
    /// Show cosmetic and metadata fields too
    #[arg(long)]
    all: bool,
    #[command(flatten)]
    output: Output,
}

/// `antara blame`
pub fn blame(repo: &Repo, args: &BlameArgs, paths: Paths) -> Result<String> {
    let path = paths(std::slice::from_ref(&args.path))?.remove(0);
    let start = repo.resolve(&args.rev)?;
    let snapshot = repo.snapshot_commit(Some(&start))?;
    let source = Source::new(repo, &snapshot);
    if !source.has(&path) {
        return Err(Error::NotFound(format!("{path:?} is not in {}", args.rev)));
    }
    let drivers = drivers();
    let driver = drivers.iter().find(|d| d.handles(&path));
    let driver = driver
        .ok_or_else(|| Error::Invalid(format!("Antara does not know what is inside {path:?}")))?;
    let wanted = args
        .item
        .as_ref()
        .or(args.net.as_ref())
        .map_or("", String::as_str);
    let mut objects = driver.objects(&source, &path)?;
    objects.retain(|o| {
        (o.kind == "net") == args.net.is_some()
            && (o.name == wanted
                || (o.kind == "net" && o.name.strip_prefix('/') == Some(wanted))
                || o.id == wanted
                || o.name.split(", ").any(|n| n == wanted))
    });
    if objects.is_empty() {
        return Err(Error::NotFound(format!(
            "nothing in {path:?} is called {wanted:?}"
        )));
    }

    let history = repo.log(&start)?;
    let commits: BTreeMap<Hash, &Commit> = history.iter().map(|(h, c)| (*h, c)).collect();
    let mut out = String::new();
    let mut json_objects = Vec::new();
    let mut lines = Vec::new();
    for object in &objects {
        let mut blames = history::blame(repo, &drivers, &history, &path, object)?;
        blames.retain(|b| {
            args.all || (b.class <= Class::Placement && !matches!(b.value, Field::Digest(_)))
        });
        match args.output.format() {
            Format::Json => {
                let field = |b: &Blame| {
                    let mut entry = json_commit(&b.commit, commits[&b.commit]);
                    entry["field"] = json!(b.field);
                    entry["value"] = render::json_field(&b.value);
                    entry
                };
                json_objects.push(json!({
                    "object": object.id,
                    "object_kind": object.kind,
                    "name": object.name,
                    "fields": blames.iter().map(field).collect::<Vec<_>>(),
                }));
            }
            Format::Compact => {
                lines.push(format!(
                    "{} {}",
                    object.kind.replace(' ', "-"),
                    word(&object.name)
                ));
                for b in &blames {
                    let commit = commits[&b.commit];
                    let value = word(&render::value(&b.value, false));
                    let (short, day) = (b.commit.short(), day(commit));
                    let (field, name) = (word(&b.field), word(&name(commit)));
                    lines.push(format!("{field} {value} {short} {day} {name}"));
                }
            }
            Format::Human => {
                if !out.is_empty() {
                    out.push('\n');
                }
                let _ = writeln!(out, "{} {}", object.kind, line(&object.name));
                let width =
                    |f: &dyn Fn(&Blame) -> usize| blames.iter().map(f).max().unwrap_or(0).min(36);
                let shown = |b: &Blame| render::value(&b.value, true);
                let fields = width(&|b| b.field.chars().count());
                let values = width(&|b| shown(b).chars().count());
                for b in &blames {
                    let commit = commits[&b.commit];
                    let _ = writeln!(
                        out,
                        "  {:fields$}  {:values$}  {} {} {}  {}",
                        line(&b.field),
                        shown(b),
                        b.commit.short(),
                        day(commit),
                        name(commit),
                        title(commit)
                    );
                }
            }
        }
    }
    Ok(match args.output.format() {
        Format::Json => render::json(json!({ "file": path, "objects": json_objects })),
        Format::Compact => args.output.limit(lines, 0),
        Format::Human => out,
    })
}
