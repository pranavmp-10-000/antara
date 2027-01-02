//! Phase 3: explaining changes to schematics.
#![allow(clippy::unwrap_used)]

mod common;

use common::Sandbox;
use serde_json::Value;

/// Two resistors in a row between labels IN and OUT, joined by a wire.
///
/// Pins are 2.54 mm left and right of a symbol's centre.
struct Schematic {
    parts: Vec<(&'static str, &'static str, i32, i32)>,
    wires: Vec<[(i32, i32); 2]>,
    labels: Vec<(&'static str, i32, i32)>,
    generator: &'static str,
}

fn pair() -> Schematic {
    Schematic {
        parts: vec![("R12", "10k", 10, 10), ("R13", "1k", 20, 10)],
        wires: vec![[(12, 10), (18, 10)]],
        labels: vec![("IN", 8, 10), ("OUT", 22, 10)],
        generator: "eeschema",
    }
}

impl Schematic {
    fn text(&self) -> String {
        let mm = |n: i32| format!("{:.2}", f64::from(n) * 1.27);
        let pin = |n: i32, x: i32| {
            format!(
                "(pin passive line (at {} 0 0) (length 1.27) (name \"~\") (number \"{n}\"))",
                mm(x)
            )
        };
        let mut out = format!(
            "(kicad_sch (version 20250114) (generator \"{}\") (uuid \"root\") (paper \"A4\")\n\
             (lib_symbols (symbol \"Device:R\" (symbol \"R_1_1\" {} {})))\n",
            self.generator,
            pin(1, -2),
            pin(2, 2)
        );
        for (name, value, x, y) in &self.parts {
            out += &format!(
                "(symbol (lib_id \"Device:R\") (at {} {} 0) (unit 1) (uuid \"id-{name}\")\n\
                 (property \"Reference\" \"{name}\" (at 0 0 0))\n\
                 (property \"Value\" \"{value}\" (at 0 0 0))\n\
                 (property \"Footprint\" \"R_0402\" (at 0 0 0))\n\
                 (instances (project \"p\" (path \"/root\" (reference \"{name}\") (unit 1)))))\n",
                mm(*x),
                mm(*y)
            );
        }
        for (n, [a, b]) in self.wires.iter().enumerate() {
            let xy = |p: &(i32, i32)| format!("(xy {} {})", mm(p.0), mm(p.1));
            out += &format!("(wire (pts {} {}) (uuid \"w{n}\"))\n", xy(a), xy(b));
        }
        for (name, x, y) in &self.labels {
            out += &format!(
                "(label \"{name}\" (at {} {} 0) (uuid \"l-{name}\"))\n",
                mm(*x),
                mm(*y)
            );
        }
        out + ")\n"
    }
}

fn repo(sch: &Schematic) -> Sandbox {
    let s = Sandbox::new();
    s.write("main.kicad_sch", sch.text());
    s.commit("first");
    s
}

/// The "Try it" section of phase 3 in the roadmap.
#[test]
fn value_and_net_changes_show_and_a_move_does_not() {
    let s = repo(&pair());
    let mut sch = pair();
    sch.parts[0].1 = "4k7";
    // R12 and everything attached to it moves; R13 loses the label OUT.
    sch.parts[0].3 = 14;
    sch.wires = vec![[(12, 14), (12, 10)], [(12, 10), (18, 10)]];
    sch.labels[0].2 = 14;
    sch.labels[1].0 = "FB";
    s.write("main.kicad_sch", sch.text());
    let diff = s.ok(&["diff"]);
    let squash = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let (visible, hidden) = diff.split_once("  (").unwrap();
    // One pin is all that OUT and FB share, so they count as one renamed net.
    let renamed = "main.kicad_sch R12 value 10k → 4k7 net /FB renamed from /OUT";
    assert_eq!(squash(visible), renamed);
    assert!(hidden.contains("cosmetic not shown"), "{diff}");
    let status = s.ok(&["status"]);
    assert!(
        status.contains("M main.kicad_sch  (1 net, 1 symbol)"),
        "{status}"
    );
    assert!(s.ok(&["diff", "--all"]).contains("position"));
}

#[test]
fn a_pin_that_moves_to_another_net() {
    let mut sch = pair();
    sch.parts.push(("R14", "2k", 10, 20));
    sch.labels.push(("IN", 12, 20));
    let s = repo(&sch);
    sch.labels[2].0 = "OUT";
    s.write("main.kicad_sch", sch.text());
    let compact = s.ok(&["diff", "--agent"]);
    assert!(
        compact.contains("\n~ net /IN -R14.2\n~ net /OUT +R14.2\n"),
        "{compact}"
    );
    let item = s.ok(&["diff", "--agent", "--item", "R14"]);
    assert!(item.contains("net /IN"), "{item}");
    assert!(!s.ok(&["diff", "--agent", "--item", "R12"]).contains("net"));
    assert!(!s.ok(&["diff", "--agent", "--net", "/IN"]).contains("/OUT"));
}

#[test]
fn moving_only_is_cosmetic() {
    let s = repo(&pair());
    let mut sch = pair();
    for part in &mut sch.parts {
        part.3 += 5;
    }
    sch.wires[0] = [(12, 15), (18, 15)];
    sch.labels.iter_mut().for_each(|l| l.2 += 5);
    s.write("main.kicad_sch", sch.text());
    assert_eq!(
        s.ok(&["diff"]),
        "main.kicad_sch\n  (5 cosmetic not shown; use --all)\n"
    );
    assert!(s.ok(&["status"]).contains("(only cosmetic)"));
}

#[test]
fn saving_again_is_not_a_design_change() {
    let s = repo(&pair());
    s.write("main.kicad_sch", pair().text().replace('\n', "\n\t"));
    assert!(s.ok(&["status"]).contains("(no design change)"));
    assert!(
        s.ok(&["diff", "--all"])
            .contains("saved again without a design change")
    );
    let sch = Schematic {
        generator: "other",
        ..pair()
    };
    s.write("main.kicad_sch", sch.text());
    assert!(s.ok(&["status"]).contains("(only metadata)"));
}

#[test]
fn bom_diff_lists_parts_and_quantities() {
    let s = repo(&pair());
    let mut sch = pair();
    sch.parts[0].1 = "1k";
    sch.parts.push(("R9", "1k", 40, 40));
    s.write("main.kicad_sch", sch.text());
    let bom = s.ok(&["bom", "diff"]);
    let squashed = bom.split_whitespace().collect::<Vec<_>>().join(" ");
    let expected = "main.kicad_sch R9 added (1k, R_0402) R12 value 10k → 1k Quantities \
                    1 → 0 10k R_0402 1 → 3 1k R_0402";
    assert_eq!(squashed, expected);
    let json: Value = serde_json::from_str(&s.ok(&["bom", "diff", "--json"])).unwrap();
    assert_eq!(json["quantities"][1]["new"], 3);
    let compact = s.ok(&["bom", "diff", "--agent"]);
    assert!(compact.contains("\nqty 1k R_0402 1 > 3\n"), "{compact}");
}

#[test]
fn json_has_every_record() {
    let s = repo(&pair());
    let mut sch = pair();
    sch.parts[0].1 = "4k7";
    sch.parts[1].3 = 11;
    s.write("main.kicad_sch", sch.text());
    let json: Value = serde_json::from_str(&s.ok(&["diff", "--json"])).unwrap();
    assert_eq!(json["schema"], 1);
    let records = json["records"].as_array().unwrap();
    let find = |field: &str| records.iter().find(|r| r["field"] == field).unwrap();
    let value = find("value");
    assert_eq!(value["name"], "R12");
    assert_eq!(
        (&value["old"], &value["new"]),
        (&"10k".into(), &"4k7".into())
    );
    assert_eq!(find("position")["class"], "cosmetic");
    assert_eq!(find("position")["new"]["y_mm"], 13.97);
    // `--format` and the environment choose the same thing.
    let mut command = s.command(&["diff"]);
    let out = command.env("ANTARA_FORMAT", "json").output().unwrap();
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        s.ok(&["diff", "--format", "json"])
    );
}

