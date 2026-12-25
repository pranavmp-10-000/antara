//! `diff --raw`: bytes and lines, without design knowledge.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::time::Duration;

use antara_core::repo::{Change, Snapshot, changes};
use antara_core::{Hash, Repo, Result, is_under};
use similar::TextDiff;

use crate::text::{clean, line, size};

/// Largest file that is compared line by line.
const MAX_TEXT: usize = 64 * 1024 * 1024;

/// Whether `path` is one of `files` or inside one; no files means all.
pub fn selected(path: &str, files: &[String]) -> bool {
    files.is_empty() || files.iter().any(|f| is_under(path, f))
}

/// Writes a unified diff of text files and a summary of binary ones.
pub fn diff(
    repo: &Repo,
    old: &Snapshot,
    new: &Snapshot,
    files: &[String],
    out: &mut String,
) -> Result<()> {
    for (path, change) in changes(&old.files, &new.files) {
        if !selected(&path, files) {
            continue;
        }
        let before = repo.read(old, &path)?.unwrap_or_default();
        let after = repo.read(new, &path)?.unwrap_or_default();
        let mode = |side: &Snapshot| side.files.get(&path).map(|f| f.mode);
        let modes = change == Change::Modified && mode(old) != mode(new);
        let path = line(&path);
        if modes && before != after {
            let _ = writeln!(out, "{path}: mode changed");
        }
        if before == after {
            let what = match change {
                Change::Added => "added, empty",
                Change::Deleted => "deleted, was empty",
                Change::Modified => "mode changed",
            };
            let _ = writeln!(out, "{path}: {what}");
            continue;
        }
        let (Some(a), Some(b)) = (text(&before), text(&after)) else {
            let _ = writeln!(out, "{path}: {}", binary(&before, &after, change));
            continue;
        };
        let name = |prefix, absent| match change == absent {
            true => "/dev/null".to_owned(),
            false => format!("{prefix}/{path}"),
        };
        // Past the time limit the result is still correct, only longer.
        let lines = TextDiff::configure()
            .timeout(Duration::from_secs(5))
            .diff_lines(a, b);
        let (a, b) = (name("a", Change::Added), name("b", Change::Deleted));
        out.push_str(&clean(&lines.unified_diff().header(&a, &b).to_string()));
    }
    Ok(())
}

fn text(content: &[u8]) -> Option<&str> {
    let ok = content.len() <= MAX_TEXT && !content.contains(&0);
    ok.then(|| std::str::from_utf8(content).ok()).flatten()
}

fn binary(old: &[u8], new: &[u8], change: Change) -> String {
    match change {
        Change::Added => return format!("binary, {} added", size(new.len() as u64)),
        Change::Deleted => return format!("binary, {} deleted", size(old.len() as u64)),
        Change::Modified => {}
    }
    let had: BTreeSet<Hash> = pieces(old).into_keys().collect();
    let stored = pieces(new);
    let kept: usize = stored
        .iter()
        .filter(|(h, _)| had.contains(h))
        .map(|(_, n)| n)
        .sum();
    let (from, to) = (size(old.len() as u64), size(new.len() as u64));
    // Not of the file: the members of an archive count unpacked.
    let share = 100 * kept / stored.values().sum::<usize>().max(1);
    format!("binary, {from} to {to}, {share}% of the new content unchanged")
}

/// Bytes covered by each distinct chunk of a file.
fn pieces(content: &[u8]) -> BTreeMap<Hash, usize> {
    let mut out = BTreeMap::new();
    for (hash, len) in antara_core::store::chunks(content) {
        *out.entry(hash).or_default() += len;
    }
    out
}
