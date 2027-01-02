//! Finds the designs in a snapshot and loads them.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use antara_core::driver::Source;
use antara_core::model::natural;
use antara_core::{Error, Hash, Result};

use crate::board::Board;
use crate::netlist::{Design, resolve};
use crate::schematic::Sheet;

/// Extension of schematic files.
pub const SCHEMATIC: &str = ".kicad_sch";

/// Parsed files by content, so that a file that is the same on both sides is
/// parsed once.
#[derive(Default)]
pub struct Cache {
    sheets: Mutex<HashMap<Hash, Parsed>>,
    boards: Mutex<HashMap<Hash, Arc<Board>>>,
}

impl Cache {
    pub(crate) fn board(&self, id: &Hash) -> Option<Arc<Board>> {
        self.boards
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
    }

    pub(crate) fn keep_board(&self, id: Hash, board: Arc<Board>) {
        self.boards
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, board);
    }
}

/// What to tell the user about a file that does not parse.
pub(crate) fn reason(error: Error) -> String {
    match error {
        Error::Corrupt(why) | Error::Invalid(why) => why,
        other => other.to_string(),
    }
}

/// The schematics of one snapshot.
pub struct Schematics {
    /// Parsed files by path.
    pub sheets: BTreeMap<String, Arc<Sheet>>,
    /// The designs, by path of their root file.
    pub designs: BTreeMap<String, Design>,
    /// Files that could not be parsed, with the reason.
    pub failed: Vec<(String, String)>,
}

impl Schematics {
    /// Loads every schematic of a snapshot.
    pub fn load(source: &Source, cache: &Cache) -> Result<Schematics> {
        let (mut sheets, mut failed) = (BTreeMap::new(), Vec::new());
        for path in source.paths().filter(|p| p.ends_with(SCHEMATIC)) {
            match parse(source, path, cache)? {
                Ok(sheet) => {
                    sheets.insert(path.to_owned(), sheet);
                }
                Err(why) => failed.push((path.to_owned(), why)),
            }
        }
        let mut below = BTreeSet::new();
        for (path, sheet) in &sheets {
            for sub in &sheet.sheets {
                // `${KIPRJMOD}` is the directory of the root, which is not
                // known yet; projects rarely use it here.
                let file = resolve(path, path, &sub.file);
                if file != *path {
                    below.insert(file);
                }
            }
        }
        let mut designs = BTreeMap::new();
        let load = |root: &String| -> Result<Design> {
            let project = project_text(source, root)?;
            Ok(Design::load(root, project.as_deref(), &mut |path| {
                sheets.get(path).cloned()
            }))
        };
        let mut reached = BTreeSet::new();
        for root in sheets.keys().filter(|p| !below.contains(*p)) {
            let design = load(root)?;
            reached.extend(design.sheets.keys().cloned());
            designs.insert(root.clone(), design);
        }
        // What is left are sheets that contain each other.
        for root in sheets.keys() {
            if !reached.contains(root) {
                let design = load(root)?;
                reached.extend(design.sheets.keys().cloned());
                designs.insert(root.clone(), design);
            }
        }
        Ok(Schematics {
            sheets,
            designs,
            failed,
        })
    }

    /// The design below `root` as it would be with another version of the
    /// file `path`. `project` is the text of its project file.
    pub(crate) fn design_with(
        &self,
        project: Option<&str>,
        root: &str,
        path: &str,
        sheet: &Arc<Sheet>,
    ) -> Design {
        Design::load(root, project, &mut |p| {
            if p == path {
                Some(sheet.clone())
            } else {
                self.sheets.get(p).cloned()
            }
        })
    }

    /// References of a symbol in every use of its file, joined for display, and
    /// its value and footprint.
    pub fn describe(&self, file: &str, index: usize) -> (String, String, String) {
        let Some(sheet) = self.sheets.get(file) else {
            return Default::default();
        };
        let symbol = &sheet.symbols[index];
        let mut names = BTreeSet::new();
        let mut found = None;
        for design in self.designs.values() {
            for at in design.uses.iter().filter(|u| u.file == file) {
                names.insert(design.instance(at, symbol).0);
                found = found.or(Some(design.value_and_footprint(at, symbol)));
            }
        }
        if names.is_empty() {
            names.insert(symbol.property("Reference"));
        }
        let mut names: Vec<&str> = names.into_iter().collect();
        names.sort_by_key(|n| natural(n));
        let own = (symbol.property("Value"), symbol.property("Footprint"));
        let (value, footprint) = found.unwrap_or(own);
        (names.join(", "), value.into(), footprint.into())
    }
}

/// The project file that belongs to a root schematic.
pub(crate) fn project_text(source: &Source, root: &str) -> Result<Option<String>> {
    let project = root.strip_suffix(SCHEMATIC).unwrap_or(root);
    source.text(&format!("{project}.kicad_pro"))
}

/// Which designs of two snapshots to compare with each other.
///
/// Usually those with the same root. But a design can become a sheet of a new
/// one, or the reverse; then the new root takes its place. And a sheet that a
/// design no longer uses is not a design of its own just because its file is
/// still there.
pub fn pairs<'a>(
    before: &'a Schematics,
    after: &'a Schematics,
) -> Vec<(Option<&'a Design>, Option<&'a Design>)> {
    // The design on the other side that has this root as one of its sheets.
    fn around<'a>(root: &str, other: &'a Schematics) -> Option<(&'a String, &'a Design)> {
        other
            .designs
            .iter()
            .find(|(name, d)| *name != root && d.sheets.contains_key(root))
    }
    let mut out = Vec::new();
    let mut taken = BTreeSet::new();
    for (root, old) in &before.designs {
        if let Some(new) = after.designs.get(root) {
            out.push((Some(old), Some(new)));
        } else if let Some((name, new)) = around(root, after) {
            if !before.designs.contains_key(name) && taken.insert(name) {
                out.push((Some(old), Some(new)));
            }
        } else {
            out.push((Some(old), None));
        }
    }
    let mut used = BTreeSet::new();
    for (root, new) in &after.designs {
        if before.designs.contains_key(root) || taken.contains(root) {
            continue;
        }
        if let Some((name, old)) = around(root, before) {
            // The old root is gone, so its first sheet that became a root
            // takes over; the design is not listed as deleted as well.
            if !after.designs.contains_key(name) && used.insert(name) {
                out.retain(|(o, n)| !(n.is_none() && o.is_some_and(|o| o.root() == old.root())));
                out.push((Some(old), Some(new)));
            }
        } else {
            out.push((None, Some(new)));
        }
    }
    out
}

type Parsed = std::result::Result<Arc<Sheet>, String>;

fn parse(source: &Source, path: &str, cache: &Cache) -> Result<Parsed> {
    let Some(id) = source.id(path) else {
        return Ok(Err("missing".into()));
    };
    let sheets = || cache.sheets.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(done) = sheets().get(&id) {
        return Ok(done.clone());
    }
    let parsed = match source.text(path)? {
        None => Err("not UTF-8 text".to_owned()),
        Some(text) => Sheet::parse(&text).map(Arc::new).map_err(reason),
    };
    sheets().insert(id, parsed.clone());
    Ok(parsed)
}
