//! Commands that explain changes in terms of the design.

use std::collections::BTreeSet;
use std::fmt::Write;
use std::path::PathBuf;
use std::sync::LazyLock;

use antara_core::change::{Class, Kind, Record};
use antara_core::driver::{self, Driver, Source};
use antara_core::repo::Snapshot;
use antara_core::{Error, Repo, Result, is_under};
use antara_kicad::{KiCad, sheet_nets};
use antara_solidcraft::SolidCraft;
use antara_step::Step;
use clap::{Args, ValueEnum};
use serde_json::{Value, json};

use crate::commands::{head_name, letter, title};
use crate::render::{self, Format, Output};
use crate::text::line;

/// Keeps parsed files for as long as the command runs.
static KICAD: LazyLock<KiCad> = LazyLock::new(KiCad::default);

/// Every format that Antara understands.
pub fn drivers() -> [&'static dyn Driver; 3] {
    [&*KICAD, &SolidCraft, &Step]
}

/// Compares two snapshots with every driver.
pub fn compare(repo: &Repo, old: &Snapshot, new: &Snapshot) -> Result<Vec<Record>> {
    driver::compare(repo, &drivers(), old, new)
}

/// The two states to compare.
#[derive(Args)]
pub struct Range {
    /// Old revision [default: HEAD]
    old: Option<String>,
    /// New revision [default: the working copy]
    new: Option<String>,
    /// Compare with the staged files instead of the working copy
    #[arg(long, conflicts_with = "new")]
    staged: bool,
}

/// Options that narrow a diff.
#[derive(Args)]
pub struct Filter {
    /// Show cosmetic and metadata changes too
    #[arg(long)]
    all: bool,
    /// Only this file or directory
    #[arg(long = "file", value_name = "PATH")]
    files: Vec<PathBuf>,
    /// Only changes to this object, such as R12, and to its nets
    #[arg(long, value_name = "NAME")]
    item: Vec<String>,
    /// Only changes to this net
    #[arg(long, value_name = "NAME")]
    net: Vec<String>,
    /// Only changes of this class
    #[arg(long, value_enum)]
    class: Vec<ClassArg>,
}

/// A [`Class`] on the command line.
#[derive(Clone, Copy, ValueEnum)]
enum ClassArg {
    /// Changes what is built or how it works
    Functional,
    /// Moves something without changing its function
    Placement,
    /// Only shows in the drawing
    Cosmetic,
    /// Has no effect on the design
    Metadata,
}

/// Options of `antara diff`.
#[derive(Args)]
pub struct DiffArgs {
    #[command(flatten)]
    range: Range,
    #[command(flatten)]
    filter: Filter,
    /// Compare lines of text, and sizes of binary files
    #[arg(long, conflicts_with_all = ["stat", "item", "net", "class", "json", "agent"])]
    raw: bool,
    /// Draw before, after and overlay images with kicad-cli
    #[arg(long, conflicts_with_all = ["raw", "stat", "item", "net", "class", "json", "agent"])]
    visual: bool,
    /// Also compare the bodies of SolidCraft and STEP files, measured by solidcraft-cli
    #[arg(long, conflicts_with_all = ["raw", "visual"])]
    geometry: bool,
    /// Directory for the images [default: .antara/visual]
    #[arg(long, value_name = "DIR", requires = "visual")]
    out: Option<PathBuf>,
    /// Only count the changes in each file
    #[arg(long, visible_alias = "summary")]
    stat: bool,
    #[command(flatten)]
    output: Output,
}

/// Turns typed paths into paths from the root.
pub type Paths<'a> = &'a dyn Fn(&[PathBuf]) -> Result<Vec<String>>;

impl Range {
    /// The two snapshots and what to call them.
    fn load(&self, repo: &Repo) -> Result<(Snapshot, Snapshot, String)> {
        let old = match &self.old {
            Some(rev) => Some(repo.resolve(rev)?),
            None => repo.head_commit()?,
        };
        let from = old.map_or("nothing".into(), |h| h.short());
        let old = repo.snapshot_commit(old.as_ref())?;
        let (new, to) = match &self.new {
            Some(rev) => {
                let hash = repo.resolve(rev)?;
                (repo.snapshot_commit(Some(&hash))?, hash.short())
            }
            None if self.staged => (repo.snapshot_index()?, "staged".into()),
            None => (repo.snapshot_working()?, "work".into()),
        };
        Ok((old, new, format!("{from}..{to}")))
    }
}

