//! `antara`: version control for hardware design files.

mod commands;
mod design;
mod geometry;
mod raw;
mod render;
mod text;
mod trace;
mod visual;

use std::io::{ErrorKind, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

/// Version control for hardware design files.
#[derive(Parser)]
#[command(name = "antara", version, arg_required_else_help = true)]
struct Cli {
    /// Run as if started in this directory
    #[arg(short = 'C', value_name = "DIR", global = true)]
    dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Create a repository
    Init {
        /// Directory to create it in
        #[arg(default_value = ".")]
        path: PathBuf,
    },
    /// Stage new, changed and deleted files
    Add {
        /// Files or directories
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Add named files even if they are ignored, and replace damaged stored copies
        #[arg(short, long)]
        force: bool,
    },
    /// Show what is staged, changed and untracked
    Status,
    /// Record the staged files as a commit
    Commit {
        /// Commit message
        #[arg(short, long)]
        message: String,
        /// Author, as "Name <email>"
        #[arg(long, env = "ANTARA_AUTHOR")]
        author: Option<String>,
    },
    /// List commits, newest first
    Log {
        /// Only commits that changed this file or directory
        path: Option<PathBuf>,
        /// Start from this revision
        #[arg(long, default_value = "HEAD")]
        rev: String,
        /// Show at most this many commits
        #[arg(short = 'n', long, value_name = "N")]
        max_count: Option<usize>,
        /// Only commits that changed this object, such as R12, or its nets
        #[arg(long, value_name = "NAME", group = "object")]
        item: Option<String>,
        /// Only commits that changed this net or its routing
        #[arg(long, value_name = "NAME", group = "object")]
        net: Option<String>,
        /// With --item or --net, show cosmetic and metadata changes too
        #[arg(long, requires = "object")]
        all: bool,
        #[command(flatten)]
        output: render::Output,
    },
    /// Show who last changed each field of an object
    Blame(trace::BlameArgs),
    /// Work with the history index behind `log --item` and `blame`
    #[command(subcommand)]
    Index(Index),
    /// Show a commit and what it changed
    Show {
        /// Commit to show
        #[arg(default_value = "HEAD")]
        rev: String,
        /// Show cosmetic and metadata changes too
        #[arg(long)]
        all: bool,
    },
    /// Show what changed in the design
    ///
    /// Without revisions, compares HEAD with the working copy. With one,
    /// compares that revision with the working copy.
    Diff(design::DiffArgs),
    /// Work with the bill of materials
    #[command(subcommand)]
    Bom(Bom),
    /// Show the state of the repository on one screen, for AI agents
    Context(render::Output),
    /// List, create or delete branches
    Branch {
        /// Branch to create; lists branches if missing
        name: Option<String>,
        /// Commit the new branch starts at
        #[arg(default_value = "HEAD")]
        start: String,
        /// Delete the branch if HEAD contains it
        #[arg(short, long, requires = "name")]
        delete: bool,
        /// Delete the branch even if that loses commits
        #[arg(short = 'D', requires = "name")]
        force_delete: bool,
    },
    /// Check out another branch
    Switch {
        /// Branch, or a revision with --detach
        target: String,
        /// Create the branch at the current commit
        #[arg(short, long)]
        create: bool,
        /// Check out a commit without a branch
        #[arg(long, conflicts_with = "create")]
        detach: bool,
    },
    /// Discard edits: overwrite files with their staged version
    Restore {
        /// Files or directories
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Take the files from this revision
        #[arg(short, long, value_name = "REV")]
        source: Option<String>,
        /// Reset the staged version instead of the file
        #[arg(long)]
        staged: bool,
    },
    /// Lock files that cannot be merged, such as STEP files; without files, list the locks
    ///
    /// Nobody else can then commit a change to them. Locks are local to this repository for now.
    Lock {
        /// Files
        paths: Vec<PathBuf>,
        /// Who locks them, as "Name <email>"
        #[arg(long, env = "ANTARA_AUTHOR")]
        author: Option<String>,
    },
    /// Unlock files
    Unlock {
        /// Files
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Unlock files that someone else locked
        #[arg(short, long)]
        force: bool,
        /// Who unlocks them, as "Name <email>"
        #[arg(long, env = "ANTARA_AUTHOR")]
        author: Option<String>,
    },
    /// Pack the stored objects to save space
    Gc {
        /// Also delete objects that no branch, HEAD or staged file needs
        #[arg(long)]
        prune: bool,
    },
    /// Verify every stored object and reference
    Fsck,
}

#[derive(Subcommand)]
enum Index {
    /// Throw the index away and compute it again
    Rebuild,
}

#[derive(Subcommand)]
enum Bom {
    /// Show parts that were added, removed or changed
    Diff(design::BomArgs),
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let (output, code) = match commands::run(cli) {
        Ok(done) => done,
        Err(e) => {
            eprintln!("error: {}", text::clean(&e.to_string()));
            return ExitCode::FAILURE;
        }
    };
    match std::io::stdout().write_all(output.as_bytes()) {
        // The reader, such as `head`, has seen enough.
        Err(e) if e.kind() != ErrorKind::BrokenPipe => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
        _ => code,
    }
}
