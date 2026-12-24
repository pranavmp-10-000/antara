//! `hrev`: version control for hardware design files.

use clap::Parser;

/// Version control for hardware design files.
#[derive(Parser)]
#[command(name = "hrev", version, arg_required_else_help = true)]
struct Cli {}

fn main() {
    Cli::parse();
}
