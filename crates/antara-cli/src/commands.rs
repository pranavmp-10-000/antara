//! What each command does.

use std::collections::BTreeSet;
use std::fmt::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::SystemTime;

use antara_core::change::Class;
use antara_core::history::{self, Trace};
use antara_core::object::Commit;
use antara_core::refs::Head;
use antara_core::repo::Change;
use antara_core::{Error, Hash, Repo, Result};

use crate::render::{Format, Output};
use crate::text::{clean, line, size, time};
use crate::{Bom, Cli, Command, Index, design, render, trace};

/// Number of packs above which `commit` recommends `gc`.
const MANY_PACKS: usize = 100;

/// Runs a command and returns what to print and the exit code.
pub fn run(cli: Cli) -> Result<(String, ExitCode)> {
    let cwd = cli.dir.unwrap_or_else(|| ".".into());
    let mut out = String::new();
    let mut code = ExitCode::SUCCESS;
    if let Command::Init { path } = &cli.command {
        let path = cwd.join(path);
        std::fs::create_dir_all(&path).map_err(Error::io(&path))?;
        let what = if Repo::init(&path)? {
            "Created"
        } else {
            "Already have"
        };
        // The full path shows when this ran in the wrong directory.
        let path = path.canonicalize().map_err(Error::io(&path))?;
        let path = line(&path.display().to_string());
        return Ok((format!("{what} an Antara repository in {path}\n"), code));
    }
    let repo = Repo::discover(&cwd)?;
    let paths = |paths: &[PathBuf]| -> Result<Vec<String>> {
        paths.iter().map(|p| repo.relative(&cwd, p)).collect()
    };
    match cli.command {
        Command::Init { .. } => {}
        Command::Add { paths: p, force } => repo.add(&paths(&p)?, force)?,
        Command::Status => status(&repo, &mut out)?,
        Command::Commit { message, author } => {
            let author = author.unwrap_or_else(default_author);
            let hash = repo.commit(&author, now(), &message)?;
            let commit = repo.store.commit(&hash)?;
            let files = repo.commit_changes(&commit)?.len();
            let at = head_name(&repo)?;
            let title = title(&commit);
            let s = if files == 1 { "" } else { "s" };
            out = format!("[{at} {}] {title}\n{files} file{s} changed\n", hash.short());
            // The commit is done; what fails now can be computed later.
            if let Err(e) = history::records(&repo, &design::drivers(), &hash) {
                eprintln!(
                    "warning: could not index the commit: {}",
                    line(&e.to_string())
                );
            }
            if repo.store.pack_count()? > MANY_PACKS {
                out.push_str("Tip: run `antara gc` to save space and time\n");
            }
        }
        Command::Log {
            path,
            rev,
            max_count,
            item,
            net,
            all,
            output,
        } if item.is_some() || net.is_some() => {
            let path = path.map(|p| repo.relative(&cwd, &p)).transpose()?;
            let trace = match (&item, &net) {
                (_, Some(net)) => Trace::net(net),
                (item, _) => Trace::item(item.as_deref().unwrap_or_default()),
            };
            let max = max_count.unwrap_or(usize::MAX);
            let limits = trace::Limits { path, max, all };
            out = trace::log(&repo, &rev, &limits, trace, &output)?;
        }
        Command::Blame(args) => out = trace::blame(&repo, &args, &paths)?,
        Command::Index(Index::Rebuild) => {
            let commits = history::rebuild(&repo, &design::drivers())?;
            let s = if commits == 1 { "" } else { "s" };
            out = format!("Indexed {commits} commit{s}\n");
        }
        Command::Log {
            path,
            rev,
            max_count,
            output,
            ..
        } => {
            let path = path.map(|p| repo.relative(&cwd, &p)).transpose()?;
            let max = max_count.unwrap_or(usize::MAX);
            out = log(&repo, &rev, path.as_deref(), max, &output)?;
        }
        Command::Show { rev, all } => {
            let hash = repo.resolve(&rev)?;
            let commit = repo.store.commit(&hash)?;
            describe(&hash, &commit, &mut out);
            out.push('\n');
            for (path, change) in repo.commit_changes(&commit)? {
                let _ = writeln!(out, "{} {}", letter(change), line(&path));
            }
            let records = design::commit_records(&repo, &rev)?;
            let shown = if all {
                Class::ALL.into()
            } else {
                design::important()
            };
            let _ = write!(out, "\n{}", render::human(&records, &shown));
        }
        Command::Branch { name: None, .. } => {
            let head = repo.refs.head()?;
            for (name, hash) in repo.refs.branches()? {
                let mark = if head == Head::Branch(name.clone()) {
                    '*'
                } else {
                    ' '
                };
                let title = title(&repo.store.commit(&hash)?);
                let _ = writeln!(out, "{mark} {name} {} {title}", hash.short());
            }
        }
        Command::Branch {
            name: Some(name),
            start,
            delete,
            force_delete,
        } => {
            if delete || force_delete {
                let tip = repo.delete_branch(&name, force_delete)?;
                out = format!("Deleted branch {name} (was {})\n", tip.short());
            } else {
                repo.create_branch(&name, &repo.resolve(&start)?)?;
            }
        }
        Command::Switch {
            target,
            create,
            detach,
        } => {
            if create {
                repo.switch_new(&target)?;
            } else if detach {
                repo.switch(&Head::Detached(repo.resolve(&target)?))?;
            } else {
                repo.switch(&Head::Branch(target))?;
            }
            out = format!("Now on {}\n", head_name(&repo)?);
        }
        Command::Restore {
            paths: p,
            source,
            staged,
        } => {
            let source = source.map(|rev| repo.resolve(&rev)).transpose()?;
            if staged {
                repo.unstage(&paths(&p)?, source.as_ref())?;
            } else {
                repo.restore(&paths(&p)?, source.as_ref())?;
            }
        }
        Command::Diff(args) => out = design::diff(&repo, &args, &paths)?,
        Command::Bom(Bom::Diff(args)) => out = design::bom(&repo, &args, &paths)?,
        Command::Context(output) => out = design::context(&repo, &output)?,
        Command::Lock { paths: p, .. } if p.is_empty() => {
            for (path, lock) in repo.locks()? {
                let (owner, since) = (line(&lock.owner), time(lock.time));
                let _ = writeln!(out, "{}  {owner}, {since}", line(&path));
            }
            if out.is_empty() {
                out.push_str("Nothing is locked\n");
            }
        }
        Command::Lock { paths: p, author } => {
            let author = author.unwrap_or_else(default_author);
            repo.lock_files(&paths(&p)?, &author, now())?;
        }
        Command::Unlock {
            paths: p,
            force,
            author,
        } => {
            let author = author.unwrap_or_else(default_author);
            repo.unlock_files(&paths(&p)?, &author, force)?;
        }
        Command::Gc { prune } => {
            let gc = repo.gc(prune)?;
            let (kept, removed) = (gc.kept, gc.removed);
            let (before, after) = (size(gc.before), size(gc.after));
            out = format!("{kept} objects kept, {removed} deleted, {before} to {after}\n");
        }
        Command::Fsck => {
            let report = repo.fsck()?;
            for problem in &report.problems {
                let _ = writeln!(out, "problem: {}", line(problem));
            }
            let (all, loose) = (report.objects, report.unreachable);
            let _ = writeln!(out, "{all} objects verified, {loose} unreachable");
            if !report.problems.is_empty() {
                code = ExitCode::FAILURE;
            }
        }
    }
    Ok((out, code))
}

