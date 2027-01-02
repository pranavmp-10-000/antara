//! Phase 1: commits, branches and restoring files.

mod common;

use std::time::Duration;

use common::Sandbox;

#[test]
fn files_come_back_byte_identical() {
    let s = Sandbox::new();
    let binary: Vec<u8> = (0..300_000u32)
        .flat_map(|n| n.wrapping_mul(2_654_435_761).to_le_bytes())
        .collect();
    let files: [(&str, &[u8]); 7] = [
        ("empty.kicad_dru", b""),
        ("crlf.txt", b"a\r\nb\r\n"),
        ("binary.step", &binary),
        ("ಅಂತರ/ಚಿತ್ರ.kicad_sch", "(kicad_sch \"µ\")".as_bytes()),
        ("dir/a", b"1"),
        ("dir-a", b"2"),
        ("dir.a/with space", b"3"),
    ];
    for (path, content) in files {
        s.write(path, content);
    }
    s.commit("first");
    s.ok(&["switch", "-c", "empty"]);
    for (path, _) in files {
        std::fs::remove_file(s.path(path)).unwrap();
    }
    s.write("other", "x");
    s.commit("replace everything");
    s.ok(&["switch", "main"]);
    assert!(!s.exists("other"));
    for (path, content) in files {
        assert_eq!(s.read(path), content, "{path}");
    }
    assert!(s.ok(&["status"]).contains("Nothing to commit"));
    assert!(s.ok(&["fsck"]).contains(" 0 unreachable"));
}

#[cfg(unix)]
#[test]
fn modes_and_links_come_back() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let s = Sandbox::new();
    s.write("run.sh", "#!/bin/sh\n");
    std::fs::set_permissions(s.path("run.sh"), PermissionsExt::from_mode(0o755)).unwrap();
    symlink("/nonexistent/target", s.path("link")).unwrap();
    s.commit("first");
    std::fs::remove_file(s.path("run.sh")).unwrap();
    std::fs::remove_file(s.path("link")).unwrap();
    s.ok(&["restore", "."]);
    assert_eq!(
        s.path("run.sh").metadata().unwrap().permissions().mode() & 0o111,
        0o111
    );
    assert_eq!(
        std::fs::read_link(s.path("link")).unwrap().to_str(),
        Some("/nonexistent/target")
    );
    std::fs::set_permissions(s.path("run.sh"), PermissionsExt::from_mode(0o644)).unwrap();
    assert!(s.ok(&["status"]).contains("M run.sh"));
}

/// A tracked directory replaced by a link must not lead writes or deletions
/// outside the repository.
#[cfg(unix)]
#[test]
fn links_are_not_followed() {
    let s = Sandbox::new();
    s.write("dir/file", "tracked");
    s.commit("first");
    s.ok(&["switch", "-c", "gone"]);
    std::fs::remove_dir_all(s.path("dir")).unwrap();
    s.write("other", "");
    s.commit("no dir");

    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("file"), "precious").unwrap();
    std::os::unix::fs::symlink(outside.path(), s.path("dir")).unwrap();
    assert!(s.fails(&["switch", "main"]).contains("dir"));
    assert_eq!(
        std::fs::read(outside.path().join("file")).unwrap(),
        b"precious"
    );
    s.fails(&["restore", "-s", "main", "dir"]);
    s.fails(&["add", "dir/file"]);
}

#[test]
fn switch_moves_between_branches() {
    let s = Sandbox::new();
    s.write("a", "old");
    s.commit("first");
    s.ok(&["switch", "-c", "experiment"]);
    s.write("a", "new");
    s.write("sub/b", "added");
    s.commit("edit");
    s.ok(&["switch", "main"]);
    assert_eq!(s.read("a"), b"old");
    assert!(!s.exists("sub"), "a directory left empty is removed");
    s.ok(&["switch", "experiment"]);
    assert_eq!(s.read("a"), b"new");
    assert_eq!(s.read("sub/b"), b"added");
    s.ok(&["switch", "--detach", "HEAD~1"]);
    assert_eq!(s.read("a"), b"old");
    assert!(s.ok(&["status"]).contains("On detached"));
}

