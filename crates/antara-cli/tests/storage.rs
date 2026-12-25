//! Phase 2: chunks, packs, `gc`, the stat cache and `diff --raw`.

#![allow(clippy::unwrap_used)]

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use common::Sandbox;

fn noise(seed: u64, len: usize) -> Vec<u8> {
    let mut x = seed | 1;
    let next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        Some(x.to_le_bytes())
    };
    std::iter::from_fn(next).flatten().take(len).collect()
}

fn files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(files(&path))
        } else {
            out.push(path)
        }
    }
    out
}

fn store_size(s: &Sandbox) -> u64 {
    let dirs = ["objects", "packs"].map(|d| files(&s.path(".antara").join(d)));
    dirs.concat()
        .iter()
        .map(|p| p.metadata().unwrap().len())
        .sum()
}

fn packs(s: &Sandbox, extension: &str) -> Vec<PathBuf> {
    let mut all = files(&s.path(".antara/packs"));
    all.retain(|p| p.extension().unwrap() == extension);
    all
}

/// Makes a file look as if it was last written an hour ago.
fn age(path: &Path) {
    let file = std::fs::File::options().write(true).open(path).unwrap();
    file.set_modified(SystemTime::now() - Duration::from_secs(3600))
        .unwrap();
}

#[test]
fn a_small_edit_to_a_large_file_costs_little() {
    let s = Sandbox::new();
    let mut content = noise(1, 20_000_000);
    s.write("big.step", &content);
    s.commit("first");
    let before = store_size(&s);
    content.splice(10_000_000..10_000_000, *b"an insertion");
    s.write("big.step", &content);
    s.commit("second");
    let grown = store_size(&s) - before;
    assert!(grown < 1_500_000, "{grown}");
    s.ok(&["switch", "--detach", "HEAD~1"]);
    s.ok(&["switch", "main"]);
    assert_eq!(s.read("big.step"), content);
    let diff = s.ok(&["diff", "--raw", "HEAD~1", "HEAD"]);
    assert!(
        diff.starts_with("big.step: binary, 20.0 MB to 20.0 MB, 9"),
        "{diff}"
    );
}

#[test]
fn gc_packs_everything_and_prunes_on_request() {
    let s = Sandbox::new();
    for n in 0..5u64 {
        s.write("a", noise(n, 100_000));
        s.write(&format!("dir/{n}"), "text\n".repeat(1000));
        s.commit("next");
    }
    s.ok(&["switch", "-c", "gone"]);
    s.write("a", noise(99, 3_000_000));
    s.commit("to be lost");
    s.ok(&["switch", "main"]);
    s.ok(&["branch", "-D", "gone"]);
    s.write("staged", "only in the index");
    s.ok(&["add", "staged"]);
    let log = s.ok(&["log"]);

    assert!(s.ok(&["gc"]).contains(" 0 deleted"));
    assert_eq!(packs(&s, "pack").len(), 1);
    assert_eq!(files(&s.path(".antara/objects")).len(), 0);
    assert!(!s.ok(&["fsck"]).contains(" 0 unreachable"));
    let before = store_size(&s);
    s.ok(&["gc", "--prune"]);
    assert!(store_size(&s) + 2_900_000 < before);
    assert!(s.ok(&["fsck"]).contains(" 0 unreachable"));
    let size = store_size(&s);
    s.ok(&["gc"]);
    assert_eq!(store_size(&s), size, "packing again changes nothing");
    assert_eq!(s.ok(&["log"]), log);
    s.ok(&["restore", "--staged", "staged"]);
    for n in (0..5).rev() {
        assert_eq!(s.read("a"), noise(n, 100_000));
        if n > 0 {
            s.ok(&["switch", "--detach", "HEAD~1"]);
        }
    }
}