#[test]
fn output_can_be_limited_and_continued() {
    let s = Sandbox::new();
    s.write("main.kicad_sch", pair().text());
    s.commit("first");
    let mut sch = pair();
    for n in 0..40 {
        let name: &'static str = format!("R{}", 100 + n).leak();
        sch.parts.push((name, "1k", 100, 100 + 10 * n));
    }
    s.write("main.kicad_sch", sch.text());
    let all = s.ok(&["diff", "--agent"]);
    let mut lines: Vec<String> = Vec::new();
    let mut skip = 0;
    loop {
        let args = [
            "diff",
            "--agent",
            "--max-tokens",
            "100",
            "--skip",
            &skip.to_string(),
        ];
        let part = s.ok(&args);
        assert!(part.len() < 420, "{}", part.len());
        let mut part: Vec<&str> = part.lines().collect();
        let cut = part.pop_if(|l| l.starts_with("cut: "));
        lines.extend(
            part.iter()
                .skip(usize::from(skip > 0))
                .map(|l| l.to_string()),
        );
        match cut {
            Some(cut) => skip = cut.rsplit(' ').next().unwrap().parse().unwrap(),
            None => break,
        }
    }
    assert_eq!(lines.join("\n") + "\n", all);
}

#[test]
fn stat_context_and_show() {
    let s = repo(&pair());
    let mut sch = pair();
    sch.parts[0].1 = "4k7";
    s.write("main.kicad_sch", sch.text());
    s.write("notes.txt", "x");
    assert_eq!(s.ok(&["diff", "--stat"]), "main.kicad_sch: 1 functional\n");
    let context = s.ok(&["context"]);
    assert!(context.starts_with("on main ") && context.contains("unstaged=1 untracked=1"));
    assert!(
        context.contains("\nM main.kicad_sch functional=1\n"),
        "{context}"
    );
    s.commit("second");
    assert!(s.ok(&["show"]).contains("R12  value 10k → 4k7"));
    let first = s.ok(&["show", "HEAD~1"]);
    assert!(first.contains("added with 3 nets, 2 symbols"), "{first}");
    assert!(s.ok(&["show", "--all", "HEAD~1"]).contains("R13"));
}

