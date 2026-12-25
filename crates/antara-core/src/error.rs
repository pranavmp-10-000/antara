use std::path::{Path, PathBuf};
use std::{fmt, io};

/// Result with Antara's [`Error`].
pub type Result<T> = std::result::Result<T, Error>;

/// Everything that can go wrong in the core.
#[derive(Debug)]
pub enum Error {
    /// The operating system refused a file operation.
    Io {
        /// File or directory the operation was for.
        path: PathBuf,
        /// The underlying error.
        source: io::Error,
    },
    /// Stored data is damaged or was not written by Antara.
    Corrupt(String),
    /// A revision, path or object does not exist.
    NotFound(String),
    /// The request makes no sense, such as an invalid branch name.
    Invalid(String),
    /// The request was understood but would lose work or break a rule.
    Refused(String),
}

impl Error {
    /// Attaches a path to an I/O error; use with `map_err`.
    pub fn io(path: impl AsRef<Path>) -> impl FnOnce(io::Error) -> Error {
        let path = path.as_ref().to_path_buf();
        move |source| Error::Io { path, source }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io { path, source } => write!(f, "{}: {source}", path.display()),
            Error::Corrupt(m) => write!(f, "corrupt data: {m}"),
            Error::NotFound(m) | Error::Invalid(m) | Error::Refused(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}