#[test]
fn switch_keeps_uncommitted_work() {
    let s = Sandbox::new();
    s.write("a", "1");
    s.write("same", "1");
    s.commit("first");
    s.ok(&["switch", "-c", "b"]);
    s.write("a", "2");
    s.write("new", "2");
    s.commit("second");
    s.ok(&["switch", "main"]);

    // Edited, staged and untracked files that the other branch would replace.
    s.write("a", "edit");
    assert!(s.fails(&["switch", "b"]).contains("  a"));
    s.ok(&["add", "a"]);
    assert!(s.fails(&["switch", "b"]).contains("  a"));
    assert_eq!(s.read("a"), b"edit");
    s.ok(&["restore", "--staged", "a"]);
    s.ok(&["restore", "a"]);
    s.write("new", "untracked");
    assert!(s.fails(&["switch", "b"]).contains("  new"));
    assert_eq!(s.read("new"), b"untracked");
    std::fs::remove_file(s.path("new")).unwrap();

    // An untracked, even ignored, file inside a directory that must go.
    s.write("new/x.bak", "keep");
    assert!(s.fails(&["switch", "b"]).contains("  new"));
    std::fs::remove_dir_all(s.path("new")).unwrap();

    // An edit to a file that is the same on both branches moves along.
    s.write("same", "edit");
    s.ok(&["switch", "b"]);
    assert_eq!(s.read("same"), b"edit");
    assert!(s.ok(&["status"]).contains("M same"));
}

#[test]
fn files_and_directories_can_replace_each_other() {
    let s = Sandbox::new();
    s.write("x", "file");
    s.commit("file");
    s.ok(&["switch", "-c", "dir"]);
    std::fs::remove_file(s.path("x")).unwrap();
    s.write("x/y/z", "inside");
    s.commit("directory");
    s.ok(&["switch", "main"]);
    assert_eq!(s.read("x"), b"file");
    s.ok(&["switch", "dir"]);
    assert_eq!(s.read("x/y/z"), b"inside");
    s.ok(&["fsck"]);
}

#[test]
fn ignores_tool_noise() {
    let s = Sandbox::new();
    s.write("board-backups/1.zip", "");
    s.write("fp-info-cache", "");
    s.write("~board.kicad_pcb.lck", "");
    s.write("sub/part.sc.bak", "");
    s.write("sub/board.kicad_prl", "{}");
    s.write("notes.tmp", "");
    s.write("keep.kicad_pcb", "");
    s.write(".antaraignore", "*.tmp\n");
    let status = s.ok(&["status"]);
    assert!(
        status.ends_with("Untracked:\n  .antaraignore\n  keep.kicad_pcb\n"),
        "{status}"
    );
    assert!(s.fails(&["add", "notes.tmp"]).contains("ignored"));
    s.ok(&["add", "--force", "notes.tmp"]);
    assert!(s.ok(&["status"]).contains("A notes.tmp"));
}

#[test]
fn staging_and_restoring() {
    let s = Sandbox::new();
    s.write("a", "1");
    s.write("b", "1");
    s.commit("first");
    assert!(
        s.fails(&["commit", "-m", "again"])
            .contains("nothing to commit")
    );
    s.write("a", "2");
    std::fs::remove_file(s.path("b")).unwrap();
    s.ok(&["add", "b"]);
    let status = s.ok(&["status"]);
    assert!(
        status.contains("Staged:\n  D b\n\nNot staged:\n  M a\n"),
        "{status}"
    );
    s.ok(&["restore", "--staged", "b"]);
    s.ok(&["restore", "a", "b"]);
    assert_eq!(s.read("a"), b"1");
    assert_eq!(s.read("b"), b"1");
    s.fails(&["add", "missing"]);
    s.fails(&["restore", "missing"]);
    s.fails(&["add", "../outside"]);
    s.fails(&["add", ".antara/HEAD"]);
}

#[test]
fn log_show_and_revisions() {
    let s = Sandbox::new();
    assert!(s.fails(&["log"]).contains("no commits yet"));
    for n in 1..=3 {
        s.write(&format!("f{n}"), "x");
        s.commit(&format!("change {n}"));
    }
    let log = s.ok(&["log"]);
    let order: Vec<_> = ["change 3", "change 2", "change 1"]
        .map(|m| log.find(m))
        .into();
    assert!(order.is_sorted() && order[0].is_some(), "{log}");
    let only = s.ok(&["log", "f2"]);
    assert!(only.contains("change 2") && !only.contains("change 1"));
    assert!(s.ok(&["show", "HEAD~1"]).contains("\nA f2\n"));
    let hash = log.split_whitespace().nth(1).unwrap();
    assert_eq!(s.ok(&["show", &hash[..8]]), s.ok(&["show"]));
    s.fails(&["show", "HEAD~3"]);
    s.fails(&["show", "nope"]);
}