#[test]
fn a_pack_works_without_its_index() {
    let s = Sandbox::new();
    s.write("a", noise(1, 5_000_000));
    s.commit("first");
    let index = packs(&s, "idx").remove(0);
    let good = std::fs::read(&index).unwrap();
    let mut bad = good.clone();
    bad[100] ^= 1;
    for damage in [Some(&bad[..]), Some(&good[..50]), None] {
        match damage {
            Some(bytes) => std::fs::write(&index, bytes).unwrap(),
            None => std::fs::remove_file(&index).unwrap(),
        }
        std::fs::remove_file(s.path("a")).unwrap();
        s.ok(&["restore", "a"]);
        assert_eq!(s.read("a"), noise(1, 5_000_000));
        assert_eq!(s.command(&["fsck"]).status().unwrap().code(), Some(1));
    }
    s.ok(&["gc"]);
    s.ok(&["fsck"]);
}

#[test]
fn damaged_packs_are_found_and_never_replaced() {
    let s = Sandbox::new();
    s.write("a", noise(1, 5_000_000));
    s.commit("first");
    let pack = packs(&s, "pack").remove(0);
    let good = std::fs::read(&pack).unwrap();
    let mut flipped = good.clone();
    flipped[3_000_000] ^= 1;
    for bad in [&flipped[..], &good[..good.len() / 2], b"nonsense"] {
        std::fs::write(&pack, bad).unwrap();
        assert_eq!(s.command(&["fsck"]).status().unwrap().code(), Some(1));
        s.fails(&["gc"]);
        s.fails(&["gc", "--prune"]);
        assert_eq!(std::fs::read(&pack).unwrap(), bad);
    }
    std::fs::write(&pack, good).unwrap();
    s.ok(&["fsck"]);
}

#[test]
fn killing_gc_loses_nothing() {
    let s = Sandbox::new();
    let mut interrupted = 0;
    for round in 0..40u64 {
        s.write(&format!("f{}", round % 7), noise(round, 400_000));
        s.commit("next");
        let quiet = std::process::Stdio::null;
        let mut child = s
            .command(&["gc"])
            .stdout(quiet())
            .stderr(quiet())
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_micros(round * 500));
        child.kill().unwrap();
        let code = child.wait().unwrap().code();
        assert!(matches!(code, None | Some(0)), "{code:?}");
        interrupted += u32::from(code.is_none());
        s.ok(&["fsck"]);
    }
    assert!(interrupted > 5, "the test never interrupted anything");
    s.ok(&["gc"]);
    assert!(s.ok(&["fsck"]).contains(" 0 unreachable"));
}

#[test]
fn status_trusts_only_old_unchanged_stats() {
    let s = Sandbox::new();
    s.write("a", "one");
    s.commit("first");
    // Same size, written right after the commit.
    s.write("a", "two");
    assert!(s.ok(&["status"]).contains("M a"));
    s.write("a", "one");
    assert!(s.ok(&["status"]).contains("Nothing to commit"));
    // Same size and a restored time stamp: the change time still gives it away.
    age(&s.path("a"));
    s.ok(&["status"]);
    s.write("a", "two");
    age(&s.path("a"));
    assert!(s.ok(&["status"]).contains("M a"));
}

#[test]
fn raw_diff_shows_lines() {
    let s = Sandbox::new();
    s.write("keep", "same\n");
    s.write("a.txt", "1\n2\n3\n");
    s.write("gone.txt", "x\n");
    s.write("empty", "");
    s.commit("first");
    s.write("a.txt", "1\nTWO\n3");
    s.write("sub/new.bin", [0, 1, 2]);
    std::fs::remove_file(s.path("gone.txt")).unwrap();
    std::fs::remove_file(s.path("empty")).unwrap();
    let working = s.ok(&["diff", "--raw"]);
    assert!(working.contains("--- a/a.txt\n+++ b/a.txt\n@@ -1,3 +1,3 @@\n 1\n-2\n-3\n+TWO\n+3\n"));
    assert!(working.contains("--- a/gone.txt\n+++ /dev/null\n"));
    assert!(working.contains("empty: deleted, was empty"));
    assert!(
        !working.contains("new.bin"),
        "untracked files are for status"
    );
    assert_eq!(s.ok(&["diff", "--raw", "--staged"]), "");
    s.ok(&["add", "."]);
    let staged = s.ok(&["diff", "--raw", "--staged"]);
    assert!(staged.contains("sub/new.bin: binary, 3 B added"));
    s.ok(&["commit", "-m", "second"]);
    assert_eq!(s.ok(&["diff", "--raw", "HEAD~1", "HEAD"]), staged);
    let only = s.ok(&["diff", "--raw", "HEAD~1", "--file", "sub"]);
    assert_eq!(only, "sub/new.bin: binary, 3 B added\n");
}