#[test]
fn unreadable_and_unknown_files_are_reported() {
    let s = repo(&pair());
    s.write("part.sldprt", "v1");
    s.commit("part");
    s.write("part.sldprt", "v2, longer");
    s.write("main.kicad_sch", "(kicad_sch (");
    let diff = s.ok(&["diff"]);
    assert!(
        diff.contains("cannot be read as a design: S-expression: unclosed list"),
        "{diff}"
    );
    assert!(diff.contains("content 2 bytes → 10 bytes"), "{diff}");
    s.commit("broken files can be committed");
    s.ok(&["fsck"]);
}

/// Nets of a design change although only a lower sheet was edited.
#[test]
fn nets_of_a_hierarchy() {
    let s = Sandbox::new();
    let fixtures = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../antara-kicad/fixtures/probe/"
    );
    let read = |name: &str| std::fs::read_to_string(format!("{fixtures}{name}")).unwrap();
    s.write("hw/probe.kicad_sch", read("probe.kicad_sch"));
    s.write("hw/child.kicad_sch", read("child.kicad_sch"));
    s.commit("first");
    s.write(
        "hw/child.kicad_sch",
        read("child.kicad_sch").replace("\"D0\"", "\"D1\""),
    );
    let diff = s.ok(&["diff"]);
    // The sheet is used twice, so two nets of the design change.
    for net in ["net /BUS5", "net /BUS9"] {
        assert!(diff.contains(net), "{net}: {diff}");
    }
    let child = "hw/child.kicad_sch\n  nets  3 changed in hw/probe.kicad_sch\n  (1 cosmetic";
    assert!(diff.starts_with(child), "{diff}");
    let status = s.ok(&["status"]);
    for words in [
        "M hw/child.kicad_sch  (3 nets of hw/probe.kicad_sch)\n",
        "hw/probe.kicad_sch as a whole: 3 nets\n",
    ] {
        assert!(status.contains(words), "{words}: {status}");
    }
    // Asking for the sheet alone must not lose what its edit did.
    assert_eq!(s.ok(&["diff", "--file", "hw/child.kicad_sch"]), diff);
    let only = ["diff", "--class", "functional", "--file"];
    let functional = s.ok(&[&only[..], &["hw/child.kicad_sch"]].concat());
    assert!(functional.contains("net /BUS5"), "{functional}");
    let compact = s.ok(&["diff", "--agent", "--file", "hw/child.kicad_sch"]);
    assert!(
        compact.contains("\n~ nets 3 in hw/probe.kicad_sch\n"),
        "{compact}"
    );
    let json = s.ok(&["diff", "--json", "--file", "hw/child.kicad_sch"]);
    let json: Value = serde_json::from_str(&json).unwrap();
    let records = json["records"].as_array().unwrap();
    let nets = records.iter().find(|r| r["field"] == "nets").unwrap();
    assert_eq!(nets["name"], "hw/probe.kicad_sch");
    assert_eq!(nets["new"].as_array().unwrap().len(), 3);
    s.commit("second");
    assert!(s.ok(&["show"]).contains("nets  3 changed in "));
}