#[test]
fn branches() {
    let s = Sandbox::new();
    s.write("a", "1");
    s.commit("first");
    s.ok(&["branch", "feature/x"]);
    s.fails(&["branch", "feature/x"]);
    s.fails(&["branch", "feature"]);
    for bad in ["../x", "a b", "-x", "HEAD", "a..b", "x.lock"] {
        assert_ne!(
            s.command(&["branch", "--", bad]).status().unwrap().code(),
            Some(0),
            "{bad}"
        );
    }
    s.ok(&["switch", "feature/x"]);
    s.write("a", "2");
    s.commit("second");
    s.ok(&["switch", "main"]);
    assert!(
        s.fails(&["branch", "-d", "feature/x"])
            .contains("not in HEAD")
    );
    s.ok(&["branch", "-D", "feature/x"]);
    s.ok(&["branch", "feature"]);
    assert!(s.ok(&["branch"]).contains("* main"));
}

#[test]
fn fsck_finds_damage() {
    let s = Sandbox::new();
    s.write("a", "some content");
    s.commit("first");
    let mut stack = vec![s.path(".antara/objects")];
    let mut files = Vec::new();
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(dir).unwrap() {
            let path = e.unwrap().path();
            if path.is_dir() {
                stack.push(path)
            } else {
                files.push(path)
            }
        }
    }
    assert_eq!(files.len(), 4, "chunk, blob, tree and commit");
    for file in files {
        let good = std::fs::read(&file).unwrap();
        let mut bad = good.clone();
        *bad.last_mut().unwrap() ^= 1;
        for damage in [Some(bad), Some(good[..5].to_vec()), None] {
            match damage {
                Some(bytes) => std::fs::write(&file, bytes).unwrap(),
                None => std::fs::remove_file(&file).unwrap(),
            }
            let out = s.command(&["fsck"]).output().unwrap();
            assert_eq!(out.status.code(), Some(1), "{}", file.display());
        }
        std::fs::write(&file, good).unwrap();
        s.ok(&["fsck"]);
    }
}

/// Kills commits at many points in time. Whatever happens, `fsck` must pass,
/// the last finished commit must stay readable and work must be able to go on.
#[test]
fn killing_a_command_leaves_a_valid_repository() {
    let s = Sandbox::new();
    s.write("seed", "seed");
    s.commit("seed");
    let mut interrupted = 0;
    for round in 0..60u64 {
        for n in 0..12 {
            s.write(&format!("d{n}/f{n}"), format!("{round} {n}").repeat(500));
        }
        let args: &[&str] = if round % 2 == 0 {
            &["add", "."]
        } else {
            &["commit", "-m", "x"]
        };
        let mut child = s
            .command(args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_micros(round * 250));
        child.kill().unwrap();
        let code = child.wait().unwrap().code();
        assert!(matches!(code, None | Some(0 | 1)), "{code:?}");
        interrupted += u32::from(code.is_none());
        s.ok(&["fsck"]);
        s.ok(&["status"]);
    }
    assert!(interrupted > 5, "the test never interrupted anything");
    s.commit("after");
    assert_eq!(std::fs::read_dir(s.path(".antara/tmp")).unwrap().count(), 0);
    s.ok(&["fsck"]);
}

#[test]
fn add_refuses_what_could_not_be_read_back() {
    let s = Sandbox::new();
    s.write("a", "1");
    s.commit("first");
    s.ok(&["init", "nested"]);
    assert!(
        s.fails(&["add", "nested/.antara/HEAD"])
            .contains("belongs to Antara")
    );
    let deep = "d/".repeat(300) + "f";
    s.write(&deep, "x");
    assert!(s.fails(&["add", "."]).contains("nested more than"));
    s.ok(&["status"]);
}