/// An interrupted `gc` leaves two copies of an object. One good copy is
/// enough to work with, and `fsck` still names the bad one.
#[test]
fn any_undamaged_copy_will_do() {
    let s = Sandbox::new();
    s.write("a", noise(1, 5_000_000));
    s.commit("first");
    let first = packs(&s, "pack").remove(0);
    let saved = ["pack", "idx"].map(|e| std::fs::read(first.with_extension(e)).unwrap());
    s.ok(&["gc"]);
    let second = packs(&s, "pack").remove(0);
    assert_ne!(first, second);
    std::fs::write(&first, &saved[0]).unwrap();
    std::fs::write(first.with_extension("idx"), &saved[1]).unwrap();
    s.ok(&["fsck"]);
    for pack in [&first, &second] {
        let good = std::fs::read(pack).unwrap();
        let mut bad = good.clone();
        bad[2_000_000] ^= 1;
        std::fs::write(pack, bad).unwrap();
        std::fs::remove_file(s.path("a")).unwrap();
        s.ok(&["restore", "a"]);
        assert_eq!(s.command(&["fsck"]).status().unwrap().code(), Some(1));
        std::fs::write(pack, good).unwrap();
    }
}

#[test]
fn adding_again_repairs_a_lost_object() {
    let s = Sandbox::new();
    s.write("a", "content");
    age(&s.path("a"));
    std::thread::sleep(Duration::from_millis(2100));
    s.ok(&["add", "a"]);
    for file in files(&s.path(".antara/objects")) {
        std::fs::remove_file(file).unwrap();
    }
    assert_eq!(s.command(&["fsck"]).status().unwrap().code(), Some(1));
    s.ok(&["add", "a"]);
    s.ok(&["fsck"]);
}

#[test]
fn raw_diff_keeps_line_endings_and_checks_paths() {
    let s = Sandbox::new();
    s.write("a", "1\r\n2\r\n");
    s.commit("first");
    s.write("a", "1\r\n3\r\n");
    assert!(s.ok(&["diff", "--raw"]).ends_with(" 1\r\n-2\r\n+3\r\n"));
    assert!(
        s.fails(&["diff", "--raw", "--file", "typo"])
            .contains("typo")
    );
}

