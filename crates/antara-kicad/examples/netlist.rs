//! Checks Antara's netlist against KiCad's. Used by `scripts/netlists.sh`.
//!
//! - `netlist convert <exported.net>` prints the nets of a file exported with
//!   `kicad-cli sch export netlist --format kicadsexpr`: name, tab, pins.
//! - `netlist check <root.kicad_sch> <file.nets>` compares such a list with the
//!   nets that Antara finds, and fails if they differ.

use std::collections::BTreeSet;
use std::process::ExitCode;
use std::sync::Arc;

use antara_kicad::netlist::{Design, derive, unescape};
use antara_kicad::schematic::Sheet;
use antara_kicad::sexpr::{Document, Node};

fn read(path: &str) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn convert(path: &str) -> BTreeSet<String> {
    let text = read(path);
    let doc = Document::parse(&text).expect("a netlist");
    let root = doc.root("export").expect("a netlist");
    let nets = root.get("nets").into_iter().flat_map(|n| n.all("net"));
    let line = |net: Node| {
        fn value<'a>(n: Node<'a>, name: &str) -> std::borrow::Cow<'a, str> {
            n.value(name).unwrap_or_default()
        }
        let pins: BTreeSet<String> = net
            .all("node")
            .map(|n| format!("{}.{}", value(n, "ref"), value(n, "pin")))
            .collect();
        format!("{}\t{}", value(net, "name"), Vec::from_iter(pins).join(" "))
    };
    nets.map(line).collect()
}

fn ours(root: &str) -> BTreeSet<String> {
    let project = std::fs::read_to_string(root.replace(".kicad_sch", ".kicad_pro")).ok();
    let mut load = |path: &str| {
        let text = std::fs::read_to_string(path).ok()?;
        Sheet::parse(&text)
            .map(Arc::new)
            .map_err(|e| eprintln!("{path}: {e}"))
            .ok()
    };
    let nets = derive(&Design::load(root, project.as_deref(), &mut load));
    let line = |net: antara_kicad::netlist::Net| {
        let pins: BTreeSet<String> = net
            .pins
            .iter()
            .map(|p| format!("{}.{}", p.reference, p.number))
            .collect();
        format!("{}\t{}", net.name, Vec::from_iter(pins).join(" "))
    };
    nets.into_iter().map(line).collect()
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["convert", path] => convert(path).iter().for_each(|line| println!("{line}")),
        ["check", root, nets] => {
            // KiCad 8 writes `/` in a name as it is, KiCad 10 as `{slash}`.
            let expected: BTreeSet<String> = read(nets).lines().map(unescape).collect();
            let found: BTreeSet<String> = ours(root).iter().map(|n| unescape(n)).collect();
            expected
                .difference(&found)
                .for_each(|line| println!("only KiCad:  {line}"));
            found
                .difference(&expected)
                .for_each(|line| println!("only Antara: {line}"));
            println!(
                "{root}: {} nets in KiCad, {} here",
                expected.len(),
                found.len()
            );
            if found != expected {
                return ExitCode::FAILURE;
            }
        }
        _ => {
            eprintln!("see the comment at the top of examples/netlist.rs");
            return ExitCode::from(2);
        }
    }
    ExitCode::SUCCESS
}