#[test]
fn switch_keeps_staged_files_missing_from_disk() {
    let s = Sandbox::new();
    s.write("a", "1");
    s.commit("first");
    s.ok(&["switch", "-c", "b"]);
    s.write("x/y", "2");
    s.commit("second");
    s.ok(&["switch", "main"]);
    s.write("x", "staged");
    s.ok(&["add", "x"]);
    std::fs::remove_file(s.path("x")).unwrap();
    assert!(s.fails(&["switch", "b"]).contains("  x"));
    s.ok(&["restore", "x"]);
    assert_eq!(s.read("x"), b"staged");
}

#[test]
fn switch_changes_nothing_if_an_object_is_damaged() {
    let s = Sandbox::new();
    s.write("a", "1");
    s.write("gone", "1");
    s.commit("first");
    s.ok(&["switch", "-c", "b"]);
    std::fs::remove_file(s.path("gone")).unwrap();
    s.write("a", "2");
    s.write("z", "unique content");
    s.commit("second");
    s.ok(&["switch", "main"]);
    let chunk = antara_core::object::Kind::Chunk
        .hash(b"unique content")
        .to_string();
    std::fs::remove_file(s.path(&format!(".antara/objects/{}/{}", &chunk[..2], &chunk[2..])))
        .unwrap();
    assert!(s.fails(&["switch", "b"]).contains("missing"));
    assert_eq!(s.read("a"), b"1");
    assert!(s.ok(&["status"]).contains("On main\nNothing to commit"));
}

#[test]
fn a_bad_ignore_file_can_be_undone() {
    let s = Sandbox::new();
    s.write(".antaraignore", "*.tmp\n");
    s.write(".git", "gitdir: elsewhere");
    s.commit("first");
    assert!(
        !s.ok(&["show"]).contains(".git"),
        "Git's own data is never tracked"
    );
    s.write(".antaraignore", "[z-a]\n");
    assert!(s.fails(&["status"]).contains(".antaraignore"));
    s.ok(&["log"]);
    s.ok(&["restore", ".antaraignore"]);
    s.ok(&["status"]);
}

#[test]
fn tracked_files_in_an_ignored_directory_stay_tracked() {
    let s = Sandbox::new();
    s.write(".antaraignore", "out/\n");
    s.write("out/f", "1");
    s.write("out/g", "1");
    s.ok(&["add", "--force", "out/f"]);
    s.commit("first");
    s.write("out/f", "2");
    s.ok(&["add", "out"]);
    let status = s.ok(&["status"]);
    assert!(
        status.contains("M out/f") && !status.contains("out/g"),
        "{status}"
    );
}

/// Repositories from before `*.kicad_prl` was ignored may hold one.
#[test]
fn a_tracked_view_state_file_stays_tracked() {
    let s = Sandbox::new();
    s.write("a.kicad_prl", "1");
    s.ok(&["add", "--force", "a.kicad_prl"]);
    s.commit("first");
    s.write("a.kicad_prl", "2");
    assert!(s.ok(&["status"]).contains("M a.kicad_prl"));
    s.commit("second");
    // Committing its deletion stops that, also when KiCad writes it again.
    std::fs::remove_file(s.path("a.kicad_prl")).unwrap();
    s.commit("third");
    s.write("a.kicad_prl", "3");
    assert!(s.ok(&["status"]).contains("Nothing to commit"));
}

#[test]
fn fsck_reports_every_problem_and_skips_stray_files() {
    let s = Sandbox::new();
    s.write("a", "1");
    s.commit("first");
    s.write(".antara/objects/.DS_Store", "finder");
    s.write(".antara/refs/heads/.DS_Store", "finder");
    s.ok(&["fsck"]);
    s.ok(&["branch"]);
    s.write(".antara/refs/heads/bad", "garbage");
    s.write(".antara/index", "garbage");
    let out = s.command(&["fsck"]).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("branch bad") && text.contains("index"),
        "{text}"
    );
}

fn object_path(s: &Sandbox, hash: &str) -> std::path::PathBuf {
    s.path(&format!(".antara/objects/{}/{}", &hash[..2], &hash[2..]))
}

#[test]
fn adding_again_repairs_a_damaged_object() {
    let s = Sandbox::new();
    s.write("a", "some content");
    s.ok(&["add", "a"]);
    let chunk = antara_core::object::Kind::Chunk
        .hash(b"some content")
        .to_string();
    std::fs::write(object_path(&s, &chunk), "cut").unwrap();
    assert_eq!(s.command(&["fsck"]).status().unwrap().code(), Some(1));
    s.ok(&["add", "a"]);
    s.ok(&["fsck"]);
}