/// A root with the sheets a and b, each with two parts and a global label at
/// either end.
fn two_sheets() -> Sandbox {
    let sheet = |name: &str, y: i32| {
        format!(
            "(sheet (at 50 {y}) (size 20 20) (uuid \"s-{name}\") \
             (property \"Sheetname\" \"{name}\") (property \"Sheetfile\" \"{name}.kicad_sch\"))\n"
        )
    };
    let root = format!(
        "(kicad_sch (version 20250114) (uuid \"top\") (paper \"A4\")\n{}{})\n",
        sheet("a", 20),
        sheet("b", 60)
    );
    let s = Sandbox::new();
    s.write("top.kicad_sch", root);
    s.write("a.kicad_sch", sub_sheet("a", "A_IN", 22));
    s.write("b.kicad_sch", sub_sheet("b", "B_IN", 22));
    s.commit("first");
    s
}

/// Sheet `id` with its first label called `label` and its second at column `out`.
fn sub_sheet(id: &str, label: &'static str, out: i32) -> String {
    let mut sch = pair();
    sch.labels = vec![(label, 8, 10), ("OUT", out, 10)];
    sch.text()
        .replace("(label ", "(global_label ")
        .replace("\"id-R", &format!("\"{id}-R"))
        .replace("\"R12\"", &format!("\"R12{id}\""))
        .replace("\"R13\"", &format!("\"R13{id}\""))
}

/// Only the sheets that took part in a net change are blamed for it.
#[test]
fn net_changes_are_told_apart_by_sheet() {
    let s = two_sheets();
    // One sheet renames a net; in the other a label moves along with a wire.
    s.write("a.kicad_sch", sub_sheet("a", "A_NEW", 22));
    let moved = sub_sheet("b", "B_IN", 24).replace(
        "(wire ",
        "(wire (pts (xy 27.94 12.70) (xy 30.48 12.70)) (uuid \"more\"))\n(wire ",
    );
    s.write("b.kicad_sch", &moved);
    let status = s.ok(&["status"]);
    assert!(
        status.contains("M a.kicad_sch  (1 net of top.kicad_sch)")
            && status.contains("M b.kicad_sch  (only cosmetic)"),
        "{status}"
    );
    let b = s.ok(&["diff", "--file", "b.kicad_sch"]);
    assert!(!b.contains("net"), "{b}");

    // Each sheet changes a net of its own, and shows only that one.
    s.write("b.kicad_sch", sub_sheet("b", "B_NEW", 22));
    let a = s.ok(&["diff", "--file", "a.kicad_sch"]);
    assert!(a.contains("net A_NEW"), "{a}");
    assert!(!a.contains("B_NEW"), "{a}");
    let b = s.ok(&["diff", "--file", "b.kicad_sch"]);
    assert!(b.contains("B_NEW") && !b.contains("A_NEW"), "{b}");
}

/// `log` limited to a sheet finds the net changes that the sheet made, and
/// follows a net through changes that others made.
#[test]
fn log_of_a_net_in_a_child_sheet() {
    let s = two_sheets();
    let write = |id: &str, label: &'static str, out: i32| {
        s.write(&format!("{id}.kicad_sch"), sub_sheet(id, label, out));
    };
    // Both sheets join SHARED, each in a commit of its own.
    write("a", "SHARED", 22);
    s.commit("a joins");
    write("b", "SHARED", 22);
    s.commit("b joins");
    // Only the drawing of a changes here.
    let text = sub_sheet("a", "SHARED", 22);
    s.write(
        "a.kicad_sch",
        text.replace("(paper \"A4\")", "(paper \"A3\")"),
    );
    s.commit("a paper");
    let titles = |args: &[&str]| -> Vec<String> {
        let out = s.ok(&[&["log", "--json"], args].concat());
        let json: Value = serde_json::from_str(&out).unwrap();
        let commits = json["commits"].as_array().unwrap();
        let title = |c: &Value| c["title"].as_str().unwrap().to_owned();
        commits.iter().map(title).collect()
    };
    // It was called A_IN at first.
    let all = ["b joins", "a joins", "first"];
    assert_eq!(titles(&["--net", "SHARED"]), all);
    assert_eq!(
        titles(&["a.kicad_sch", "--net", "SHARED"]),
        ["a joins", "first"]
    );
    assert_eq!(titles(&["b.kicad_sch", "--net", "SHARED"]), ["b joins"]);
    // The part itself came first; then its net changed.
    let item = ["a.kicad_sch", "--item", "R12a"];
    assert_eq!(titles(&item), ["a joins", "first"]);
    let text = s.ok(&["log", "a.kicad_sch", "--item", "R12a"]);
    assert!(text.contains("net SHARED"), "{text}");
    // A net that came with the sheet.
    assert_eq!(
        titles(&["b.kicad_sch", "--net", "B_IN"]),
        ["b joins", "first"]
    );
}