/// Whether a record is about an object that the user calls `name`.
pub fn is_about(r: &Record, name: &str) -> bool {
    r.name == name
        || r.old_name.as_deref() == Some(name)
        || r.object == name
        || r.name.split(", ").any(|part| part == name)
        || r.about.iter().any(|a| a == name)
}

/// Whether a record is about the net `name`.
pub fn is_net(r: &Record, name: &str) -> bool {
    // A net of the root sheet is called `/SDA`, but people say `SDA`.
    let same = |net: &str| net == name || net.strip_prefix('/') == Some(name);
    matches!(r.object_kind.as_str(), "net" | "routing")
        && (same(&r.name) || r.old_name.as_deref().is_some_and(same))
}

/// Root file and name of each net that the edits of some sheets changed.
pub type Nets = BTreeSet<(String, String)>;

/// The nets that the files which `asked` accepts changed. They are listed
/// under the root of their design.
pub fn nets_made(records: &[Record], asked: &dyn Fn(&Record) -> bool) -> Nets {
    let made = records.iter().filter(|r| asked(r)).filter_map(sheet_nets);
    let mut nets: Nets = made
        .flat_map(|(root, nets)| nets.iter().map(|n| (root.to_owned(), n.clone())))
        .collect();
    // A sheet that came or went has no such record, but its parts are known.
    let whole: BTreeSet<&str> = records
        .iter()
        .filter(|r| r.object_kind == "file" && matches!(r.kind, Kind::Add | Kind::Delete))
        .map(|r| r.file.as_str())
        .collect();
    let parts: BTreeSet<&str> = records
        .iter()
        .filter(|r| asked(r) && r.object_kind == "symbol" && whole.contains(r.file.as_str()))
        .map(|r| r.object.as_str())
        .collect();
    let came = records.iter().filter(|r| {
        // New automatic names are no change.
        r.object_kind == "net"
            && r.class == Class::Functional
            && r.about.iter().any(|id| parts.contains(id.as_str()))
    });
    nets.extend(came.map(|r| (r.file.clone(), r.name.clone())));
    nets
}

/// Whether a record is about one of these nets.
pub fn is_made(r: &Record, nets: &Nets) -> bool {
    r.object_kind == "net" && nets.contains(&(r.file.clone(), r.name.clone()))
}

impl Filter {
    /// Removes records that were not asked for. Net changes are listed under
    /// the root of a design, but also belong to the sheets that made them.
    fn apply(&self, records: &mut Vec<Record>, files: &[String]) {
        let asked = |r: &Record| files.is_empty() || files.iter().any(|f| is_under(&r.file, f));
        let nets = nets_made(records, &asked);
        let made = |r: &Record| is_made(r, &nets);
        records.retain(|r| {
            (asked(r) || made(r))
                && ((self.item.is_empty() && self.net.is_empty())
                    || self.item.iter().any(|name| is_about(r, name))
                    || self.net.iter().any(|name| is_net(r, name)))
        });
    }

    /// The classes to show in full.
    fn shown(&self) -> BTreeSet<Class> {
        let class = |c: &ClassArg| match c {
            ClassArg::Functional => Class::Functional,
            ClassArg::Placement => Class::Placement,
            ClassArg::Cosmetic => Class::Cosmetic,
            ClassArg::Metadata => Class::Metadata,
        };
        if !self.class.is_empty() {
            self.class.iter().map(class).collect()
        } else if self.all || !self.item.is_empty() || !self.net.is_empty() {
            Class::ALL.into()
        } else {
            [Class::Functional, Class::Placement].into()
        }
    }
}

