//! SolidCraft designs through the real binary.
#![allow(clippy::unwrap_used)]

mod common;

use common::Sandbox;

fn fixture(name: &str) -> Vec<u8> {
    let dir = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../antara-solidcraft/fixtures/"
    );
    std::fs::read(format!("{dir}{name}")).unwrap()
}

const VERSIONS: [&str; 8] = [
    "base.sc",
    "resaved.sc",
    "wall.sc",
    "reordered.sc",
    "renamed.sc",
    "moved.sc",
    "sketch.sc",
    "looks.sc",
];

#[test]
fn every_version_comes_back_byte_exact_and_costs_little() {
    let s = Sandbox::new();
    for name in VERSIONS {
        s.write("bracket.sc", fixture(name));
        s.commit(name);
    }
    s.ok(&["gc"]);
    s.ok(&["fsck"]);
    for (n, name) in VERSIONS.iter().rev().enumerate() {
        s.ok(&["restore", "-s", &format!("HEAD~{n}"), "bracket.sc"]);
        assert!(s.read("bracket.sc") == fixture(name), "{name}");
    }
    let packs = std::fs::read_dir(s.path(".antara/packs")).unwrap();
    let size: u64 = packs.map(|p| p.unwrap().metadata().unwrap().len()).sum();
    let raw: usize = VERSIONS.iter().map(|n| fixture(n).len()).sum();
    // Stored as whole archives, they took 70%.
    assert!(size * 100 < raw as u64 * 60, "{size} of {raw}");
}

#[test]
fn an_archive_is_stored_by_its_content_not_its_name() {
    let s = Sandbox::new();
    s.write("a.sc", fixture("base.sc"));
    s.write("copy.zip", fixture("base.sc"));
    s.commit("both");
    assert!(s.ok(&["fsck"]).starts_with(char::is_numeric));
    std::fs::rename(s.path("copy.zip"), s.path("b.sc")).unwrap();
    std::fs::remove_file(s.path("a.sc")).unwrap();
    s.ok(&["restore", "."]);
    assert!(s.read("copy.zip") == fixture("base.sc"));
}

#[test]
fn diff_status_and_history_speak_of_the_design() {
    let s = Sandbox::new();
    s.write("bracket.sc", fixture("base.sc"));
    let added = s.ok(&["diff"]);
    s.commit("first");
    assert_eq!(added, "");
    let show = s.ok(&["show"]);
    assert!(show.contains("added with 1 component, 2 dimensions, 5 features, 1 occurrence, 2 parameters, 2 sketches"), "{show}");

    s.write("bracket.sc", fixture("resaved.sc"));
    let diff = s.ok(&["diff", "--all"]);
    assert!(
        diff.contains("saved again without a design change"),
        "{diff}"
    );
    assert!(s.ok(&["status"]).contains("no design change"));

    s.write("bracket.sc", fixture("wall.sc"));
    let diff = s.ok(&["diff"]);
    let lines: Vec<&str> = diff.lines().map(str::trim).collect();
    assert_eq!(
        lines,
        [
            "bracket.sc",
            "parameter wall           value 4 mm → 5 mm",
            "parameter width          result 40 mm → 50 mm",
            "dimension d1 of Sketch1  result 40 mm → 50 mm",
            "sketch Sketch1           geometry changed, as did parameters it uses",
        ]
    );
    s.commit("thicker");
    let log = s.ok(&["log", "--item", "wall"]);
    assert!(
        log.contains("thicker") && log.contains("4 mm → 5 mm"),
        "{log}"
    );
    assert!(s.ok(&["log", "--item", "Sketch1"]).contains("dimension d1"));
    assert!(
        s.ok(&["blame", "bracket.sc", "--item", "wall"])
            .contains("5 mm")
    );

    // Follows a parameter to its new name.
    s.write("bracket.sc", fixture("base.sc"));
    s.commit("back");
    s.write("bracket.sc", fixture("renamed.sc"));
    s.commit("rename");
    let log = s.ok(&["log", "--item", "thickness"]);
    assert!(
        log.contains("rename") && log.contains("back") && log.contains("thicker"),
        "{log}"
    );
}

#[test]
fn a_damaged_design_is_said_to_be_one() {
    let s = Sandbox::new();
    s.write("a.sc", fixture("base.sc"));
    s.commit("good");
    let mut bad = fixture("base.sc");
    let half = bad.len() / 2;
    bad.truncate(half);
    s.write("a.sc", &bad);
    let diff = s.ok(&["diff"]);
    assert!(
        diff.contains("cannot be read as a design: new version: damaged archive"),
        "{diff}"
    );
    s.commit("bad");
    s.ok(&["restore", "a.sc"]);
    assert!(s.read("a.sc") == bad);
}

/// A stand-in for `solidcraft-cli` that measures what the design holds.
#[cfg(unix)]
fn fake_cli(s: &Sandbox) -> String {
    use std::os::unix::fs::PermissionsExt;
    let script = r#"#!/bin/sh
echo "$@" >> "$0.log"
[ "$1" = --version ] && { echo "solidcraft-cli 1.0"; exit; }
case "$(cat "$2")" in
  *fails*) echo "error: no kernel" >&2; exit 1 ;;
  *big*) v=2000 ;;
  *) v=1000 ;;
esac
echo '{"bodies":[{"name":"Body1","volume_mm3":'$v',"area_mm2":600,"mass_g":1,"faces":6,"bbox":{"min":[0,0,0],"max":[1,1,1]},"center_of_mass":[0,0,0]}]}'
"#;
    s.write("cli", script);
    let path = s.path("cli");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path.to_str().unwrap().to_owned()
}

#[cfg(unix)]
#[test]
fn geometry_is_measured_by_solidcraft() {
    let s = Sandbox::new();
    let cli = fake_cli(&s);
    let design =
        |name: &str| format!(r#"{{"format": "solidcraft/101", "name": "{name}", "features": []}}"#);
    let diff = |cli: &str| {
        let out = s
            .command(&["diff", "--geometry"])
            .env("ANTARA_SOLIDCRAFT_CLI", cli)
            .output()
            .unwrap();
        (
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        )
    };
    s.write("a.sc", design("one"));
    s.commit("one");
    s.write("a.sc", design("big"));
    let (out, _) = diff(&cli);
    assert!(
        out.contains("body Body1  volume 1000 → 2000 mm³ (+1000)"),
        "{out}"
    );
    let runs = || {
        std::fs::read_to_string(format!("{cli}.log"))
            .unwrap()
            .matches("eval")
            .count()
    };
    assert_eq!(runs(), 2);
    diff(&cli);
    assert_eq!(runs(), 2, "measured again");

    s.write("a.sc", design("two"));
    let (out, _) = diff(&cli);
    assert!(out.contains("geometry  no difference measured"), "{out}");
    s.write("a.sc", design("fails"));
    let (out, _) = diff(&cli);
    assert!(
        out.contains("geometry  not compared: error: no kernel"),
        "{out}"
    );
    let (_, error) = diff("/nowhere/solidcraft-cli");
    assert!(error.contains("ANTARA_SOLIDCRAFT_CLI"), "{error}");
}
