//! Finds the designs in a snapshot and loads them.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use antara_core::driver::Source;
use antara_core::model::natural;
use antara_core::{Error, Hash, Result};

use crate::netlist::{Design, resolve};
use crate::schematic::Sheet;

/// Extension of schematic files.
pub const SCHEMATIC: &str = ".kicad_sch";

/// Parsed sheets by content, so that a file that is the same on both sides is
/// parsed once.
#[derive(Default)]
pub struct Cache {
    sheets: HashMap<Hash, std::result::Result<Arc<Sheet>, String>>,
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
    pub fn load(source: &Source, cache: &mut Cache) -> Result<Schematics> {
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
            let project = root.strip_suffix(SCHEMATIC).unwrap_or(root);
            let project = source.text(&format!("{project}.kicad_pro"))?;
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

    /// References of a symbol in every use of its file, joined for display.
    pub fn references(&self, file: &str, index: usize) -> String {
        let Some(sheet) = self.sheets.get(file) else {
            return String::new();
        };
        let symbol = &sheet.symbols[index];
        let mut names = BTreeSet::new();
        for design in self.designs.values() {
            for at in design.uses.iter().filter(|u| u.file == file) {
                names.insert(design.instance(at, symbol).0);
            }
        }
        let mut names: Vec<&str> = names.into_iter().collect();
        names.sort_by_key(|n| natural(n));
        names.join(", ")
    }
}

type Parsed = std::result::Result<Arc<Sheet>, String>;

fn parse(source: &Source, path: &str, cache: &mut Cache) -> Result<Parsed> {
    let Some(id) = source.id(path) else {
        return Ok(Err("missing".into()));
    };
    if let Some(done) = cache.sheets.get(&id) {
        return Ok(done.clone());
    }
    let parsed = match source.text(path)? {
        None => Err("not UTF-8 text".to_owned()),
        Some(text) => Sheet::parse(&text).map(Arc::new).map_err(|e| match e {
            Error::Corrupt(why) | Error::Invalid(why) => why,
            other => other.to_string(),
        }),
    };
    cache.sheets.insert(id, parsed.clone());
    Ok(parsed)
}
