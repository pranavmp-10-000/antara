//! STEP files and locks through the real binary.
#![allow(clippy::unwrap_used)]

mod common;

use common::Sandbox;

fn fixture(name: &str) -> Vec<u8> {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../antara-step/fixtures/");
    std::fs::read(format!("{dir}{name}.step")).unwrap()
}

fn lines(text: &str) -> Vec<&str> {
    text.lines().map(str::trim).collect()
}

#[test]
fn an_unchanged_export_says_so() {
    let s = Sandbox::new();
    // Many programs write the extension in capitals.
    s.write("frame.STEP", fixture("occ"));
    s.commit("first");
    s.write("frame.STEP", fixture("occ-reimport"));
    assert_eq!(
        lines(&s.ok(&["diff"])),
        ["frame.STEP", "geometry  no geometric change"]
    );
    assert!(
        s.ok(&["status"])
            .contains("M frame.STEP  (no geometric change)")
    );
    let agent = s.ok(&["diff", "--agent"]);
    assert!(
        agent.contains("~ geometry frame.STEP \"no geometric change\""),
        "{agent}"
    );
    let json = s.ok(&["diff", "--json"]);
    let json: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(json["records"][0]["field"], "no geometric change");
    assert_eq!(json["records"][0]["class"], "metadata");
}

#[test]
fn edits_and_history_speak_of_parts() {
    let s = Sandbox::new();
    s.write("a.step", fixture("occ"));
    s.commit("first");
    let show = s.ok(&["show"]);
    assert!(
        show.contains("added with 2 bodies, 3 occurrences, 3 parts"),
        "{show}"
    );
    s.write("a.step", fixture("occ-hole"));
    assert_eq!(
        lines(&s.ok(&["diff"])),
        [
            "a.step",
            "body Plate  cylinders +2 × ⌀7 mm, -2 × ⌀6 mm",
            "shape changed: 2 faces replaced by 2 faces",
        ]
    );
    assert!(s.ok(&["status"]).contains("(1 body)"));
    s.commit("larger holes");
    s.write("a.step", fixture("occ"));
    s.commit("back");
    s.write("a.step", fixture("occ-moved"));
    let diff = s.ok(&["diff"]);
    assert!(diff.contains("occurrence Bolt_2  position (28, 15, -4) mm → (28, 15, 4) mm"));
    assert_eq!(s.ok(&["diff", "--item", "Bolt"]), diff);
    s.commit("higher bolt");

    let log = s.ok(&["log", "--item", "Plate"]);
    assert!(
        log.contains("larger holes") && !log.contains("higher bolt"),
        "{log}"
    );
    let log = s.ok(&["log", "--item", "Bolt"]);
    assert!(
        log.contains("higher bolt") && !log.contains("larger holes"),
        "{log}"
    );
    let blame = s.ok(&["blame", "a.step", "--item", "Bolt_2"]);
    assert!(blame.contains("(28, 15, 4) mm"), "{blame}");
}

#[test]
fn the_history_of_a_part_has_the_shape_of_its_bodies() {
    let s = Sandbox::new();
    s.write("a.step", fixture("solidcraft"));
    s.commit("first");
    s.write("a.step", fixture("solidcraft-wall"));
    let diff = s.ok(&["diff"]);
    assert!(diff.contains("body bracket/Body1  shape changed"), "{diff}");
    assert_eq!(s.ok(&["diff", "--item", "bracket"]), diff);
    s.commit("thicker wall");
    let log = s.ok(&["log", "--item", "bracket"]);
    assert!(log.contains("thicker wall"), "{log}");
}

#[test]
fn a_file_that_is_cut_off_is_said_to_be_one() {
    let s = Sandbox::new();
    s.write("a.step", fixture("occ"));
    s.commit("good");
    let mut bad = fixture("occ");
    bad.truncate(bad.len() / 2);
    s.write("a.step", bad);
    let diff = s.ok(&["diff"]);
    assert!(diff.contains("cannot be read as a design: new version: the file is cut off"));
}

