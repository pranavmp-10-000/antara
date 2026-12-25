//! `antara`: version control for hardware design files.

mod commands;
mod raw;
mod text;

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
    },
    /// Show a commit and the files it changed
    Show {
        /// Commit to show
        #[arg(default_value = "HEAD")]
        rev: String,
    },
    /// Show what changed in tracked files
    ///
    /// Without revisions, compares HEAD with the working copy. With one,
    /// compares that revision with the working copy.
    Diff {
        /// Old revision
        old: Option<String>,
        /// New revision
        new: Option<String>,
        /// Compare lines of text, and sizes of binary files
        #[arg(long, required = true)]
        raw: bool,
        /// Compare with the staged files instead of the working copy
        #[arg(long, conflicts_with = "new")]
        staged: bool,
        /// Only this file or directory
        #[arg(long = "file", value_name = "PATH")]
        files: Vec<PathBuf>,
    },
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
    /// Pack the stored objects to save space
    Gc {
        /// Also delete objects that no branch, HEAD or staged file needs
        #[arg(long)]
        prune: bool,
    },
    /// Verify every stored object and reference
    Fsck,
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