/// A sheet that is added or removed as a whole takes its net changes along.
#[test]
fn net_changes_of_sheets_that_come_and_go() {
    let s = two_sheets();
    let with_b = String::from_utf8(s.read("top.kicad_sch")).unwrap();
    let sheet_b = s.read("b.kicad_sch");
    let at = with_b.find("(sheet (at 50 60)").unwrap();
    s.write("top.kicad_sch", format!("{})\n", &with_b[..at]));
    std::fs::remove_file(s.path("b.kicad_sch")).unwrap();
    let only_b = ["diff", "--file", "b.kicad_sch"];
    let gone = s.ok(&only_b);
    assert!(gone.contains("deleted with 2 symbols"), "{gone}");
    assert!(
        gone.contains("net B_IN") && gone.contains("net OUT"),
        "{gone}"
    );
    // The other sheet did nothing.
    let a = s.ok(&["diff", "--file", "a.kicad_sch"]);
    assert!(!a.contains("net "), "{a}");
    s.commit("b goes");

    // `b` is in no design now, but its history is.
    let log = |args: &[&str]| s.ok(&[&["log", "b.kicad_sch"], args].concat());
    for args in [["--net", "OUT"], ["--item", "R13b"]] {
        let out = log(&args);
        assert!(out.contains("b goes") && out.contains("first"), "{out}");
        assert_eq!(out.matches("net OUT").count(), 2, "{out}");
    }

    s.write("top.kicad_sch", with_b);
    s.write("b.kicad_sch", sheet_b);
    s.ok(&["add", "."]);
    let came = s.ok(&only_b);
    assert!(came.contains("added with 2 symbols"), "{came}");
    assert!(
        came.contains("net B_IN") && came.contains("net OUT"),
        "{came}"
    );
}

/// Two sheets connect the same nets, so taking back either edit changes nothing.
#[test]
fn a_net_change_made_twice_belongs_to_both_sheets() {
    let s = two_sheets();
    for id in ["a", "b"] {
        // Ties the nets X and Y together.
        let tie = "(global_label \"X\" (at 100 100 0) (uuid \"x\"))\n\
                   (global_label \"Y\" (at 100 100 0) (uuid \"y\"))\n(wire ";
        let name = if id == "a" { "X" } else { "Y" };
        let text = sub_sheet(id, name, 22);
        s.write(&format!("{id}.kicad_sch"), &text);
        s.commit(id);
        s.write(&format!("{id}.tied"), text.replacen("(wire ", tie, 1));
    }
    for id in ["a", "b"] {
        s.write(&format!("{id}.kicad_sch"), s.read(&format!("{id}.tied")));
    }
    let status = s.ok(&["status"]);
    for id in ["a", "b"] {
        let words = format!("M {id}.kicad_sch  (2 nets of top.kicad_sch)");
        assert!(status.contains(&words), "{words}: {status}");
    }
}

fn fixture(name: &str) -> String {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../antara-kicad/fixtures/");
    std::fs::read_to_string(format!("{dir}{name}")).unwrap()
}

/// New references change the automatic names of nets, but connect nothing.
#[test]
fn renumbering_parts_does_not_change_nets() {
    let s = Sandbox::new();
    let old = fixture("esp32-poe/M1.kicad_sch");
    s.write("a.kicad_sch", &old);
    s.commit("first");
    let swapped = old
        .replace("\"C10\"", "\"X\"")
        .replace("\"C12\"", "\"C10\"");
    s.write("a.kicad_sch", swapped.replace("\"X\"", "\"C12\""));
    let diff = s.ok(&["diff"]);
    assert!(
        diff.contains("C10  renamed from C12") && !diff.contains("net "),
        "{diff}"
    );
}

/// What one side cannot read must not look deleted.
#[test]
fn an_unreadable_sheet_does_not_invent_changes() {
    let s = Sandbox::new();
    s.write("probe.kicad_sch", fixture("probe/probe.kicad_sch"));
    s.write("child.kicad_sch", fixture("probe/child.kicad_sch"));
    s.commit("first");
    for damaged in ["child.kicad_sch", "probe.kicad_sch"] {
        s.write(damaged, "<<<<<<< ours");
        let diff = s.ok(&["diff"]);
        assert!(
            diff.contains(&format!("nets  not compared: {damaged} cannot be read")),
            "{diff}"
        );
        assert!(!diff.contains("  net /"), "{diff}");
        let bom = s.ok(&["bom", "diff"]);
        assert!(
            bom.starts_with("warning: ") && !bom.contains("deleted"),
            "{bom}"
        );
        s.ok(&["restore", "."]);
    }
}

