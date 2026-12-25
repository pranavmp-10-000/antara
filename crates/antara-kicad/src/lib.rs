//! KiCad support: parses schematics and boards into objects that the core
//! compares. This never affects what is stored or checked out.

mod compare;
pub mod netlist;
pub mod project;
#[allow(missing_docs)]
pub mod schematic;
pub mod sexpr;

use std::sync::Mutex;

use antara_core::Result;
use antara_core::driver::{Diff, Driver, Source};

pub use compare::{BomDiff, bom};

/// Window layout and other settings of one user.
const LOCAL: &str = ".kicad_prl";

/// The driver for KiCad files.
#[derive(Default)]
pub struct KiCad {
    cache: Mutex<project::Cache>,
}

impl Driver for KiCad {
    fn handles(&self, path: &str) -> bool {
        path.ends_with(project::SCHEMATIC) || path.ends_with(LOCAL)
    }

    fn affected_by(&self, path: &str) -> bool {
        // Holds the bus aliases.
        self.handles(path) || path.ends_with(".kicad_pro")
    }

    fn diff(&self, old: &Source, new: &Source, changed: &[&str]) -> Result<Diff> {
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        compare::schematics(old, new, changed, &mut cache)
    }
}
