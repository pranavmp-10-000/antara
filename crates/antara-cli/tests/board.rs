//! Phase 4: explaining changes to boards, and the history of one object.
#![allow(clippy::unwrap_used)]

mod common;

use common::Sandbox;
use serde_json::Value;

/// A board with a connector and a resistor, joined by the net SIG.
struct Board {
    /// Reference, UUID, x, y, rotation, layer.
    parts: Vec<(&'static str, &'static str, f64, f64, i32, &'static str)>,
    /// Net, x1, y1, x2, y2.
    tracks: Vec<(&'static str, f64, f64, f64, f64)>,
    nets: [&'static str; 2],
    width: f64,
    zone: f64,
    extra: &'static str,
}

fn board() -> Board {
    Board {
        parts: vec![
            ("J1", "id-j1", 10.0, 10.0, 0, "F.Cu"),
            ("R1", "id-r1", 30.0, 10.0, 0, "F.Cu"),
        ],
        tracks: vec![
            ("SIG", 11.0, 10.0, 29.0, 10.0),
            ("GND", 9.0, 10.0, 9.0, 20.0),
        ],
        nets: ["GND", "SIG"],
        width: 50.0,
        zone: 5.0,
        extra: "",
    }
}

impl Board {
    fn text(&self) -> String {
        let mut out = String::from(
            "(kicad_pcb (version 20241229) (generator \"pcbnew\")\n(general (thickness 1.6))\n\
             (layers (0 \"F.Cu\" signal) (2 \"B.Cu\" signal))\n\
             (setup (stackup (layer \"F.Cu\" (type \"copper\") (thickness 0.035))) \
             (pad_to_mask_clearance 0.05))\n(net 0 \"\")\n",
        );
        let number = |net: &str| {
            self.nets
                .iter()
                .position(|n| *n == net)
                .map_or(0, |n| n + 1)
        };
        for (n, net) in self.nets.iter().enumerate() {
            out += &format!("(net {} \"{net}\")\n", n + 1);
        }
        for (name, id, x, y, turn, layer) in &self.parts {
            // The left pad is on the first net, the right one on the second.
            // The rotation of a pad includes that of its footprint.
            let pad = |n: usize, x: i32| {
                format!(
                    "(pad \"{n}\" smd rect (at {x} 0 {turn}) (size 1 1) (layers \"{layer}\") \
                     (net {n} \"{}\") (uuid \"{id}-{n}\"))",
                    self.nets[n - 1]
                )
            };
            let (left, right) = (pad(1, -1), pad(2, 1));
            out += &format!(
                "(footprint \"Lib:{name}\" (layer \"{layer}\") (uuid \"{id}\") (at {x} {y} {turn})\n\
                 (property \"Reference\" \"{name}\" (at 0 0 0)) (property \"Value\" \"1k\" (at 0 0 0))\n\
                 {left} {right})\n"
            );
        }
        for (n, (net, x1, y1, x2, y2)) in self.tracks.iter().enumerate() {
            out += &format!(
                "(segment (start {x1} {y1}) (end {x2} {y2}) (width 0.2) (layer \"F.Cu\") \
                 (net {}) (uuid \"t{n}\"))\n",
                number(net)
            );
        }
        let (w, z) = (self.width, self.zone);
        out + &format!(
            "(gr_rect (start 0 0) (end {w} 30) (stroke (width 0.1) (type solid)) \
             (layer \"Edge.Cuts\") (uuid \"edge\"))\n\
             (zone (net 1) (net_name \"GND\") (layer \"B.Cu\") (uuid \"zone\") (connect_pads (clearance 0.3))\n\
             (min_thickness 0.25) (fill yes (thermal_gap 0.5))\n\
             (polygon (pts (xy 0 0) (xy {z} 0) (xy {z} 10) (xy 0 10))))\n{})\n",
            self.extra
        )
    }
}

fn repo() -> Sandbox {
    let s = Sandbox::new();
    s.write("b.kicad_pcb", board().text());
    s.commit("first");
    s
}

fn diff(change: impl FnOnce(&mut Board)) -> String {
    let s = repo();
    let mut new = board();
    change(&mut new);
    s.write("b.kicad_pcb", new.text());
    s.ok(&["diff", "--agent"])
}

fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The "Try it" section of phase 4 in the roadmap.
#[test]
fn a_moved_connector_and_a_rerouted_net() {
    let s = repo();
    let mut new = board();
    (new.parts[0].2, new.parts[0].4) = (12.0, 90);
    new.tracks[0] = ("SIG", 11.0, 10.0, 20.0, 22.0);
    new.tracks.push(("SIG", 20.0, 22.0, 29.0, 10.0));
    s.write("b.kicad_pcb", new.text());
    let expected = "b.kicad_pcb \
        routing SIG length 18 mm → 30 mm tracks 1 → 2 rerouted: 1 removed, 2 added \
        J1 position (10, 10) mm → (12, 10) mm rotation 0° → 90°";
    assert_eq!(squash(&s.ok(&["diff"])), expected);
    assert!(s.ok(&["status"]).contains("(1 routing, 1 footprint moved)"));
    let json: Value = serde_json::from_str(&s.ok(&["diff", "--json", "--item", "J1"])).unwrap();
    let class = |r: &Value| r["class"] == "placement";
    assert!(json["records"].as_array().unwrap().iter().all(class));
    s.commit("move");
    assert!(
        s.ok(&["log", "--item", "J1"])
            .contains("position (10, 10) mm → (12, 10) mm")
    );
    assert!(!s.ok(&["log", "--item", "R1"]).contains("move"));
    assert!(s.ok(&["log", "--net", "SIG"]).contains("rerouted"));
}

#[test]
fn what_else_can_change_on_a_board() {
    let found = diff(|b| b.width = 60.0);
    assert!(
        found.contains("board \"outline area\" 1500 > 1800"),
        "{found}"
    );
    assert!(
        found.contains("board \"outline size\" \"(50, 30)\" > \"(60, 30)\""),
        "{found}"
    );

    let found = diff(|b| b.zone = 6.0);
    assert!(
        found.contains("~ zone \"GND on B.Cu\" area 50 > 60"),
        "{found}"
    );

    let found = diff(|b| b.parts[1].5 = "B.Cu");
    assert!(found.contains("~ R1 side front > back"), "{found}");
    assert!(
        !found.contains("pads"),
        "mirrored pads are part of changing sides: {found}"
    );

    let found = diff(|b| b.nets = ["GND", "DATA"]);
    assert!(found.contains("~ net DATA was SIG\n"), "{found}");
    let found = diff(|b| {
        b.nets = ["GND", "DATA"];
        b.tracks[0].0 = "DATA";
    });
    assert!(!found.contains("routing"), "only the name changed: {found}");

    let found = diff(|b| b.extra = "(gr_line (start 1 1) (end 2 2) (layer \"F.Cu\") (uuid \"g\"))");
    assert!(
        found.contains("~ drawing \"drawings on copper\" 1"),
        "{found}"
    );
    let found = diff(|b| b.extra = "(gr_text \"hi\" (at 1 1) (layer \"F.SilkS\") (uuid \"g\"))");
    assert!(
        found.contains("functional=0 placement=0 cosmetic=1"),
        "{found}"
    );

    let found = diff(|b| b.parts.push(("C1", "id-c1", 40.0, 10.0, 0, "F.Cu")));
    assert!(
        found.contains("+ C1 \"1k, Lib:C1\"\n~ net GND +C1.1\n~ net SIG +C1.2"),
        "{found}"
    );
}

/// KiCad 10 wrote the second file from the first one.
#[test]
fn a_new_file_format_is_not_a_design_change() {
    let dir = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../antara-kicad/fixtures/esp32-gateway/"
    );
    let read = |name: &str| std::fs::read_to_string(format!("{dir}{name}.kicad_pcb")).unwrap();
    let s = Sandbox::new();
    s.write("b.kicad_pcb", read("kicad4"));
    s.commit("first");
    s.write("b.kicad_pcb", read("kicad10"));
    // KiCad really drops the pad name "Past" of four solder paste areas.
    let diff = s.ok(&["diff"]);
    assert!(
        squash(&diff).starts_with("b.kicad_pcb U3 pads changed ("),
        "{diff}"
    );
}

#[test]
fn project_files_and_rules() {
    let project = |track: &str, last: &str| {
        format!(
            "{{\"net_settings\": {{\"classes\": [{{\"name\": \"Default\", \"track_width\": {track}, \
             \"wire_width\": 6}}]}}, \"board\": {{\"design_settings\": {{\"rules\": \
             {{\"min_clearance\": 0.1, \"allow_microvias\": false}}}}}}, \"last\": \"{last}\"}}"
        )
    };
    let s = Sandbox::new();
    s.write("b.kicad_pro", project("0.2", "x"));
    s.write(
        "b.kicad_dru",
        "(version 1)\n# note\n(rule \"HV\" (constraint clearance (min 1mm)))\n",
    );
    // Ignored by default, but older repositories may track one.
    s.write("b.kicad_prl", "{}");
    s.ok(&["add", "--force", "b.kicad_prl"]);
    s.commit("first");
    s.write("b.kicad_pro", project("0.25", "y").replace("0.1,", "0.12,"));
    s.write(
        "b.kicad_dru",
        "(version 1)\n(rule \"HV\" (constraint clearance (min 2mm)))\n",
    );
    s.write("b.kicad_prl", "{\"a\": 1}");
    let diff = s.ok(&["diff", "--agent"]);
    for line in [
        "~ net-class Default \"track width\" 0.2 > 0.25",
        "~ design-rules board \"min clearance\" 0.1 > 0.12",
        "~ design-rule HV rule",
    ] {
        assert!(diff.contains(line), "{line}: {diff}");
    }
    assert!(diff.contains(" metadata=2 "), "{diff}");
    s.write("b.kicad_pro", "{broken");
    assert!(s.ok(&["diff"]).contains("cannot be read"));
}

/// A few commits in which J1 moves, gets another name, and is mentioned by nets.
fn story() -> Sandbox {
    let s = repo();
    let mut b = board();
    b.parts[0].2 = 12.0;
    s.write("b.kicad_pcb", b.text());
    s.commit("move J1");
    b.width = 60.0;
    s.write("b.kicad_pcb", b.text());
    s.commit("larger board");
    b.parts[0].0 = "J7";
    s.write("b.kicad_pcb", b.text());
    s.commit("rename J1");
    b.parts[0].4 = 180;
    b.parts.push(("J1", "id-new", 5.0, 25.0, 0, "F.Cu"));
    s.write("b.kicad_pcb", b.text());
    s.commit("turn J7, add another J1");
    s
}

fn titles(log: &str) -> Vec<&str> {
    let commits = log.lines().filter(|l| !l.starts_with(' '));
    commits.map(|l| l.split_once("  ").unwrap().1).collect()
}

#[test]
fn log_follows_one_object() {
    let s = story();
    let log = s.ok(&["log", "--item", "J7"]);
    assert_eq!(
        titles(&log),
        ["turn J7, add another J1", "rename J1", "move J1", "first"],
        "{log}"
    );
    let log = s.ok(&["log", "--item", "J1"]);
    assert_eq!(
        titles(&log),
        ["turn J7, add another J1"],
        "the old J1 is J7 now: {log}"
    );
    let log = s.ok(&["log", "--rev", "HEAD~2", "--item", "J1"]);
    assert_eq!(titles(&log), ["move J1", "first"]);
    assert_eq!(titles(&s.ok(&["log", "-n", "1", "--item", "J7"])).len(), 1);
    let agent = s.ok(&["log", "--item", "J7", "--agent"]);
    assert!(
        agent.starts_with("log commits=4 ") && agent.lines().count() == 5,
        "{agent}"
    );
    assert!(s.fails(&["log", "--item", "X9"]).contains("no commit"));
}

#[test]
fn blame_names_the_commit_behind_each_field() {
    let s = story();
    let blame = s.ok(&["blame", "b.kicad_pcb", "--item", "J7"]);
    let line = |field: &str| {
        let found = blame.lines().find(|l| l.trim_start().starts_with(field));
        found
            .unwrap_or_else(|| panic!("{field}: {blame}"))
            .to_owned()
    };
    assert!(line("name").ends_with("  rename J1"));
    assert!(line("position").ends_with("  move J1"));
    assert!(line("rotation").ends_with("  turn J7, add another J1"));
    assert!(line("value").ends_with("  first"));
    let net = s.ok(&["blame", "b.kicad_pcb", "--net", "SIG"]);
    let pins: Vec<&str> = net
        .lines()
        .filter(|l| l.contains("J1.2") || l.contains("R1.2"))
        .collect();
    assert!(
        pins[0].ends_with("  turn J7, add another J1") && pins[1].ends_with("  first"),
        "{net}"
    );
    let json = s.ok(&["blame", "b.kicad_pcb", "--item", "J7", "--json"]);
    let json: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(json["objects"][0]["fields"][0]["title"], "rename J1");
    assert!(
        s.fails(&["blame", "b.kicad_pcb", "--item", "X9"])
            .contains("X9")
    );
    assert!(
        s.fails(&["blame", "nothing", "--item", "J1"])
            .contains("nothing")
    );
}

/// The gate: rebuilding the index gives the same answers as before, and a lost
/// or damaged index does no harm.
#[test]
fn the_index_can_always_be_rebuilt() {
    let s = story();
    let ask = || {
        [
            s.ok(&["log", "--item", "J7", "--json"]),
            s.ok(&["log", "--net", "GND", "--json"]),
            s.ok(&["blame", "b.kicad_pcb", "--item", "J7"]),
            s.ok(&["show", "--all"]),
        ]
    };
    let before = ask();
    let dir = s.path(".antara/history");
    let entries = || std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path());
    assert_eq!(
        entries().count(),
        5,
        "every commit was indexed when it was made"
    );
    assert_eq!(s.ok(&["index", "rebuild"]), "Indexed 5 commits\n");
    assert_eq!(entries().count(), 5);
    assert_eq!(ask(), before);
    for path in entries() {
        std::fs::write(path, "damaged").unwrap();
    }
    assert_eq!(ask(), before);
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(ask(), before);
    s.ok(&["gc", "--prune"]);
    assert_eq!(ask(), before);
}

#[test]
fn a_damaged_parse_cache_does_no_harm() {
    let dir = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../antara-kicad/fixtures/esp32-gateway/"
    );
    let text = std::fs::read_to_string(format!("{dir}kicad10.kicad_pcb")).unwrap();
    let s = Sandbox::new();
    s.write("b.kicad_pcb", &text);
    s.commit("first");
    s.write("b.kicad_pcb", text.replace("\"GND1\"", "\"GND9\""));
    let diff = s.ok(&["diff", "--all"]);
    assert!(diff.contains("GND9") && !diff.contains("added"), "{diff}");
    let cache = s.path(".antara/cache/board-1");
    let entries = || {
        std::fs::read_dir(&cache)
            .unwrap()
            .map(|e| e.unwrap().path())
    };
    assert_eq!(entries().count(), 2);
    assert_eq!(s.ok(&["diff", "--all"]), diff);
    for path in entries() {
        std::fs::write(path, "damaged").unwrap();
    }
    assert_eq!(s.ok(&["diff", "--all"]), diff);
    s.ok(&["gc"]);
    assert_eq!(entries().count(), 1, "only committed versions stay");
}

