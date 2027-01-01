use std::fmt;

/// Structured error type for `git-branch-pruner`.
#[derive(Debug)]
pub enum Error {
    /// Invalid CLI arguments, flags, or patterns.
    Usage(String),
    /// Git command or repository failure.
    Git(String),
    /// File or stream I/O failure.
    Io(String),
    /// Input file parsing failure (CSV/JSON).
    Parse(String),
    /// Safety guard refusal (e.g. non-TTY stdin without --no-confirm).
    Safety(String),
    /// One or more branches failed verification or deletion.
    PartialDelete { failed: usize },
    /// Interrupted by SIGINT/SIGTERM.
    Interrupted,
}

impl Error {
    pub fn exit_code(&self) -> i32 {
        match self {
            Error::Usage(_) => 2,
            Error::Interrupted => 130,
            Error::Git(_)
            | Error::Io(_)
            | Error::Parse(_)
            | Error::Safety(_)
            | Error::PartialDelete { .. } => 1,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Usage(msg)
            | Error::Git(msg)
            | Error::Io(msg)
            | Error::Parse(msg)
            | Error::Safety(msg) => write!(f, "{msg}"),
            Error::PartialDelete { failed } => {
                write!(f, "{failed} branch(es) failed to delete")
            }
            Error::Interrupted => write!(f, "interrupted"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;
