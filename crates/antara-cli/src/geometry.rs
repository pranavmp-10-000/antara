//! `diff --geometry`: what `solidcraft-cli` measures on both versions.

use std::ffi::OsString;
use std::path::Path;
use std::process::Command;

use antara_core::change::{Class, Field, Kind, Record};
use antara_core::driver::{Driver, Source};
use antara_core::repo::{Change, Snapshot};
use antara_core::{Error, REPO_DIR, Repo, Result, is_under};
use antara_solidcraft::SolidCraft;
use antara_solidcraft::geometry::{Report, compare};
use antara_step::Step;

/// Field that says that the geometry is the same.
pub const SAME: &str = "same geometry";

fn cli() -> OsString {
    std::env::var_os("ANTARA_SOLIDCRAFT_CLI").unwrap_or_else(|| "solidcraft-cli".into())
}

fn run(args: &[&std::ffi::OsStr]) -> Result<std::process::Output> {
    let program = cli();
    Command::new(&program).args(args).output().map_err(|e| {
        let program = program.to_string_lossy();
        Error::NotFound(format!(
            "cannot run {program}: {e}\n--geometry needs SolidCraft; if solidcraft-cli is not on \
             PATH, set ANTARA_SOLIDCRAFT_CLI to it"
        ))
    })
}

/// Evaluates one version of a design. The inner error says why this design
/// cannot be compared.
fn evaluate(
    source: &Source,
    path: &str,
    cache: &str,
    work: &Path,
) -> Result<std::result::Result<Report, String>> {
    if let Some(report) = source.cached(cache, path).and_then(|b| Report::read(&b)) {
        return Ok(Ok(report));
    }
    let content = source.read(path)?.unwrap_or_default();
    let extension = path.rsplit('.').next().unwrap_or("sc").to_ascii_lowercase();
    let file = work.join(format!("design.{extension}"));
    std::fs::write(&file, content).map_err(Error::io(&file))?;
    // Features that fail are part of the result.
    let out = run(&["eval".as_ref(), file.as_ref(), "--allow-errors".as_ref()])?;
    let mut json = out.stdout;
    if Step.handles(path) {
        // Bodies of parts that are used twice are named after the file.
        let text = String::from_utf8_lossy(&json);
        json = text.replace("(design:1/", "(").into_bytes();
    }
    let report = Report::read(&json).filter(|_| out.status.success());
    if report.is_some() {
        source.cache(cache, path, &json);
    }
    Ok(report.ok_or_else(|| {
        let said = String::from_utf8_lossy(&out.stderr);
        let said = said.lines().find(|l| !l.trim().is_empty());
        said.unwrap_or("solidcraft-cli could not measure every body")
            .to_owned()
    }))
}

/// Compares the geometry of every design that is in both snapshots and
/// changed.
pub fn records(
    repo: &Repo,
    old: &Snapshot,
    new: &Snapshot,
    files: &[String],
) -> Result<Vec<Record>> {
    let designs: Vec<String> = repo
        .changes(old, new)
        .into_iter()
        .filter(|(path, change)| {
            let known = SolidCraft.handles(path) || Step.handles(path);
            *change == Change::Modified && known
        })
        .map(|(path, _)| path)
        .filter(|path| files.is_empty() || files.iter().any(|f| is_under(path, f)))
        .collect();
    if designs.is_empty() {
        return Ok(vec![]);
    }
    // Another version may measure something else.
    let version = run(&["--version".as_ref()])?.stdout;
    let version = String::from_utf8_lossy(&version);
    let plain = |c: char| {
        if c.is_ascii_alphanumeric() || c == '.' {
            c
        } else {
            '-'
        }
    };
    let cache = format!(
        "geometry-{}",
        version.trim().chars().map(plain).collect::<String>()
    );
    let work = repo
        .root()
        .join(REPO_DIR)
        .join(format!("geometry-{}", std::process::id()));
    std::fs::create_dir_all(&work).map_err(Error::io(&work))?;
    let result = compare_all(repo, old, new, &designs, &cache, &work);
    let _ = std::fs::remove_dir_all(&work);
    result
}

fn compare_all(
    repo: &Repo,
    old: &Snapshot,
    new: &Snapshot,
    designs: &[String],
    cache: &str,
    work: &Path,
) -> Result<Vec<Record>> {
    let mut out = Vec::new();
    for path in designs {
        let (a, b) = (Source::new(repo, old), Source::new(repo, new));
        // A STEP file has nothing that tells how its bodies were renamed.
        let is_design = SolidCraft.handles(path);
        let renamed = match is_design {
            true => SolidCraft::renamed_bodies(&a, &b, path)?,
            false => Default::default(),
        };
        let partial = is_design
            && (SolidCraft::leaves_out_bodies(&a, path)?
                || SolidCraft::leaves_out_bodies(&b, path)?);
        let old = evaluate(&Source::new(repo, old), path, cache, work)?;
        let new = evaluate(&Source::new(repo, new), path, cache, work)?;
        let file = |class| Record::new(Kind::Derived, class, path, "geometry", "geometry", path);
        match (old, new) {
            (Ok(mut old), Ok(new)) => {
                old.rename_bodies(&renamed);
                let mut found = compare(path, &old, &new);
                if !is_design {
                    // A STEP file names no material, so this is only a guess.
                    found.retain(|r| r.field.as_deref() != Some("mass"));
                }
                let failed = old.failed().or(new.failed()).filter(|_| found.is_empty());
                let why = match failed {
                    Some(name) => Some(format!("{name} fails, so bodies can be missing")),
                    None if partial => Some("the file leaves out bodies of linked designs".into()),
                    None => None,
                };
                if let Some(why) = why {
                    let why = Field::Text(why);
                    out.push(file(Class::Functional).with("not compared", None, Some(why)));
                } else if found.is_empty() {
                    out.push(file(Class::Metadata).with(SAME, None, None));
                }
                out.extend(found);
            }
            (a, b) => {
                let why = [a.err(), b.err()]
                    .into_iter()
                    .flatten()
                    .next()
                    .unwrap_or_default();
                let why = Field::Text(why);
                out.push(file(Class::Functional).with("not compared", None, Some(why)));
            }
        }
    }
    Ok(out)
}
