//! Runs the built `antara` binary.

use std::process::Command;

#[test]
fn version_names_the_binary() {
    let out = Command::new(env!("CARGO_BIN_EXE_antara"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(text.trim(), concat!("antara ", env!("CARGO_PKG_VERSION")));
}

#[test]
fn unknown_command_fails() {
    let out = Command::new(env!("CARGO_BIN_EXE_antara"))
        .arg("no-such-command")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn init_prints_the_full_path() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let init = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_antara"))
            .current_dir(&root)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    };
    let at = |what: &str, path: &std::path::Path| {
        format!("{what} an Antara repository in {}\n", path.display())
    };
    assert_eq!(init(&["init"]), at("Created", &root));
    assert_eq!(init(&["init", "."]), at("Already have", &root));
    assert_eq!(init(&["init", "new/a"]), at("Created", &root.join("new/a")));
    std::fs::create_dir(root.join("t2")).unwrap();
    assert_eq!(init(&["-C", "t2", "init"]), at("Created", &root.join("t2")));
}