fn now() -> i64 {
    let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    since.map_or(0, |d| d.as_secs() as i64)
}

fn default_author() -> String {
    let user = std::env::var("USER").or_else(|_| std::env::var("USERNAME"));
    user.unwrap_or_else(|_| "unknown".into())
}

pub fn head_name(repo: &Repo) -> Result<String> {
    Ok(match repo.refs.head()? {
        Head::Branch(name) => name,
        Head::Detached(hash) => format!("detached {}", hash.short()),
    })
}

pub fn title(commit: &Commit) -> String {
    line(
        commit
            .message
            .trim_start()
            .lines()
            .next()
            .unwrap_or_default(),
    )
}

pub fn letter(change: Change) -> char {
    match change {
        Change::Added => 'A',
        Change::Modified => 'M',
        Change::Deleted => 'D',
    }
}

fn describe(hash: &Hash, commit: &Commit, out: &mut String) {
    let _ = writeln!(out, "commit {hash}");
    if commit.parents.len() > 1 {
        let parents: Vec<String> = commit.parents.iter().map(Hash::short).collect();
        let _ = writeln!(out, "merge  {}", parents.join(" "));
    }
    let _ = writeln!(
        out,
        "author {}\ndate   {}\n",
        line(&commit.author),
        time(commit.time)
    );
    for text in clean(commit.message.trim_end()).lines() {
        let _ = writeln!(out, "    {text}");
    }
}