#[cfg(unix)]
#[test]
fn geometry_is_measured_too() {
    use std::os::unix::fs::PermissionsExt;
    let s = Sandbox::new();
    let script = r#"#!/bin/sh
[ "$1" = --version ] && { echo "solidcraft-cli 1.0"; exit; }
case "$(cat "$2")" in *",3.5)"*) v=1100 ;; *) v=1000 ;; esac
echo '{"bodies":[{"name":"Plate (design:1/Plate_1)","volume_mm3":'$v',"area_mm2":600,"mass_g":'$v',"faces":6,"bbox":{"min":[0,0,0],"max":[1,1,1]},"center_of_mass":[0,0,0]}]}'
"#;
    s.write("cli", script);
    let cli = s.path("cli");
    std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
    s.write("a.STEP", fixture("occ"));
    s.commit("first");
    s.write("a.STEP", fixture("occ-hole"));
    let mut command = s.command(&["diff", "--geometry"]);
    let out = command.env("ANTARA_SOLIDCRAFT_CLI", &cli).output().unwrap();
    let out = String::from_utf8(out.stdout).unwrap();
    assert!(
        out.contains("body Plate (Plate_1)  volume 1000 → 1100 mm³ (+100)"),
        "{out}"
    );
    // Without a material there is no mass.
    assert!(!out.contains("mass"), "{out}");
}

const BALU: [&str; 2] = ["--author", "Balu <balu@example.com>"];

#[test]
fn a_locked_file_can_only_be_committed_by_its_owner() {
    let s = Sandbox::new();
    s.write("mech/a.step", fixture("occ"));
    s.write("b.txt", "one");
    s.commit("first");
    assert_eq!(s.ok(&["lock"]), "Nothing is locked\n");
    s.ok(&["lock", "mech/a.step"]);
    s.ok(&["lock", "mech/a.step"]);
    assert!(
        s.ok(&["lock"])
            .starts_with("mech/a.step  Asha <asha@example.com>, 20")
    );
    assert!(
        s.ok(&["status"])
            .contains("Locked:\n  mech/a.step  by Asha <asha@example.com>")
    );
    let context = s.ok(&["context"]);
    assert!(
        context.contains("lock mech/a.step \"Asha <asha@example.com>\""),
        "{context}"
    );
    let json: serde_json::Value = serde_json::from_str(&s.ok(&["context", "--json"])).unwrap();
    assert_eq!(json["locks"][0]["path"], "mech/a.step");

    // Someone else can commit other files, but neither change nor delete it.
    let commit = |message| [&["commit", "-m", message][..], &BALU].concat();
    s.write("b.txt", "two");
    s.ok(&["add", "."]);
    s.ok(&commit("other file"));
    s.write("mech/a.step", fixture("occ-hole"));
    s.ok(&["add", "."]);
    let error = s.fails(&commit("mine"));
    assert!(
        error.contains("mech/a.step is locked by Asha <asha@example.com>"),
        "{error}"
    );
    std::fs::remove_file(s.path("mech/a.step")).unwrap();
    s.ok(&["add", "."]);
    s.fails(&commit("gone"));
    s.ok(&["restore", "--staged", "."]);
    s.ok(&["restore", "."]);

    assert!(
        s.fails(&[&["lock", "mech/a.step"][..], &BALU].concat())
            .contains("already locked")
    );
    let unlock = [&["unlock", "mech/a.step"][..], &BALU].concat();
    assert!(s.fails(&unlock).contains("--force"));
    s.write("mech/a.step", fixture("occ-hole"));
    s.commit("the owner can");
    s.ok(&[&unlock[..], &["--force"]].concat());
    s.write("mech/a.step", fixture("occ"));
    s.ok(&["add", "."]);
    s.ok(&commit("now they can"));
    s.ok(&["fsck"]);
}

#[test]
fn only_files_can_be_locked_and_all_or_none() {
    let s = Sandbox::new();
    s.write("mech/a.step", fixture("occ"));
    s.commit("first");
    assert!(s.fails(&["lock", "mech"]).contains("is not a file"));
    s.fails(&["lock", "mech/a.step", "nothing.step"]);
    assert_eq!(s.ok(&["lock"]), "Nothing is locked\n");
    assert!(
        s.fails(&["unlock", "mech/a.step"])
            .contains("is not locked")
    );
    // Damage is reported, not taken for "no locks".
    s.write(".antara/locks", "?");
    s.fails(&["lock"]);
    let out = s.command(&["fsck"]).output().unwrap();
    assert!(
        String::from_utf8(out.stdout)
            .unwrap()
            .contains("problem: corrupt data: locks")
    );
}