/// Stands in for kicad-cli: draws the positions it finds in the file.
#[cfg(unix)]
const FAKE_KICAD: &str = r#"#!/bin/sh
for last; do :; done
while [ $# -gt 0 ]; do [ "$1" = -o ] && out="$2"; shift; done
[ -d "$out" ] && out="$out/sheet.svg"
{
  echo '<svg xmlns="http://www.w3.org/2000/svg" width="100mm" height="80mm" viewBox="0 0 100 80">'
  echo "<title>drawn at $$</title><!--"
  grep -o 'at [0-9. ]*' "$last"
  echo '--></svg>'
} > "$out"
"#;

#[cfg(unix)]
#[test]
fn visual_diff_writes_images() {
    use std::os::unix::fs::PermissionsExt;
    let s = repo();
    let tools = tempfile::tempdir().unwrap();
    let kicad = tools.path().join("kicad-cli");
    std::fs::write(&kicad, FAKE_KICAD).unwrap();
    std::fs::set_permissions(&kicad, PermissionsExt::from_mode(0o755)).unwrap();
    let run = |args: &[&str]| {
        let mut command = s.command(args);
        let out = command.env("ANTARA_KICAD_CLI", &kicad).output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    assert_eq!(
        run(&["diff", "--visual"]),
        "No schematic or board changed\n"
    );
    let mut new = board();
    new.parts[0].2 = 12.0;
    s.write("b.kicad_pcb", new.text());
    let out = run(&["diff", "--visual"]);
    assert!(
        out.contains("F_Cu.overlay.svg") && out.contains("index.html"),
        "{out}"
    );
    let read = |name: &str| String::from_utf8(s.read(&format!(".antara/visual/{name}"))).unwrap();
    let overlay = read("images/b.kicad_pcb/F_Cu.overlay.svg");
    assert!(overlay.contains("at 10 10") && overlay.contains("at 12 10"));
    assert!(
        overlay.contains("viewBox=\"-3.0000 -3.0000 56.0000 36.0000\""),
        "cropped to the board"
    );
    assert!(read("index.html").contains("images/b.kicad_pcb/F_Cu.before.svg"));
    assert!(!s.exists(".antara/visual/work"));
    // A directory with anything else in it is left alone.
    s.write("docs/index.html", "mine");
    let mut taken = s.command(&["diff", "--visual", "--out", "docs"]);
    let out = taken.env("ANTARA_KICAD_CLI", &kicad).output().unwrap();
    assert!(
        String::from_utf8(out.stderr)
            .unwrap()
            .contains("has other files in it")
    );
    assert_eq!(s.read("docs/index.html"), b"mine");
    // Old images go when it is used again.
    run(&["diff", "--visual", "--out", "new"]);
    s.write("new/images/old.svg", "x");
    run(&["diff", "--visual", "--out", "new"]);
    assert!(s.exists("new/index.html") && !s.exists("new/images/old.svg"));

    let mut missing = s.command(&["diff", "--visual"]);
    let out = missing
        .env("ANTARA_KICAD_CLI", "/nonexistent/kicad-cli")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8(out.stderr)
            .unwrap()
            .contains("needs KiCad 8")
    );
}

/// Boards from before KiCad 6 have zones without an ID of their own.
#[test]
fn objects_without_an_id_keep_apart() {
    let zone = |net: &str, clearance: &str| {
        format!(
            "(zone (net 1) (net_name \"{net}\") (layer \"B.Cu\") (tstamp 0) \
             (connect_pads (clearance {clearance})) (polygon (pts (xy 0 0) (xy 9 0) (xy 9 9))))\n"
        )
    };
    let with = |zones: &[String]| {
        let text = board().text();
        format!("{}{})\n", text.strip_suffix(")\n").unwrap(), zones.concat())
    };
    let (a, b, c) = (zone("A", "0.1"), zone("B", "0.1"), zone("C", "0.1"));
    let s = Sandbox::new();
    s.write("b.kicad_pcb", with(&[a.clone(), b.clone(), c]));
    s.commit("first");
    s.write("b.kicad_pcb", with(&[b, zone("C", "0.2")]));
    let diff = s.ok(&["diff", "--agent"]);
    let expected = "@ b.kicad_pcb\n- zone \"A on B.Cu\" \"40.5 mm²\"\n\
                    ~ zone \"C on B.Cu\" clearance 0.1 > 0.2 probable\n";
    assert!(diff.contains(expected), "{diff}");
}

#[test]
fn settings_that_change_copper() {
    let s = repo();
    let text = board().text();
    let change = |from: &str, to: &str| {
        let new = text.replacen(from, to, 1);
        assert_ne!(new, text, "{from}");
        s.write("b.kicad_pcb", new);
        s.ok(&["diff", "--agent"])
    };
    let found = change("(fill yes", "(fill yes (mode hatch) (hatch_gap 2)");
    assert!(found.contains("fill solid > hatched"), "{found}");
    assert!(change("(fill yes", "(fill").contains("filled yes > no"));
    let found = change(
        "(thermal_gap 0.5)",
        "(thermal_gap 0.5) (thermal_bridge_width 0.4)",
    );
    assert!(found.contains("\"thermal width\" 0 > 0.4"), "{found}");
    let found = change(
        "(property \"Reference\"",
        "(clearance 0.5) (property \"Reference\"",
    );
    assert!(found.contains("~ J1 clearance none > 0.5"), "{found}");
}

/// Automatic names move from net to net when parts go.
#[test]
fn a_net_that_takes_the_name_of_another() {
    let (first, second) = ("Net-(J1-Pad1)", "Net-(R1-Pad1)");
    let mut old = board();
    old.nets = [first, second];
    old.tracks = vec![
        (first, 9.0, 10.0, 9.0, 20.0),
        (second, 11.0, 10.0, 29.0, 10.0),
    ];
    let s = Sandbox::new();
    s.write("b.kicad_pcb", old.text());
    s.commit("first");
    old.nets = ["", first];
    old.tracks = vec![(first, 11.0, 10.0, 29.0, 10.0)];
    s.write("b.kicad_pcb", old.text());
    let diff = s.ok(&["diff", "--agent"]);
    assert!(
        diff.contains(&format!("- routing {first} \"1 tracks, 10.0 mm, 0 vias\"")),
        "{diff}"
    );
    assert!(
        !diff.contains("pieces"),
        "the track that is left did not move: {diff}"
    );
}

/// A version that cannot be read must not leave a hole in the history.
#[test]
fn history_continues_after_a_damaged_commit() {
    let s = repo();
    s.write("b.kicad_pcb", "(kicad_pcb (");
    s.commit("damaged");
    s.write("b.kicad_pcb", "(kicad_pcb ((");
    s.commit("still damaged");
    let mut b = board();
    b.parts[0].2 = 12.0;
    s.write("b.kicad_pcb", b.text());
    s.commit("repaired and moved");
    let blame = s.ok(&["blame", "b.kicad_pcb", "--item", "J1"]);
    let ends = |field: &str, title: &str| {
        blame
            .lines()
            .any(|l| l.trim_start().starts_with(field) && l.ends_with(title))
    };
    assert!(
        ends("position", "  repaired and moved") && ends("value", "  first"),
        "{blame}"
    );
    assert_eq!(
        titles(&s.ok(&["log", "--item", "J1"])),
        ["repaired and moved", "first"]
    );
}

#[test]
fn blame_of_a_net_follows_renamed_parts() {
    let s = Sandbox::new();
    let mut b = board();
    b.parts.remove(0);
    s.write("b.kicad_pcb", b.text());
    s.commit("without J1");
    s.write("b.kicad_pcb", board().text());
    s.commit("add J1");
    let mut b = board();
    b.parts[0].0 = "J7";
    s.write("b.kicad_pcb", b.text());
    s.commit("rename J1");
    let blame = s.ok(&["blame", "b.kicad_pcb", "--net", "SIG"]);
    let pin = |name: &str| blame.lines().find(|l| l.contains(name)).unwrap();
    assert!(pin("J7.2").ends_with("  add J1"), "{blame}");
    assert!(pin("R1.2").ends_with("  without J1"), "{blame}");
}

#[test]
fn plain_log_has_all_formats() {
    let s = repo();
    let json: Value = serde_json::from_str(&s.ok(&["log", "--json"])).unwrap();
    assert_eq!(json["commits"][0]["title"], "first");
    let agent = s.ok(&["log", "--agent"]);
    assert!(
        agent.starts_with("log commits=1\n") && agent.ends_with(" Asha first\n"),
        "{agent}"
    );
    assert_eq!(
        s.command(&["log", "--all"]).output().unwrap().status.code(),
        Some(2)
    );
}

#[test]
fn the_order_of_custom_rules_matters() {
    let rule = |name: &str| format!("(rule {name} (constraint clearance (min 1mm)))\n");
    let s = Sandbox::new();
    s.write(
        "b.kicad_dru",
        format!("(version 1)\n{}{}", rule("a"), rule("b")),
    );
    s.commit("first");
    s.write(
        "b.kicad_dru",
        format!("(version 1)\n{}{}", rule("b"), rule("a")),
    );
    assert!(
        s.ok(&["diff"]).contains("order reordered"),
        "{}",
        s.ok(&["diff"])
    );
    s.write(
        "b.kicad_dru",
        format!("(version 1)\n{}{}{}", rule("a"), rule("c"), rule("b")),
    );
    assert!(!s.ok(&["diff"]).contains("order"));
}

/// Diffs the plain board against one with `more` at the end, or `old` with
/// `new` in that place.
fn extra(old: &'static str, new: &'static str) -> String {
    let s = Sandbox::new();
    let with = |extra| Board { extra, ..board() }.text();
    s.write("b.kicad_pcb", with(old));
    s.commit("first");
    s.write("b.kicad_pcb", with(new));
    s.ok(&["diff", "--agent"])
}

#[test]
fn details_of_copper_are_compared() {
    // A cut-out in a plane.
    let s = repo();
    let hole = "(xy 0 10))) (polygon (pts (xy 1 1) (xy 2 1) (xy 2 2) (xy 1 2)))";
    s.write(
        "b.kicad_pcb",
        board().text().replacen("(xy 0 10)))", hole, 1),
    );
    let found = s.ok(&["diff", "--agent"]);
    assert!(
        found.contains("~ zone \"GND on B.Cu\" area 50 > 49"),
        "{found}"
    );

    let found = extra(
        "(gr_poly (pts (xy 1 1) (xy 2 1) (xy 2 2)) (layer \"F.Cu\") (net 1) (uuid \"g\"))",
        "(gr_poly (pts (xy 1 1) (xy 2 1) (xy 2 2)) (layer \"F.Cu\") (net 2) (uuid \"g\"))",
    );
    assert!(
        found.contains("~ drawing \"drawings on copper\" 1"),
        "{found}"
    );
    let found = extra(
        "",
        "(gr_line (start 1 1) (end 2 2) (layers \"F.Cu\" \"F.Mask\") (uuid \"g\"))",
    );
    assert!(
        found.contains("~ drawing \"drawings on copper\" 1"),
        "{found}"
    );
    let found = extra(
        "(gr_text_box \"a\" (start 1 1) (end 5 5) (layer \"F.SilkS\") (uuid \"g\"))",
        "(gr_text_box \"a\" (start 2 1) (end 6 5) (layer \"F.SilkS\") (uuid \"g\"))",
    );
    assert!(
        found.contains("\"texts and graphics\"") || found.contains(" cosmetic=1 "),
        "{found}"
    );

    const VIA: &str = "(via (at 5 5) (size 0.8) (drill 0.4) (layers \"F.Cu\" \"B.Cu\") (net 1))";
    let found = extra(
        VIA,
        "(via (at 5 5) (size 0.8) (drill 0.4) (layers \"F.Cu\" \"B.Cu\") (net 1) \
         (remove_unused_layers))",
    );
    assert!(found.contains("~ routing GND pieces -1 +1"), "{found}");
    let found = extra(
        VIA,
        "(via (at 5 5) (size 0.8) (drill 0.4) (layers \"F.Cu\" \"B.Cu\") (net 1) \
         (padstack (mode front_inner_back) (layer \"Inner\" (size 0.5))))",
    );
    assert!(found.contains("~ routing GND pieces -1 +1"), "{found}");
}

/// KiCad stores the corners of such a zone as positions on the board.
#[test]
fn a_zone_in_a_footprint_moves_with_it() {
    let text = |x: f64, turn: i32, corners: &str| {
        let mut b = board();
        (b.parts[0].2, b.parts[0].4) = (x, turn);
        let zone = format!(
            "(zone (layer \"F.Cu\") (uuid \"k\") (keepout (tracks not_allowed)) \
             (polygon (pts {corners})))\n(property \"Reference\" \"J1\""
        );
        b.text()
            .replacen("(property \"Reference\" \"J1\"", &zone, 1)
    };
    let s = Sandbox::new();
    s.write(
        "b.kicad_pcb",
        text(10.0, 0, "(xy 10 10) (xy 12 10) (xy 12 11)"),
    );
    s.commit("first");
    // Moved by 2 mm, and turned by 90 degrees against the clock.
    s.write(
        "b.kicad_pcb",
        text(12.0, 90, "(xy 12 10) (xy 12 8) (xy 13 8)"),
    );
    let found = s.ok(&["diff", "--agent"]);
    assert!(found.contains(" functional=0 placement=2 "), "{found}");
    s.write(
        "b.kicad_pcb",
        text(10.0, 0, "(xy 10 10) (xy 12 10) (xy 12 12)"),
    );
    assert!(
        s.ok(&["diff", "--agent"])
            .contains("~ J1 \"copper drawings\"")
    );
}

/// "No design change" must only be said when it is true.
#[test]
fn unknown_changes_are_not_called_formatting() {
    let found = extra("", "(future_copper (strength 9))");
    assert!(
        !found.contains("formatting") && !found.contains("functional=0 "),
        "{found}"
    );
    let s = repo();
    let text = board().text();
    let (first, second) = ("(uuid \"id-j1\")", "(uuid \"id-j1\") (future 1)");
    s.write("b.kicad_pcb", text.replacen(first, second, 1));
    let diff = s.ok(&["diff"]);
    assert!(diff.contains("cannot explain"), "{diff}");
    s.write("b.kicad_pcb", text.replace(' ', "  "));
    assert!(s.ok(&["diff", "--all"]).contains("without a design change"));
}

#[test]
fn objects_that_share_a_name_keep_their_history() {
    let zone = |id: &str, clearance: &str| {
        format!(
            "(zone (net 2) (net_name \"SIG\") (layer \"F.Cu\") (uuid \"{id}\") \
             (connect_pads (clearance {clearance})) (polygon (pts (xy 0 0) (xy 9 0) (xy 9 9))))\n"
        )
    };
    let with = |zones: String| {
        let text = board().text();
        format!("{}{zones})\n", text.strip_suffix(")\n").unwrap())
    };
    let s = Sandbox::new();
    let commits = [
        ("one", zone("z1", "0.1")),
        ("edit", zone("z1", "0.2")),
        ("two", zone("z1", "0.2") + &zone("z2", "0.2")),
    ];
    for (title, zones) in commits {
        s.write("b.kicad_pcb", with(zones));
        s.commit(title);
    }
    let log = s.ok(&["log", "--item", "SIG on F.Cu"]);
    assert_eq!(titles(&log), ["two", "edit", "one"], "{log}");
}

#[test]
fn history_of_a_board_that_was_damaged_from_the_start() {
    let s = Sandbox::new();
    s.write("b.kicad_pcb", "(kicad_pcb (");
    s.commit("damaged");
    s.write("b.kicad_pcb", board().text());
    s.commit("repaired");
    assert_eq!(titles(&s.ok(&["log", "--item", "J1"])), ["repaired"]);
    assert!(
        s.ok(&["blame", "b.kicad_pcb", "--item", "J1"])
            .contains("  repaired")
    );
}

/// New references reach the board later than the schematic.
#[test]
fn blame_of_a_board_net_ignores_the_schematic() {
    let sch = |name: &str| {
        format!(
            "(kicad_sch (uuid \"r\") (symbol (lib_id \"x\") (uuid \"s\") \
             (property \"Reference\" \"{name}\")))"
        )
    };
    let s = Sandbox::new();
    s.write("b.kicad_pcb", board().text());
    s.write("b.kicad_sch", sch("R5"));
    s.commit("first");
    s.write("b.kicad_sch", sch("R1"));
    s.commit("schematic only");
    let mut b = board();
    b.parts[0].2 = 11.0;
    s.write("b.kicad_pcb", b.text());
    s.commit("board");
    let blame = s.ok(&["blame", "b.kicad_pcb", "--net", "SIG"]);
    let pin = blame.lines().find(|l| l.contains("R1.2"));
    assert!(pin.unwrap_or_default().ends_with("  first"), "{blame}");
}

#[test]
fn spellings_of_the_same_setting() {
    let via = |more: &'static str| -> &'static str {
        let via = "(via (at 5 5) (size 0.8) (drill 0.4) (layers \"F.Cu\" \"B.Cu\") (net 1)";
        format!("{via} {more})").leak()
    };
    for (a, b) in [
        ("", "(tenting (front none) (back none))"),
        ("(tenting front back)", "(tenting (front yes) (back yes))"),
        ("(remove_unused_layers)", "(remove_unused_layers yes)"),
    ] {
        let found = extra(via(a), via(b));
        assert!(!found.contains("routing"), "{a} {b}: {found}");
    }
    let found = extra(via(""), via("(tenting front)"));
    assert!(found.contains("~ routing GND pieces -1 +1"), "{found}");
}