#[test]
fn net_class_areas_are_compared() {
    let area =
        |x: i32| format!("(rule_area (polyline (pts (xy {x} 0) (xy 9 9)) (uuid \"poly{x}\")))\n");
    let with = |areas: &[i32]| {
        let text = pair().text();
        let areas: String = areas.iter().map(|x| area(*x)).collect();
        format!("{}{areas})\n", text.strip_suffix(")\n").unwrap())
    };
    let s = Sandbox::new();
    s.write("a.kicad_sch", with(&[1, 2, 3]));
    s.commit("first");
    s.write("a.kicad_sch", with(&[2, 3]));
    let diff = s.ok(&["diff"]);
    assert!(diff.contains("1 rule areas changed"), "{diff}");
}

/// KiCad 10 keeps bus aliases in the project file.
#[test]
fn a_bus_alias_in_the_project_file_changes_nets() {
    let project =
        |members: &str| format!("{{\"schematic\": {{\"bus_aliases\": {{\"MEM\": [{members}]}}}}}}");
    let sheet = |name: &str, x: i32, y: i32| {
        format!(
            "(sheet (at {x} {y}) (size 10 10) (uuid \"s-{name}\")\n\
             (property \"Sheetname\" \"{name}\") (property \"Sheetfile\" \"child.kicad_sch\")\n\
             (pin \"{{MEM}}\" input (at {x} {y} 0) (uuid \"p-{name}\")))\n"
        )
    };
    let mut child = pair();
    child.labels = vec![("A", 8, 10)];
    let child = child.text();
    let hier = "(hierarchical_label \"{MEM}\" (at 100 100 0) (uuid \"h\")))\n";
    let child = format!("{}{hier}", child.strip_suffix(")\n").unwrap());
    let bus = "(bus (pts (xy 50 50) (xy 50 90)) (uuid \"b\"))\n";
    let mut root = pair();
    (root.parts, root.wires, root.labels) = (vec![], vec![], vec![]);
    let root = root.text();
    let root = root.strip_suffix(")\n").unwrap();
    let root = format!(
        "{root}{}{}{bus})\n",
        sheet("one", 50, 50),
        sheet("two", 50, 90)
    );

    let s = Sandbox::new();
    s.write("p.kicad_sch", root);
    s.write("child.kicad_sch", child);
    s.write("p.kicad_pro", project("\"B\""));
    s.commit("first");
    s.write("p.kicad_pro", project("\"A\", \"B\""));
    let diff = s.ok(&["diff"]);
    assert!(diff.contains("p.kicad_sch\n  net "), "{diff}");
}

#[test]
fn a_renamed_net_can_be_followed() {
    let mut sch = pair();
    sch.parts.push(("R14", "2k", 10, 20));
    sch.parts.push(("R15", "2k", 10, 30));
    sch.labels
        .extend([("SDA", 12, 20), ("SDA", 12, 30), ("SDA", 8, 30)]);
    let s = repo(&sch);
    for label in &mut sch.labels[2..] {
        label.0 = "I2C";
    }
    sch.labels.pop();
    s.write("main.kicad_sch", sch.text());
    let diff = s.ok(&["diff", "--agent", "--net", "/SDA"]);
    assert!(
        diff.contains("~ net /I2C was /SDA\n~ net /I2C -R15.1\n"),
        "{diff}"
    );
    assert!(
        s.ok(&["diff", "--item", "R14"])
            .contains("renamed from /SDA")
    );
}

#[test]
fn unannotated_parts_are_counted_one_by_one() {
    let s = repo(&pair());
    let mut sch = pair();
    for (n, value) in ["10k", "1k", "1k"].into_iter().enumerate() {
        sch.parts.push(("R?", value, 40, 40 + 10 * n as i32));
    }
    s.write("main.kicad_sch", sch.text());
    let bom = s.ok(&["bom", "diff", "--agent"]);
    assert_eq!(
        bom.matches("+ R? 1k").count() + bom.matches("+ R? \"1k").count(),
        2,
        "{bom}"
    );
    assert!(bom.contains("qty 1k R_0402 1 > 3"), "{bom}");
    assert!(
        s.fails(&["bom", "diff", "--file", "typo"])
            .contains("not the root schematic")
    );
}