#[cfg(target_os = "linux")]
#[test]
fn many_packs_do_not_exhaust_open_files() {
    let s = Sandbox::new();
    for n in 0..40u64 {
        for f in 0..8 {
            s.write(&format!("{f}"), noise(n * 8 + f, 100));
        }
        s.commit("next");
    }
    assert!(packs(&s, "pack").len() >= 40);
    let antara = env!("CARGO_BIN_EXE_antara");
    let script = format!("ulimit -n 20; '{antara}' status && '{antara}' gc && '{antara}' fsck");
    let shell = std::process::Command::new("sh")
        .arg("-c")
        .arg(script)
        .current_dir(s.dir.path())
        .output();
    let out = shell.unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn prune_keeps_everything_if_the_branch_is_lost() {
    let s = Sandbox::new();
    for n in ["1", "2"] {
        s.write("a", n);
        s.commit(n);
    }
    let branch = s.path(".antara/refs/heads/main");
    let tip = std::fs::read(&branch).unwrap();
    std::fs::remove_file(&branch).unwrap();
    assert!(
        s.fails(&["gc", "--prune"])
            .contains("not deleting anything")
    );
    s.ok(&["gc"]);
    std::fs::write(&branch, tip).unwrap();
    s.ok(&["fsck"]);
}

#[test]
fn adding_with_force_repairs_a_damaged_pack() {
    let s = Sandbox::new();
    s.write("a", noise(1, 5_000_000));
    age(&s.path("a"));
    std::thread::sleep(Duration::from_millis(2100));
    s.ok(&["add", "a"]);
    let pack = packs(&s, "pack").remove(0);
    let mut bytes = std::fs::read(&pack).unwrap();
    bytes[2_000_000] ^= 1;
    std::fs::write(&pack, bytes).unwrap();
    s.ok(&["add", "--force", "a"]);
    std::fs::remove_file(s.path("a")).unwrap();
    s.ok(&["restore", "a"]);
    assert_eq!(s.read("a"), noise(1, 5_000_000));
    s.ok(&["gc"]);
    s.ok(&["fsck"]);
}

/// Neither a repository with one commit nor staged work may be pruned away.
#[test]
fn prune_needs_the_branch_and_the_index() {
    let s = Sandbox::new();
    s.write("a", "1");
    s.commit("first");
    s.write("a", "2");
    s.ok(&["add", "a"]);
    for lost in [".antara/refs/heads/main", ".antara/index"] {
        let saved = std::fs::read(s.path(lost)).unwrap();
        std::fs::remove_file(s.path(lost)).unwrap();
        assert!(
            s.fails(&["gc", "--prune"])
                .contains("not deleting anything"),
            "{lost}"
        );
        std::fs::write(s.path(lost), saved).unwrap();
    }
    s.ok(&["gc", "--prune"]);
    assert!(s.ok(&["fsck"]).contains(" 0 unreachable"));
}

#[test]
fn commit_refuses_files_with_missing_chunks() {
    let s = Sandbox::new();
    s.write("a", "content");
    s.ok(&["add", "a"]);
    let chunk = antara_core::object::Kind::Chunk
        .hash(b"content")
        .to_string();
    std::fs::remove_file(s.path(&format!(".antara/objects/{}/{}", &chunk[..2], &chunk[2..])))
        .unwrap();
    assert!(
        s.fails(&["commit", "-m", "x"])
            .contains("a is missing; add it again")
    );
    s.ok(&["add", "a"]);
    s.ok(&["commit", "-m", "x"]);
}

#[test]
fn the_first_change_upgrades_an_old_repository() {
    let s = Sandbox::new();
    for old in ["1", "2", "3"] {
        s.write(".antara/format", old);
        s.ok(&["status"]);
        s.write("a", old);
        s.commit("next");
        assert_eq!(s.read(".antara/format"), b"4");
    }
    s.write(".antara/format", "5");
    assert!(s.fails(&["status"]).contains("update Antara"));
}

#[test]
fn gc_leaves_large_finished_packs_alone() {
    let s = Sandbox::new();
    s.write("big", noise(1, 40_000_000));
    s.commit("first");
    s.ok(&["gc"]);
    let first = packs(&s, "pack").remove(0);
    s.write("small", "x");
    s.commit("second");
    s.ok(&["gc"]);
    assert!(first.exists() && packs(&s, "pack").len() == 2);
    // Something in it is no longer needed.
    s.ok(&["fsck"]);
    s.ok(&["switch", "-c", "empty"]);
    s.write("big", "y");
    s.commit("third");
    std::fs::remove_file(s.path(".antara/refs/heads/main")).unwrap();
    s.ok(&["gc", "--prune"]);
    assert!(first.exists(), "the history still needs it");
    s.ok(&["fsck"]);
}

#[cfg(unix)]
#[test]
fn raw_diff_shows_a_new_mode_beside_new_content() {
    use std::os::unix::fs::PermissionsExt;
    let s = Sandbox::new();
    s.write("a", "1\n");
    s.commit("first");
    s.write("a", "2\n");
    std::fs::set_permissions(s.path("a"), PermissionsExt::from_mode(0o755)).unwrap();
    let diff = s.ok(&["diff", "--raw"]);
    assert!(
        diff.starts_with("a: mode changed\n--- a/a\n") && diff.contains("+2"),
        "{diff}"
    );
}

/// Lines that never repeat, like coordinates in a design file.
fn design(seed: u64, lines: usize) -> Vec<u8> {
    let numbers = noise(seed, lines * 4);
    let line = |n: &[u8]| {
        format!(
            "(at {}.{} {})\n",
            n[0],
            n[1],
            u16::from_le_bytes([n[2], n[3]])
        )
    };
    numbers
        .chunks(4)
        .flat_map(|n| line(n).into_bytes())
        .collect()
}

#[test]
fn gc_stores_old_versions_as_differences() {
    let s = Sandbox::new();
    let mut content = design(1, 60_000);
    let mut all = Vec::new();
    for n in 0..30 {
        content.splice(n * 30_000..n * 30_000 + 3, *b"new");
        // Under another name now and then, as in a folder for each revision.
        s.write(&format!("rev{}/board", n / 10), &content);
        s.commit(&format!("{n}"));
        all.push(content.clone());
    }
    s.ok(&["gc"]);
    let size = store_size(&s);
    assert!(size < all[0].len() as u64 * 2 / 3, "{size}");
    // The pack can be read without its index, groups and all.
    std::fs::remove_file(packs(&s, "idx").remove(0)).unwrap();
    for (n, content) in all.iter().enumerate().step_by(7) {
        s.ok(&["restore", "-s", &format!("HEAD~{}", 29 - n), "."]);
        assert!(s.read(&format!("rev{}/board", n / 10)) == *content, "{n}");
    }
    s.ok(&["gc"]);
    assert_eq!(store_size(&s), size);
    s.ok(&["fsck"]);
}

/// The newest version is the base of the others, and it goes.
#[test]
fn prune_can_remove_a_base() {
    let s = Sandbox::new();
    let mut content = design(1, 40_000);
    s.write("board", &content);
    s.commit("first");
    let first = content.clone();
    s.ok(&["switch", "-c", "gone"]);
    content.splice(500_000..500_003, *b"new");
    s.write("board", &content);
    s.commit("second");
    s.ok(&["switch", "main"]);
    s.ok(&["gc"]);
    s.ok(&["branch", "-D", "gone"]);
    assert!(!s.ok(&["gc", "--prune"]).contains(" 0 deleted"));
    assert!(s.ok(&["fsck"]).contains(" 0 unreachable"));
    std::fs::remove_file(s.path("board")).unwrap();
    s.ok(&["restore", "."]);
    assert!(s.read("board") == first);
}

/// A finished pack stays, and new versions build on what is in it.
#[test]
fn differences_to_a_finished_pack() {
    let s = Sandbox::new();
    s.write("large", noise(1, 40_000_000));
    let mut content = design(1, 40_000);
    s.write("board", &content);
    s.commit("first");
    s.ok(&["gc"]);
    let first = packs(&s, "pack").remove(0);
    let before = store_size(&s);
    for n in 0..5 {
        content.splice(n * 90_000..n * 90_000 + 3, *b"new");
        s.write("board", &content);
        s.commit("next");
        s.ok(&["gc"]);
    }
    assert!(first.exists());
    let grown = store_size(&s) - before;
    assert!(grown < 10_000, "{grown}");
    s.ok(&["fsck"]);
    s.ok(&["restore", "-s", "HEAD~5", "."]);
    s.ok(&["restore", "."]);
    assert!(s.read("board") == content);
}
