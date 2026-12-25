//! Differences between two versions of a board.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

use antara_core::Result;
use antara_core::change::{Class, Field, Kind, Record};
use antara_core::driver::{Diff, Source};
use antara_core::model;

use crate::board::{Board, FORMAT, Route, graphic_class};
use crate::compare::{nets, text};
use crate::project::{Cache, reason};

/// Extension of board files.
pub const BOARD: &str = ".kicad_pcb";

/// Boards smaller than this parse faster than their cached form loads.
const CACHE_FROM: usize = 256 * 1024;

type Parsed = std::result::Result<Arc<Board>, String>;

/// Loads a board, from the cache if possible.
pub fn load(source: &Source, path: &str, cache: &Cache) -> Result<Parsed> {
    let Some(id) = source.id(path) else {
        return Ok(Ok(Arc::default()));
    };
    if let Some(board) = cache.board(&id) {
        return Ok(Ok(board));
    }
    let name = format!("board-{FORMAT}");
    let cached = source
        .cached(&name, path)
        .and_then(|bytes| Board::decode(&bytes));
    let parsed = match cached {
        Some(board) => Ok(board),
        None => match source.text(path)? {
            None => Err("not UTF-8 text".to_owned()),
            Some(text) => {
                let board = Board::parse(&text).map_err(reason);
                if let Ok(board) = &board
                    && text.len() >= CACHE_FROM
                {
                    source.cache(&name, path, &board.encode());
                }
                board
            }
        },
    };
    Ok(parsed.map(|board| {
        let board = Arc::new(board);
        cache.keep_board(id, board.clone());
        board
    }))
}

/// Compares every board that changed.
pub fn boards(
    old: &Source,
    new: &Source,
    changed: &[&str],
    cache: &Cache,
    diff: &mut Diff,
) -> Result<()> {
    for path in changed.iter().copied().filter(|p| p.ends_with(BOARD)) {
        // Large boards take most of a second each, so read both at once.
        let (before, after) = std::thread::scope(|scope| {
            let before = scope.spawn(|| load(old, path, cache));
            let after = load(new, path, cache);
            (before.join(), after)
        });
        let before = before.unwrap_or_else(|_| Ok(Err("the parser failed".into())));
        match (before?, after?) {
            (Ok(before), Ok(after)) => board(path, &before, &after, &mut diff.records),
            (Err(why), _) | (_, Err(why)) => diff.failed.push((path.to_owned(), why)),
        }
    }
    Ok(())
}