#[test]
fn context_mentions_nets_changed_from_a_lower_sheet() {
    let s = Sandbox::new();
    s.write("probe.kicad_sch", fixture("probe/probe.kicad_sch"));
    s.write("child.kicad_sch", fixture("probe/child.kicad_sch"));
    s.commit("first");
    s.write(
        "child.kicad_sch",
        fixture("probe/child.kicad_sch").replace("\"D0\"", "\"D1\""),
    );
    let context = s.ok(&["context"]);
    assert!(
        context.contains("\n= probe.kicad_sch functional="),
        "{context}"
    );
}

fn changed(old: &str, new: &str, args: &[&str]) -> String {
    assert_ne!(old, new);
    let s = Sandbox::new();
    s.write("main.kicad_sch", old);
    s.commit("first");
    s.write("main.kicad_sch", new);
    s.ok(args)
}

/// KiCad 6 could keep values only in the root file.
#[test]
fn values_from_symbol_instances() {
    let new = pair().text();
    let instances = "(symbol_instances\n\
        (path \"/id-R12\" (reference \"R12\") (unit 1) (value \"10k\") (footprint \"R_0402\"))\n\
        (path \"/id-R13\" (reference \"R13\") (unit 1) (value \"1k\") (footprint \"R_0402\")))\n)\n";
    let mut old = new.strip_suffix(")\n").unwrap().to_owned() + instances;
    for name in ["R12", "R13"] {
        let own =
            format!("(instances (project \"p\" (path \"/root\" (reference \"{name}\") (unit 1))))");
        assert!(old.contains(&own));
        old = old.replace(&own, "");
    }
    old = old.replace("eeschema", "eeschema 6");
    for text in ["10k", "1k", "R_0402"] {
        let (value, empty) = (format!(" \"{text}\" (at 0"), " \"\" (at 0");
        old = old.replace(&value, empty);
    }
    let diff = changed(&old, &new, &["diff", "--agent"]);
    assert!(diff.contains(" functional=0 "), "{diff}");
    assert!(!changed(&old, &new, &["bom", "diff"]).contains("R12"));
}

#[test]
fn unknown_settings_and_clashing_names_still_show() {
    let old = pair().text();
    let with = |extra: &str| old.replacen("(unit 1) (uuid", &format!("(unit 1) {extra} (uuid"), 1);
    let diff = changed(&old, &with("(in_pos_files no)"), &["diff"]);
    assert!(
        diff.contains("R12  setting in pos files (none) → (in_pos_files no)"),
        "{diff}"
    );
    let (a, b) = (
        "(property \"position\" \"A\")",
        "(property \"position\" \"B\")",
    );
    let diff = changed(&with(a), &with(b), &["diff"]);
    assert!(diff.contains("R12  property position A → B"), "{diff}");
    let variant = old.replacen(
        "(unit 1)))))",
        "(unit 1) (variant (name \"x\") (dnp yes))))))",
        1,
    );
    assert!(changed(&old, &variant, &["diff"]).contains("setting variant"));
}

fn sheet(name: &str, file: &str) -> String {
    format!(
        "(sheet (at 200 200) (size 10 10) (uuid \"s-{name}\") (property \"Sheetname\" \"{name}\") \
         (property \"Sheetfile\" \"{file}\"))\n"
    )
}

fn append(text: &str, more: &str) -> String {
    format!("{}{more})\n", text.strip_suffix(")\n").unwrap())
}

#[test]
fn a_design_that_becomes_a_sheet() {
    let s = repo(&pair());
    let empty = Schematic {
        parts: vec![],
        wires: vec![],
        labels: vec![],
        ..pair()
    };
    let top = append(&empty.text(), &sheet("m", "main.kicad_sch")).replace("\"root\"", "\"top\"");
    s.write("top.kicad_sch", top);
    let main = pair().text().replace("\"/root\"", "\"/top/s-m\"");
    s.write("main.kicad_sch", main);
    s.ok(&["add", "."]);
    let diff = s.ok(&["diff", "--agent"]);
    assert!(!diff.contains("- net") && !diff.contains("- R"), "{diff}");
    let bom = s.ok(&["bom", "diff", "--agent"]);
    assert_eq!(bom.lines().count(), 1, "the same parts: {bom}");
}

#[test]
fn a_sheet_that_is_no_longer_used() {
    let s = Sandbox::new();
    let child = pair()
        .text()
        .replace("R1", "R5")
        .replace("\"/root\"", "\"/root/s-c\"");
    s.write("child.kicad_sch", child);
    s.write(
        "main.kicad_sch",
        append(&pair().text(), &sheet("c", "child.kicad_sch")),
    );
    s.commit("first");
    s.write("main.kicad_sch", pair().text());
    let bom = s.ok(&["bom", "diff", "--agent"]);
    assert!(bom.contains("- R52") && !bom.contains("+ "), "{bom}");
    assert!(bom.contains("qty 10k R_0402 2 > 1"), "{bom}");
}