fn log(repo: &Repo, rev: &str, path: Option<&str>, max: usize, output: &Output) -> Result<String> {
    let mut found = Vec::new();
    for (hash, commit) in repo.log(&repo.resolve(rev)?)? {
        if found.len() == max {
            break;
        }
        let touched = match path {
            Some(path) => repo.commit_touches(&commit, path)?,
            None => true,
        };
        if touched {
            found.push((hash, commit));
        }
    }
    if let (0, Some(path)) = (found.len(), path) {
        let hint = "to start from a branch or commit, use --rev";
        return Err(Error::NotFound(format!(
            "no commit changed {path:?} ({hint})"
        )));
    }
    Ok(match output.format() {
        Format::Human => {
            let mut out = String::new();
            for (n, (hash, commit)) in found.iter().enumerate() {
                if n > 0 {
                    out.push('\n');
                }
                describe(hash, commit, &mut out);
            }
            out
        }
        Format::Json => {
            let commits = found.iter().map(|(h, c)| trace::json_commit(h, c));
            render::json(serde_json::json!({ "commits": commits.collect::<Vec<_>>() }))
        }
        Format::Compact => {
            let mut lines = vec![format!("log commits={}", found.len())];
            lines.extend(found.iter().map(|(hash, commit)| {
                let (day, name) = (trace::day(commit), render::word(&trace::name(commit)));
                format!("{} {day} {name} {}", hash.short(), title(commit))
            }));
            output.limit(lines, 1)
        }
    })
}

fn status(repo: &Repo, out: &mut String) -> Result<()> {
    let status = repo.status()?;
    let index = repo.index()?;
    let _ = writeln!(out, "On {}", head_name(repo)?);
    if repo.head_commit()?.is_none() {
        out.push_str("No commits yet\n");
    }
    let staged = match status.staged.is_empty() {
        true => vec![],
        false => {
            let head = repo.snapshot_commit(repo.head_commit()?.as_ref())?;
            design::compare(repo, &head, &repo.snapshot_index()?)?
        }
    };
    let unstaged = match status.unstaged.is_empty() {
        true => vec![],
        false => design::compare(repo, &repo.snapshot_index()?, &repo.snapshot_working()?)?,
    };
    let lists = [
        ("Staged:", &status.staged, staged),
        ("Not staged:", &status.unstaged, unstaged),
    ];
    for (title, list, records) in lists {
        if !list.is_empty() {
            let _ = writeln!(out, "\n{title}");
        }
        let paths: Vec<String> = list.iter().map(|(p, _)| p.clone()).collect();
        let (words, others) = design::summaries(&records, &paths);
        for ((path, change), words) in list.iter().zip(words) {
            let words = if words.is_empty() {
                words
            } else {
                format!("  ({words})")
            };
            let _ = writeln!(out, "  {} {}{words}", letter(*change), line(path));
        }
        for (path, words) in others {
            let _ = writeln!(out, "    {} as a whole: {words}", line(&path));
        }
    }
    if !status.untracked.is_empty() {
        out.push_str("\nUntracked:\n");
        let tracked = |dir: &str| {
            let next = index.entries.range(dir.to_owned()..).next();
            next.is_some_and(|(p, _)| p.starts_with(dir))
        };
        // Show a directory without tracked files as one line.
        let shorten = |path: &String| {
            let dirs = path.match_indices('/').map(|(i, _)| &path[..=i]);
            dirs.into_iter()
                .find(|d| !tracked(d))
                .unwrap_or(path)
                .to_owned()
        };
        for path in status
            .untracked
            .iter()
            .map(shorten)
            .collect::<BTreeSet<_>>()
        {
            let _ = writeln!(out, "  {}", line(&path));
        }
    }
    let locks = repo.locks()?;
    if !locks.is_empty() {
        out.push_str("\nLocked:\n");
    }
    for (path, lock) in locks {
        let _ = writeln!(out, "  {}  by {}", line(&path), line(&lock.owner));
    }
    if status.staged.is_empty() && status.unstaged.is_empty() && status.untracked.is_empty() {
        out.push_str("Nothing to commit\n");
    }
    Ok(())
}
