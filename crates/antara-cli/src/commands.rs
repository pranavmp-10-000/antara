//! What each command does.

use std::collections::BTreeSet;
use std::fmt::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::SystemTime;

use antara_core::object::Commit;
use antara_core::refs::Head;
use antara_core::repo::Change;
use antara_core::{Error, Hash, Repo, Result, is_under};

use crate::text::{clean, line, size, time};
use crate::{Cli, Command};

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
        return Ok((
            format!("{what} an Antara repository in {}\n", path.display()),
            code,
        ));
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
            if repo.store.pack_count()? > MANY_PACKS {
                out.push_str("Tip: run `antara gc` to save space and time\n");
            }
        }
        Command::Log {
            path,
            rev,
            max_count,
        } => {
            let path = path.map(|p| repo.relative(&cwd, &p)).transpose()?;
            let max = max_count.unwrap_or(usize::MAX);
            log(&repo, &rev, path.as_deref(), max, &mut out)?;
        }
        Command::Show { rev } => {
            let hash = repo.resolve(&rev)?;
            let commit = repo.store.commit(&hash)?;
            describe(&hash, &commit, &mut out);
            out.push('\n');
            for (path, change) in repo.commit_changes(&commit)? {
                let _ = writeln!(out, "{} {}", letter(change), line(&path));
            }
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
        Command::Diff {
            old,
            new,
            raw: _,
            staged,
            files,
        } => {
            let files = paths(&files)?;
            let old = match old {
                Some(rev) => Some(repo.resolve(&rev)?),
                None => repo.head_commit()?,
            };
            let old = repo.snapshot_commit(old.as_ref())?;
            let new = match new {
                Some(rev) => repo.snapshot_commit(Some(&repo.resolve(&rev)?))?,
                None if staged => repo.snapshot_index()?,
                None => repo.snapshot_working()?,
            };
            for file in &files {
                let mut all = old.files.keys().chain(new.files.keys());
                if !all.any(|p| is_under(p, file)) {
                    return Err(Error::NotFound(format!("no tracked file matches {file:?}")));
                }
            }
            crate::raw::diff(&repo, &old, &new, &files, &mut out)?;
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

fn head_name(repo: &Repo) -> Result<String> {
    Ok(match repo.refs.head()? {
        Head::Branch(name) => name,
        Head::Detached(hash) => format!("detached {}", hash.short()),
    })
}

fn title(commit: &Commit) -> String {
    line(
        commit
            .message
            .trim_start()
            .lines()
            .next()
            .unwrap_or_default(),
    )
}

fn letter(change: Change) -> char {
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

fn log(repo: &Repo, rev: &str, path: Option<&str>, max: usize, out: &mut String) -> Result<()> {
    let mut shown = 0;
    for (hash, commit) in repo.log(&repo.resolve(rev)?)? {
        if shown == max {
            break;
        }
        if let Some(path) = path
            && !repo.commit_touches(&commit, path)?
        {
            continue;
        }
        if shown > 0 {
            out.push('\n');
        }
        describe(&hash, &commit, out);
        shown += 1;
    }
    if let (0, Some(path)) = (shown, path) {
        let hint = "to start from a branch or commit, use --rev";
        return Err(Error::NotFound(format!(
            "no commit changed {path:?} ({hint})"
        )));
    }
    Ok(())
}

fn status(repo: &Repo, out: &mut String) -> Result<()> {
    let status = repo.status()?;
    let index = repo.index()?;
    let _ = writeln!(out, "On {}", head_name(repo)?);
    if repo.head_commit()?.is_none() {
        out.push_str("No commits yet\n");
    }
    for (title, list) in [
        ("Staged:", &status.staged),
        ("Not staged:", &status.unstaged),
    ] {
        if !list.is_empty() {
            let _ = writeln!(out, "\n{title}");
        }
        for (path, change) in list {
            let _ = writeln!(out, "  {} {}", letter(*change), line(path));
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
    if status.staged.is_empty() && status.unstaged.is_empty() && status.untracked.is_empty() {
        out.push_str("Nothing to commit\n");
    }
    Ok(())
}