fn board(path: &str, old: &Board, new: &Board, out: &mut Vec<Record>) {
    let matching = model::matching(&old.objects, &new.objects);
    // The library mirrors everything in a footprint that changes sides.
    let side = |o: &model::Object| o.fields.get("side").cloned();
    let flipped: HashSet<&str> = matching
        .pairs
        .iter()
        .filter(|p| side(p.old) != side(p.new))
        .map(|p| p.new.id.as_str())
        .collect();
    let mirrored = |r: &Record| {
        let field = r.field.as_deref().unwrap_or_default();
        flipped.contains(r.object.as_str())
            && matches!(
                field,
                "pads" | "copper drawings" | "mask and paste drawings" | "texts and graphics"
            )
    };
    // A newer KiCad adds settings with their defaults and moves others to the
    // project file. That is the format, not the design.
    let upgraded = old.version != new.version && old.version != 0 && new.version != 0;
    let format_only = |r: &Record| {
        let setting = r.object_kind == "board" && r.old.is_some() != r.new.is_some();
        upgraded && (setting || (r.object_kind == "net class" && r.kind == Kind::Delete))
    };
    // The name of a zone only describes it.
    let relabelled = |r: &Record| r.kind == Kind::Rename && r.object_kind == "zone";
    let records = model::records(path, &matching);
    let records = records
        .into_iter()
        .filter(|r| !mirrored(r) && !relabelled(r));
    out.extend(records.map(|mut r| {
        if format_only(&r) {
            r.class = Class::Metadata;
        }
        r
    }));

    let renamed = nets(path, &old.nets, &new.nets, out);
    let gone: HashSet<&str> = old
        .nets
        .iter()
        .map(|n| n.name.as_str())
        .filter(|n| !renamed.contains_key(*n))
        .collect();
    let mut before: BTreeMap<&str, &Route> = BTreeMap::new();
    for (name, route) in &old.routes {
        // Another net may have the name of one that is gone.
        if gone.contains(name.as_str()) {
            routing(path, name, Some(route), None, out);
        } else {
            before.insert(renamed.get(name).unwrap_or(name), route);
        }
    }
    let names: BTreeSet<&str> = before
        .keys()
        .copied()
        .chain(new.routes.keys().map(String::as_str))
        .collect();
    for name in names {
        routing(
            path,
            name,
            before.get(name).copied(),
            new.routes.get(name),
            out,
        );
    }

    let mut counts: BTreeMap<&str, i64> = BTreeMap::new();
    let mut left: BTreeMap<(&str, u64), i64> = BTreeMap::new();
    for graphic in &old.graphics {
        *left.entry((&graphic.group, graphic.hash)).or_default() += 1;
    }
    for graphic in &new.graphics {
        *left.entry((&graphic.group, graphic.hash)).or_default() -= 1;
    }
    // An edited drawing is one that went and one that came.
    let mut gone: BTreeMap<&str, i64> = BTreeMap::new();
    for ((group, _), n) in left.into_iter().filter(|(_, n)| *n != 0) {
        *if n > 0 { &mut gone } else { &mut counts }
            .entry(group)
            .or_default() += n.abs();
    }
    for (group, n) in gone {
        let came = counts.entry(group).or_default();
        *came = n.max(*came);
    }
    for (group, n) in counts {
        let record = Record::new(
            Kind::Modify,
            graphic_class(group),
            path,
            "drawing",
            "drawing",
            "drawing",
        );
        out.push(record.with(group, None, Some(Field::Int(n))));
    }
}

/// Rounds to a micrometre: finer changes of a length are of no use to anyone.
fn rounded(length: i64) -> Field {
    Field::Length((length + 500).div_euclid(1000) * 1000)
}

fn routing(path: &str, net: &str, old: Option<&Route>, new: Option<&Route>, out: &mut Vec<Record>) {
    let shown = if net.is_empty() { "(no net)" } else { net };
    let shown = crate::netlist::unescape(shown);
    let record = |kind| {
        let id = format!("route:{net}");
        let mut record = Record::new(kind, Class::Functional, path, &id, "routing", &shown);
        record.reads = vec![format!("net:{net}")];
        record
    };
    let describe = |r: &Route| {
        let mm = format!("{:.1} mm", r.length as f64 / 1e6);
        Some(text(&format!(
            "{} tracks, {mm}, {} vias",
            r.segments, r.vias
        )))
    };
    let (old, new) = match (old, new) {
        (Some(old), Some(new)) if old.pieces != new.pieces => (old, new),
        (Some(old), None) => {
            let mut gone = record(Kind::Delete);
            gone.old = describe(old);
            return out.push(gone);
        }
        (None, Some(new)) => {
            let mut added = record(Kind::Add);
            added.new = describe(new);
            return out.push(added);
        }
        _ => return,
    };
    // Both lists are in order.
    let (mut i, mut j, mut same) = (0, 0, 0);
    while let (Some(a), Some(b)) = (old.pieces.get(i), new.pieces.get(j)) {
        same += i64::from(a == b);
        (i, j) = (i + usize::from(a <= b), j + usize::from(b <= a));
    }
    let (gone, came) = (
        old.pieces.len() as i64 - same,
        new.pieces.len() as i64 - same,
    );
    let mut change = |field: &str, a: Field, b: Field| {
        if a != b {
            out.push(record(Kind::Modify).with(field, Some(a), Some(b)));
        }
    };
    let layers = |r: &Route| Field::List(r.layers.iter().cloned().collect());
    change("length", rounded(old.length), rounded(new.length));
    change("tracks", Field::Int(old.segments), Field::Int(new.segments));
    change("vias", Field::Int(old.vias), Field::Int(new.vias));
    change("layers", layers(old), layers(new));
    // Always there, even if every total stays the same.
    let pieces = record(Kind::Modify);
    out.push(pieces.with("rerouted", Some(Field::Int(gone)), Some(Field::Int(came))));
}
