use std::fmt;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    /// Another process (or another handle in this process) has the file open.
    Locked,
    /// The file exists but is not a rsgraph database.
    NotADatabase,
    /// The file was written by a newer, incompatible version.
    UnsupportedVersion(u32),
    /// Damage in the middle of the file. Nothing is modified when this is returned.
    Corrupt { offset: u64, message: String },
    /// The query text is invalid. `offset` is a byte offset into the query.
    Syntax { message: String, offset: usize },
    /// The query was valid but failed while running.
    Query(String),
    /// A uniqueness constraint would be violated.
    Constraint(String),
    /// Cancelled through `Database::interrupt`.
    Interrupted,
    /// An earlier failure left this handle unusable; reopen the database.
    Unusable,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "I/O error: {e}"),
            Error::Locked => write!(f, "The database is already open elsewhere"),
            Error::NotADatabase => write!(f, "The file is not a rsgraph database"),
            Error::UnsupportedVersion(v) => write!(f, "Unsupported database format version {v}"),
            Error::Corrupt { offset, message } => {
                write!(f, "The database is damaged at byte {offset}: {message}")
            }
            Error::Syntax { message, .. } => write!(f, "Syntax error: {message}"),
            Error::Query(m) | Error::Constraint(m) => f.write_str(m),
            Error::Interrupted => write!(f, "The query was interrupted"),
            Error::Unusable => {
                write!(f, "The database handle is unusable after an earlier failure; reopen it")
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

pub(crate) fn query_err<T>(message: impl Into<String>) -> Result<T> {
    Err(Error::Query(message.into()))
}
