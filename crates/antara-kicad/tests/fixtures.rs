//! Checks the parsers on every fixture.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use antara_kicad::board::Board;
use antara_kicad::netlist::{Design, derive};
use antara_kicad::schematic::Sheet;
use antara_kicad::sexpr::Document;

fn files(extension: &str) -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures");
    let mut out = Vec::new();
    for dir in std::fs::read_dir(root).unwrap().map(|d| d.unwrap().path()) {
        if dir.is_dir() {
            let all = std::fs::read_dir(dir).unwrap().map(|f| f.unwrap().path());
            out.extend(all.filter(|p| p.extension().is_some_and(|e| e == extension)));
        }
    }
    out.sort();
    out
}

#[test]
fn parse_and_write_change_nothing() {
    let files = [files("kicad_sch"), files("kicad_pcb")].concat();
    assert!(files.len() >= 6);
    for path in files {
        let text = std::fs::read_to_string(&path).unwrap();
        // A token that no version of KiCad has must survive as well.
        for text in [
            text.replacen("(paper", "(future_token \"\\n\" (x 1))\n  (paper", 1),
            text,
        ] {
            let doc = Document::parse(&text).unwrap();
            assert!(doc.write().unwrap() == text, "{}", path.display());
        }
    }
}

/// The expected nets come from KiCad; see `fixtures/README.md`.
#[test]
fn netlists_match_kicad() {
    let files = files("nets");
    assert!(files.len() >= 3);
    for path in files {
        let expected = std::fs::read_to_string(&path).unwrap();
        let expected: BTreeSet<String> = expected.lines().map(str::to_owned).collect();
        assert!(expected.len() > 50, "{}", path.display());
        let root = path.with_extension("kicad_sch");
        let mut load = |path: &str| {
            Some(Arc::new(
                Sheet::parse(&std::fs::read_to_string(path).ok()?).unwrap(),
            ))
        };
        let design = Design::load(root.to_str().unwrap(), None, &mut load);
        let line = |net: antara_kicad::netlist::Net| {
            let pins = net
                .pins
                .iter()
                .map(|p| format!("{}.{}", p.reference, p.number));
            let pins: BTreeSet<String> = pins.collect();
            format!("{}\t{}", net.name, Vec::from_iter(pins).join(" "))
        };
        let found: BTreeSet<String> = derive(&design).into_iter().map(line).collect();
        let wrong: Vec<_> = expected.symmetric_difference(&found).collect();
        assert!(wrong.is_empty(), "{}: {wrong:#?}", path.display());
    }
}

/// Cuts and flips a real file in many places. Parsing may fail, but it must
/// not panic, hang or use the stack up.
#[test]
fn damaged_files_do_not_panic() {
    let path = files("kicad_sch")
        .into_iter()
        .find(|p| p.ends_with("probe.kicad_sch"))
        .unwrap();
    let text = std::fs::read_to_string(path).unwrap();
    for n in 0..400 {
        let at = n * text.len() / 400;
        let cut = String::from_utf8_lossy(&text.as_bytes()[..at]).into_owned();
        let mut flipped = text.clone().into_bytes();
        flipped[at] = b"()\"\\ -9"[n % 7];
        for damaged in [cut, String::from_utf8_lossy(&flipped).into_owned()] {
            if let Ok(sheet) = Sheet::parse(&damaged) {
                let mut sheet = Some(Arc::new(sheet));
                derive(&Design::load("probe.kicad_sch", None, &mut |_| {
                    sheet.take()
                }));
            }
        }
    }
}

#[test]
fn sheets_that_contain_each_other_end() {
    let sheet = r#"(kicad_sch (uuid "a")
        (sheet (uuid "s1") (property "Sheetname" "x") (property "Sheetfile" "a.kicad_sch"))
        (sheet (uuid "s2") (property "Sheetname" "y") (property "Sheetfile" "b.kicad_sch")))"#;
    let mut load = |_: &str| Some(Arc::new(Sheet::parse(sheet).unwrap()));
    assert_eq!(Design::load("a.kicad_sch", None, &mut load).uses.len(), 2);
}

/// The cache must give back exactly what the parser found.
#[test]
fn cached_boards_are_the_same() {
    for path in files("kicad_pcb") {
        let board = Board::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(
            board.objects.len() > 80 && board.routes.len() > 60,
            "{}",
            path.display()
        );
        let bytes = board.encode();
        assert!(
            Board::decode(&bytes).as_ref() == Some(&board),
            "{}",
            path.display()
        );
        assert!(Board::decode(&bytes[..bytes.len() / 2]).is_none());
    }
}

#[test]
fn damaged_boards_do_not_panic() {
    let path = files("kicad_pcb")
        .into_iter()
        .find(|p| p.ends_with("kicad4.kicad_pcb"))
        .unwrap();
    let text = std::fs::read_to_string(path).unwrap();
    for n in 0..60 {
        let mut bytes = text.clone().into_bytes();
        for k in 0..40 {
            let at = (n * 7919 + k * 104_729) * 31 % bytes.len();
            bytes[at] = b"09-. x\""[(n + k) % 7];
        }
        let _ = Board::parse(&String::from_utf8_lossy(&bytes));
    }
}