#[test]
fn a_missing_sheet_file_is_mentioned() {
    let old = pair().text();
    let new = append(&old, &sheet("c", "child.kicad_sch"));
    assert!(changed(&old, &new, &["diff"]).contains("missing sheet (none) → child.kicad_sch"));
    let bom = changed(&old, &new, &["bom", "diff"]);
    assert!(bom.contains("warning: child.kicad_sch is missing"), "{bom}");
}

/// Both units of a part get new IDs, as after cut and paste.
#[test]
fn units_of_one_part_keep_apart() {
    let s = Sandbox::new();
    let old = fixture("probe/probe.kicad_sch");
    s.write("child.kicad_sch", fixture("probe/child.kicad_sch"));
    s.write("probe.kicad_sch", &old);
    s.commit("first");
    let mut new = String::new();
    for (n, part) in old.split("(symbol (lib_id \"T:DUAL\")").enumerate() {
        let part = if n == 0 {
            part.into()
        } else {
            part.replacen("(uuid \"1", "(uuid \"9", 1)
        };
        new += &(if n == 0 {
            part
        } else {
            format!("(symbol (lib_id \"T:DUAL\"){part}")
        });
    }
    assert_ne!(new, old);
    s.write("probe.kicad_sch", new);
    let diff = s.ok(&["diff", "--agent"]);
    assert!(diff.contains(" functional=0 "), "{diff}");
}

#[test]
fn net_class_markers_belong_to_nets() {
    let marker = |id: &str, class: &str, x: f64| {
        format!(
            "(netclass_flag \"\" (length 2.54) (at {x} 12.7 0) (uuid \"{id}\") \
             (property \"Netclass\" \"{class}\"))\n"
        )
    };
    let text = pair().text();
    let old = append(&text, &marker("m", "HV", 16.51));
    // Along the same wire.
    let moved = append(&text, &marker("m", "HV", 19.05));
    let diff = changed(&old, &moved, &["diff", "--agent"]);
    assert!(
        diff.contains(" functional=0 ") && diff.contains(" cosmetic=1 "),
        "{diff}"
    );
    let other = append(
        &text,
        &(marker("m", "LV", 16.51) + &marker("n", "HV", 19.05)),
    );
    let diff = changed(&old, &other, &["diff"]);
    assert!(diff.contains("net class +LV"), "{diff}");
}

#[test]
fn another_variant_of_a_library_symbol() {
    let old = pair().text();
    let variant = "(symbol \"R_1\" (symbol \"R_1_1_1\" (pin input line (at -2.54 0 0) (name \"~\") \
                   (number \"1\")) (pin passive line (at 2.54 0 0) (name \"~\") (number \"2\"))))";
    let new = old
        .replacen("(lib_symbols ", &format!("(lib_symbols {variant} "), 1)
        .replacen("(symbol (lib_id", "(symbol (lib_name \"R_1\") (lib_id", 1);
    let diff = changed(&old, &new, &["diff"]);
    assert!(
        diff.contains("R12  symbol pins +1 ~ (input), -1 ~ (passive)"),
        "{diff}"
    );
}

#[test]
fn hostile_buses_are_bounded() {
    let members = "\"{a}\" ".repeat(40);
    let more = format!(
        "(bus_alias \"a\" (members {members}))\n(label \"{{a}}\" (at 90 90 0))\n\
         (label \"D[-9223372036854775808..9223372036854775807]\" (at 99 99 0))\n"
    );
    let old = pair().text();
    changed(&old, &append(&old, &more), &["diff"]);
}

#[test]
fn filters_and_summaries() {
    let old = pair().text();
    let new = append(&old, "(label \"IN\" (at 22.86 12.7 0) (uuid \"x\"))\n");
    let diff = changed(&old, &new, &["diff", "--net", "IN"]);
    assert!(diff.contains("net /IN"), "{diff}");
    let all = changed(&old, &new, &["diff", "--class", "functional"]);
    assert!(!all.contains("--all"), "{all}");
    let part = "(symbol (lib_id \"Device:R\") (at 90 90 0) (dnp yes) (uuid \"n\") \
                (property \"Reference\" \"R9\") (property \"Value\" \"0\"))\n";
    let diff = changed(&old, &append(&old, part), &["diff"]);
    assert!(diff.contains("R9  added (0, not populated)"), "{diff}");
}