/// `antara diff`
pub fn diff(repo: &Repo, args: &DiffArgs, paths: Paths) -> Result<String> {
    let files = paths(&args.filter.files)?;
    let (old, new, title) = args.range.load(repo)?;
    for file in &files {
        if !old
            .files
            .keys()
            .chain(new.files.keys())
            .any(|p| is_under(p, file))
        {
            return Err(Error::NotFound(format!("no tracked file matches {file:?}")));
        }
    }
    if args.raw {
        let mut out = String::new();
        crate::raw::diff(repo, &old, &new, &files, &mut out)?;
        return Ok(out);
    }
    if args.visual {
        return crate::visual::diff(repo, &old, &new, &files, args.out.clone(), &title);
    }
    let mut records = compare(repo, &old, &new)?;
    if args.geometry {
        records.extend(crate::geometry::records(repo, &old, &new, &files)?);
    }
    args.filter.apply(&mut records, &files);
    let shown = args.filter.shown();
    Ok(match args.output.format() {
        Format::Json => {
            if !args.filter.class.is_empty() {
                records.retain(|r| shown.contains(&r.class));
            }
            let records: Vec<Value> = records.iter().map(render::json_record).collect();
            render::json(json!({ "range": title, "records": records }))
        }
        Format::Compact if args.stat => {
            let lines = render::compact(&records, &BTreeSet::new(), &format!("diff {title}"));
            let mut out = format!("{}\n", lines[0]);
            out.push_str(&render::stat(&records));
            out
        }
        Format::Compact => {
            if !args.filter.class.is_empty() {
                records.retain(|r| shown.contains(&r.class));
            }
            let lines = render::compact(&records, &shown, &format!("diff {title}"));
            args.output.limit(lines, 1)
        }
        Format::Human if args.stat => render::stat(&records),
        Format::Human => {
            if !args.filter.class.is_empty() {
                records.retain(|r| shown.contains(&r.class));
            }
            render::human(&records, &shown)
        }
    })
}

/// The changes of a commit, for `antara show`.
pub fn commit_records(repo: &Repo, rev: &str) -> Result<Vec<Record>> {
    let hash = repo.resolve(rev)?;
    antara_core::history::records(repo, &drivers(), &hash)
}

/// Root file of each schematic in a snapshot, with all its sheets.
pub fn schematic_roots(repo: &Repo, snapshot: &Snapshot) -> Result<Vec<(String, Vec<String>)>> {
    let all = KICAD.schematics(&Source::new(repo, snapshot))?;
    let sheets = |d: antara_kicad::netlist::Design| d.sheets.into_keys().collect();
    Ok(all
        .designs
        .into_iter()
        .map(|(root, design)| (root, sheets(design)))
        .collect())
}

/// The classes that are shown unless asked otherwise.
pub fn important() -> BTreeSet<Class> {
    [Class::Functional, Class::Placement].into()
}

/// Options of `antara bom diff`.
#[derive(Args)]
pub struct BomArgs {
    #[command(flatten)]
    range: Range,
    /// Only designs whose root schematic is this file or in this directory
    #[arg(long = "file", value_name = "PATH")]
    files: Vec<PathBuf>,
    #[command(flatten)]
    output: Output,
}

/// `antara bom diff`
pub fn bom(repo: &Repo, args: &BomArgs, paths: Paths) -> Result<String> {
    let files = paths(&args.files)?;
    let (old, new, title) = args.range.load(repo)?;
    let accept = |root: &str| files.is_empty() || files.iter().any(|f| is_under(root, f));
    let bom = antara_kicad::bom(&Source::new(repo, &old), &Source::new(repo, &new), &accept)?;
    if !bom.any && !files.is_empty() {
        let files = files.join(", ");
        return Err(Error::NotFound(format!(
            "{files:?} is not the root schematic of a design"
        )));
    }
    let shown: BTreeSet<Class> = Class::ALL.into();
    let mut out = match args.output.format() {
        Format::Json => {
            let quantity = |(value, footprint, before, after): &(String, String, usize, usize)| json!({ "value": value, "footprint": footprint, "old": before, "new": after });
            return Ok(render::json(json!({
                "range": title,
                "records": bom.records.iter().map(render::json_record).collect::<Vec<_>>(),
                "quantities": bom.quantities.iter().map(quantity).collect::<Vec<_>>(),
                "unreadable": bom.failed.iter().map(|f| &f.0).collect::<Vec<_>>(),
            })));
        }
        Format::Compact => {
            let mut lines = render::compact(&bom.records, &shown, &format!("bom {title}"));
            for (value, footprint, before, after) in &bom.quantities {
                lines.push(format!(
                    "qty {} {before} > {after}",
                    line(&format!("{value} {footprint}"))
                ));
            }
            args.output.limit(lines, 1)
        }
        Format::Human => {
            let mut out = render::human(&bom.records, &shown);
            if !bom.quantities.is_empty() {
                out.push_str("\nQuantities\n");
            }
            for (value, footprint, before, after) in &bom.quantities {
                let _ = writeln!(
                    out,
                    "  {before:>4} → {after:<4} {}",
                    line(&format!("{value}  {footprint}"))
                );
            }
            out
        }
    };
    for (path, why) in &bom.failed {
        let _ = writeln!(
            out,
            "warning: {} is missing from this list: {why}",
            line(path)
        );
    }
    Ok(out)
}

