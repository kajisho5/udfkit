//! Errors: the one the Python package raises (`UdfError`, a message and an
//! optional hint), and the ones its command line does not catch.

use std::fmt;
use std::io;

use crate::pystr::PyStr;

/// An image cannot be written (or read) as asked. `hint` says what to do
/// about it, when there is something to say. (Python: `udfkit.errors.UdfError`.)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UdfError {
    pub message: String,
    pub hint: Option<String>,
}

impl UdfError {
    pub fn new(message: impl Into<String>) -> Self {
        UdfError { message: message.into(), hint: None }
    }

    pub fn with_hint(message: impl Into<String>, hint: impl Into<String>) -> Self {
        UdfError { message: message.into(), hint: Some(hint.into()) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// What the Python package raises as `UdfError`.
    Udf(UdfError),
    /// An error the Python package lets through (an `OSError` while writing,
    /// say), which ends the Python command line with a traceback. The text
    /// is that traceback's last line, e.g.
    /// `FileNotFoundError: [Errno 2] No such file or directory: '/x/y.iso'`.
    Uncaught(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Udf(e) => f.write_str(&e.message),
            Error::Uncaught(s) => f.write_str(s),
        }
    }
}

impl std::error::Error for Error {}

impl From<UdfError> for Error {
    fn from(e: UdfError) -> Self {
        Error::Udf(e)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// `udf(msg)` is `Err(Error::Udf(UdfError::new(msg)))`.
pub fn udf<T>(message: impl Into<String>) -> Result<T> {
    Err(Error::Udf(UdfError::new(message)))
}

pub fn udf_hint<T>(message: impl Into<String>, hint: impl Into<String>) -> Result<T> {
    Err(Error::Udf(UdfError::with_hint(message, hint)))
}

/// The C library's text for an error (Python's `OSError.strerror`).
pub fn strerror(e: &io::Error) -> String {
    match e.raw_os_error() {
        Some(code) => {
            let s = io::Error::from_raw_os_error(code).to_string();
            let suffix = format!(" (os error {code})");
            s.strip_suffix(&suffix).map(str::to_string).unwrap_or(s)
        }
        None => e.to_string(),
    }
}

/// Python's `str(OSError)`: `[Errno 2] No such file or directory: '/x'`.
pub fn oserror_str(e: &io::Error, filename: Option<&PyStr>) -> String {
    match (e.raw_os_error(), filename) {
        (Some(code), Some(name)) => format!("[Errno {code}] {}: {}", strerror(e), name.repr()),
        (Some(code), None) => format!("[Errno {code}] {}", strerror(e)),
        (None, _) => e.to_string(),
    }
}

/// The class Python gives an `OSError` with this errno.
pub fn oserror_class(e: &io::Error) -> &'static str {
    match e.raw_os_error() {
        Some(2) => "FileNotFoundError",
        Some(1) | Some(13) => "PermissionError",
        Some(21) => "IsADirectoryError",
        Some(20) => "NotADirectoryError",
        Some(17) => "FileExistsError",
        Some(28) => "OSError",
        _ => "OSError",
    }
}

/// The last line of the traceback an uncaught `OSError` prints.
pub fn uncaught_os(e: &io::Error, filename: Option<&PyStr>) -> Error {
    Error::Uncaught(format!("{}: {}", oserror_class(e), oserror_str(e, filename)))
}