#[test]
fn a_lost_or_damaged_branch_is_noticed() {
    let s = Sandbox::new();
    for n in ["1", "2"] {
        s.write("a", n);
        s.commit(n);
    }
    let tip = std::fs::read(s.path(".antara/refs/heads/main")).unwrap();
    std::fs::write(s.path(".antara/refs/heads/main"), "garbage").unwrap();
    assert!(
        s.fails(&["show", "main"])
            .contains("corrupt data: branch main")
    );
    std::fs::remove_file(s.path(".antara/refs/heads/main")).unwrap();
    let out = s.command(&["fsck"]).output().unwrap();
    assert!(
        String::from_utf8(out.stdout)
            .unwrap()
            .contains("branch main does not exist")
    );
    std::fs::write(s.path(".antara/refs/heads/main"), tip).unwrap();
    s.ok(&["fsck"]);
    assert_ne!(
        s.command(&["branch", "@"]).status().unwrap().code(),
        Some(0)
    );
}

#[test]
fn restore_discards_nothing_if_it_fails() {
    let s = Sandbox::new();
    s.write("a", "1");
    s.write("b", "unique");
    s.commit("first");
    s.write("a", "edit");
    s.fails(&["restore", "a", "typo"]);
    assert_eq!(s.read("a"), b"edit");
    let chunk = antara_core::object::Kind::Chunk.hash(b"unique").to_string();
    std::fs::remove_file(object_path(&s, &chunk)).unwrap();
    s.write("b", "edit");
    s.fails(&["restore", "."]);
    assert_eq!(s.read("a"), b"edit");
}

#[test]
fn a_nested_repository_is_left_alone() {
    let s = Sandbox::new();
    s.ok(&["init", "inner"]);
    s.write("inner/sub/file", "x");
    for path in ["inner", "inner/sub/file"] {
        assert!(
            s.fails(&["add", path])
                .contains("inner is a repository of its own")
        );
    }
    s.ok(&["add", "."]);
    assert!(!s.ok(&["status"]).contains("inner"));
}

#[cfg(unix)]
#[test]
fn paths_through_a_link_to_the_repository() {
    let s = Sandbox::new();
    s.write("lib/b", "1");
    s.commit("first");
    let elsewhere = tempfile::tempdir().unwrap();
    let link = elsewhere.path().join("link");
    std::os::unix::fs::symlink(s.dir.path(), &link).unwrap();
    std::fs::remove_dir_all(s.path("lib")).unwrap();
    s.ok(&["restore", link.join("lib/b").to_str().unwrap()]);
    assert_eq!(s.read("lib/b"), b"1");
    s.ok(&["add", link.to_str().unwrap()]);
    s.fails(&["add", elsewhere.path().to_str().unwrap()]);
}

/// Forty small trees that stand for 2^40 directories.
#[test]
fn a_tree_bomb_is_refused() {
    use antara_core::object::{Commit, Kind, Mode, Tree, TreeEntry};
    let s = Sandbox::new();
    let store = antara_core::store::Store::open(&s.path(".antara"));
    let mut tree = store.put(Kind::Tree, &Tree::default().encode()).unwrap();
    for _ in 0..40 {
        let entry = |name: &str| TreeEntry {
            name: name.into(),
            mode: Mode::Dir,
            hash: tree,
        };
        let next = Tree {
            entries: vec![entry("a"), entry("b")],
            ..Tree::default()
        };
        tree = store.put(Kind::Tree, &next.encode()).unwrap();
    }
    let commit = Commit {
        tree,
        parents: vec![],
        author: "x".into(),
        time: 0,
        message: "bomb".into(),
        extra: Default::default(),
    };
    let hash = store
        .put(Kind::Commit, &commit.encode())
        .unwrap()
        .to_string();
    assert!(
        s.fails(&["switch", "--detach", &hash])
            .contains("too many entries")
    );
}

#[test]
fn log_of_something_that_is_not_a_path() {
    let s = Sandbox::new();
    s.write("a", "1");
    s.ok(&["add", "."]);
    assert!(s.ok(&["commit", "-m", "\ntitle"]).contains("] title\n"));
    assert!(s.fails(&["log", "main"]).contains("--rev"));
}