/// A few words about each changed file, for `antara status`. The second list
/// holds changes to files that did not change themselves, such as the nets of
/// a design of which only a lower sheet was edited.
pub fn summaries(records: &[Record], paths: &[String]) -> (Vec<String>, Vec<(String, String)>) {
    let of = |path: &str| {
        let own: Vec<&Record> = records.iter().filter(|r| r.file == path).collect();
        render::summary(&own)
    };
    let own = paths.iter().map(|p| of(p)).collect();
    let files: BTreeSet<&String> = records.iter().map(|r| &r.file).collect();
    let others = files.into_iter().filter(|f| !paths.contains(f));
    (
        own,
        others
            .map(|f| (f.clone(), of(f)))
            .filter(|(_, s)| !s.is_empty())
            .collect(),
    )
}

/// `antara context`. A file marked `=` did not change itself; its design did.
pub fn context(repo: &Repo, output: &Output) -> Result<String> {
    let status = repo.status()?;
    let head = repo.head_commit()?;
    let last = head.map(|h| repo.store.commit(&h)).transpose()?;
    let branch = head_name(repo)?;
    let records = compare(
        repo,
        &repo.snapshot_commit(head.as_ref())?,
        &repo.snapshot_working()?,
    )?;
    let count = |file: &str, class| {
        records
            .iter()
            .filter(|r| r.file == file && r.class == class)
            .count()
    };
    let mut files: Vec<(String, char)> = Vec::new();
    for (path, change) in status.staged.iter().chain(&status.unstaged) {
        if !files.iter().any(|(p, _)| p == path) {
            files.push((path.clone(), letter(*change)));
        }
    }
    files.sort();
    // Files that did not change, but whose design did because of others.
    let changed: BTreeSet<&String> = files.iter().map(|(p, _)| p).collect();
    let others: BTreeSet<&String> = records
        .iter()
        .map(|r| &r.file)
        .filter(|f| !changed.contains(f))
        .collect();
    let others: Vec<_> = others.into_iter().map(|f| (f.clone(), '=')).collect();
    files.extend(others);
    let locks = repo.locks()?;
    if output.format() == Format::Json {
        let file = |(path, change): &(String, char)| {
            let counts: serde_json::Map<String, Value> = Class::ALL
                .iter()
                .map(|c| (c.name().into(), json!(count(path, *c))))
                .collect();
            json!({ "path": path, "change": change.to_string(), "counts": counts })
        };
        return Ok(render::json(json!({
            "head": branch,
            "commit": head.map(|h| h.to_string()),
            "title": last.as_ref().map(title),
            "staged": status.staged.len(),
            "unstaged": status.unstaged.len(),
            "untracked": status.untracked.len(),
            "files": files.iter().map(file).collect::<Vec<_>>(),
            "locks": locks
                .iter()
                .map(|(path, lock)| json!({ "path": path, "owner": lock.owner, "time": lock.time }))
                .collect::<Vec<_>>(),
        })));
    }
    let mut lines = vec![match (&head, &last) {
        (Some(hash), Some(commit)) => format!("on {branch} {} {}", hash.short(), title(commit)),
        _ => format!("on {branch} no-commits"),
    }];
    lines.push(format!(
        "staged={} unstaged={} untracked={}",
        status.staged.len(),
        status.unstaged.len(),
        status.untracked.len()
    ));
    for (path, change) in &files {
        let mut text = format!("{change} {}", line(path));
        for class in Class::ALL {
            let n = count(path, class);
            if n > 0 {
                let _ = write!(text, " {}={n}", class.name());
            }
        }
        lines.push(text);
    }
    for (path, lock) in &locks {
        lines.push(format!(
            "lock {} {}",
            render::word(path),
            render::word(&lock.owner)
        ));
    }
    if files.is_empty() {
        lines.push("next: antara log -n 5".into());
    } else {
        lines.push("next: antara diff --agent [--file PATH | --item NAME]".into());
    }
    Ok(output.limit(lines, 2))
}
