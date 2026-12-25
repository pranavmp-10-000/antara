//! KiCad support: parses schematics, boards and projects into objects that
//! the core compares. This never affects what is stored or checked out.

pub mod board;
mod compare;
mod compare_board;
pub mod geometry;
pub mod netlist;
pub mod project;
mod rules;
#[allow(missing_docs)]
pub mod schematic;
pub mod sexpr;

use antara_core::Result;
use antara_core::driver::{Diff, Driver, Source};
use antara_core::model::Object;

pub use compare::{BomDiff, bom};
pub use compare_board::BOARD;
pub use project::SCHEMATIC;

/// The driver for KiCad files.
#[derive(Default)]
pub struct KiCad {
    cache: project::Cache,
}

impl KiCad {
    /// Loads every schematic of a snapshot.
    pub fn schematics(&self, source: &Source) -> Result<project::Schematics> {
        project::Schematics::load(source, &self.cache)
    }
}

impl Driver for KiCad {
    fn version(&self) -> u32 {
        1
    }

    fn handles(&self, path: &str) -> bool {
        [SCHEMATIC, BOARD, rules::PROJECT, rules::RULES, rules::LOCAL]
            .iter()
            .any(|extension| path.ends_with(extension))
    }

    fn diff(&self, old: &Source, new: &Source, changed: &[&str]) -> Result<Diff> {
        let mut diff = Diff::default();
        // Project files hold the bus aliases.
        if changed
            .iter()
            .any(|p| p.ends_with(SCHEMATIC) || p.ends_with(rules::PROJECT))
        {
            diff = compare::schematics(old, new, changed, &self.cache)?;
        }
        compare_board::boards(old, new, changed, &self.cache, &mut diff)?;
        rules::rules(old, new, changed, &mut diff)?;
        Ok(diff)
    }

    fn objects(&self, source: &Source, path: &str) -> Result<Vec<Object>> {
        if path.ends_with(SCHEMATIC) {
            return compare::schematic_objects(source, path, &self.cache);
        }
        if path.ends_with(BOARD) {
            let board = compare_board::load(source, path, &self.cache)?.unwrap_or_default();
            let nets = board.nets.iter().map(compare::net_object);
            return Ok(board.objects.iter().cloned().chain(nets).collect());
        }
        let text = source.text(path)?.unwrap_or_default();
        Ok(rules::objects(path, &text))
    }
}
