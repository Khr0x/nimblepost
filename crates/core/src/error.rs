use std::{fmt, io, path::PathBuf};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkError {
    Connect,
    Redirect,
    Response,
    Transport,
}

/// Diagnostics intentionally omit request URLs, bodies and third-party error text.
#[derive(Debug)]
pub enum Error {
    Io {
        path: PathBuf,
        kind: io::ErrorKind,
    },
    Yaml {
        path: PathBuf,
        line: usize,
        column: usize,
    },
    Config {
        path: PathBuf,
        field: String,
        message: &'static str,
    },
    MissingVariable {
        name: String,
        field: String,
    },
    Cancelled,
    Timeout {
        timeout_ms: u64,
    },
    Network(NetworkError),
    BodyTooLarge {
        limit: usize,
    },
    Conflict {
        path: PathBuf,
        temporary: Option<PathBuf>,
    },
}

impl Error {
    pub(crate) fn config(
        path: impl Into<PathBuf>,
        field: impl Into<String>,
        message: &'static str,
    ) -> Self {
        Self::Config {
            path: path.into(),
            field: field.into(),
            message,
        }
    }

    pub(crate) fn io(path: impl Into<PathBuf>, error: io::Error) -> Self {
        Self::Io {
            path: path.into(),
            kind: error.kind(),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, kind } => {
                write!(f, "Could not access {} ({kind:?})", path.display())
            }
            Self::Yaml { path, line, column } => {
                write!(f, "Invalid YAML at {}:{line}:{column}", path.display())
            }
            Self::Config {
                path,
                field,
                message,
            } => write!(f, "{} · {field}: {message}", path.display()),
            Self::MissingVariable { name, field } => {
                write!(f, "Variable '{name}' is missing in {field}")
            }
            Self::Cancelled => f.write_str("Request canceled"),
            Self::Timeout { timeout_ms } => {
                write!(f, "Request timed out after {timeout_ms} ms")
            }
            Self::Network(NetworkError::Connect) => {
                f.write_str("Could not connect to the server (DNS, TCP, or TLS)")
            }
            Self::Network(NetworkError::Redirect) => {
                f.write_str("Redirect rejected or redirect limit exceeded")
            }
            Self::Network(NetworkError::Response) => {
                f.write_str("Could not finish reading the response")
            }
            Self::Network(NetworkError::Transport) => f.write_str("HTTP transport failed"),
            Self::BodyTooLarge { limit } => {
                write!(f, "Response exceeds the in-memory limit of {limit} bytes")
            }
            Self::Conflict { path, temporary } => {
                write!(
                    f,
                    "Conflict: {} changed or was deleted. Reload before saving.",
                    path.display()
                )?;
                if let Some(file) = temporary {
                    write!(f, " Draft preserved at {}", file.display())?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for Error {}
