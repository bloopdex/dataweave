//! One error type for the whole system, mapped onto the CLI exit-code contract (docs/product.md).

use std::fmt;

/// What went wrong, at the level the user acts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// The specification is invalid (diagnostics carry the locations).
    InvalidSpec,
    /// A precondition is not met; nothing was done (non-empty destination, changed spec on resume, …).
    Precondition,
    /// Connecting to or talking with a database failed.
    Connection,
    /// The database rejected a statement.
    Database,
    /// A row could not be transformed or written under the `fail` policy.
    RowError,
    /// The destination ledger is missing, malformed or of an unknown version.
    Ledger,
    /// A bug in Weftcheck.
    Internal,
}

impl ErrorKind {
    /// Exit code: 2 = nothing was done because input or a precondition is wrong; 3 = failed part-way, resumable.
    pub fn exit_code(self) -> i32 {
        match self {
            ErrorKind::InvalidSpec | ErrorKind::Precondition => 2,
            _ => 3,
        }
    }

    /// Whether retrying the same operation after reconnecting may succeed.
    pub fn is_transient(self) -> bool {
        matches!(self, ErrorKind::Connection)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Error {
    pub kind: ErrorKind,
    pub message: String,
    pub hint: Option<String>,
    /// Spec diagnostics, when `kind` is `InvalidSpec`.
    pub diagnostics: Vec<Diagnostic>,
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Error {
            kind,
            message: message.into(),
            hint: None,
            diagnostics: Vec::new(),
        }
    }
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }
    pub fn precondition(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Precondition, message)
    }
    pub fn connection(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Connection, message)
    }
    pub fn database(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Database, message)
    }
    pub fn ledger(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Ledger, message)
    }
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Internal, message)
    }
    pub fn spec(diagnostics: Vec<Diagnostic>) -> Self {
        let errors = diagnostics.iter().filter(|d| d.severity == Severity::Error).count();
        Error {
            kind: ErrorKind::InvalidSpec,
            message: format!("the specification has {errors} error(s)"),
            hint: None,
            diagnostics,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)?;
        if let Some(h) = &self.hint {
            write!(f, " (hint: {h})")?;
        }
        Ok(())
    }
}

impl std::error::Error for Error {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Warning,
    Error,
}

/// A located finding about the specification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub severity: Severity,
    /// Stable code: `E0xx` errors, `W0xx` warnings (listed in docs/diagnostics.md).
    pub code: &'static str,
    pub message: String,
    /// 1-based line and column in the spec file, when known.
    pub location: Option<(usize, usize)>,
    pub hint: Option<String>,
}

impl Diagnostic {
    pub fn error(code: &'static str, message: impl Into<String>) -> Self {
        Diagnostic {
            severity: Severity::Error,
            code,
            message: message.into(),
            location: None,
            hint: None,
        }
    }
    pub fn warning(code: &'static str, message: impl Into<String>) -> Self {
        Diagnostic {
            severity: Severity::Warning,
            code,
            message: message.into(),
            location: None,
            hint: None,
        }
    }
    pub fn at(mut self, location: Option<(usize, usize)>) -> Self {
        self.location = location;
        self
    }
    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sev = match self.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        match self.location {
            Some((l, c)) => write!(f, "{l}:{c}: {sev}[{}]: {}", self.code, self.message)?,
            None => write!(f, "{sev}[{}]: {}", self.code, self.message)?,
        }
        if let Some(h) = &self.hint {
            write!(f, "\n    hint: {h}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_codes_follow_the_contract() {
        assert_eq!(ErrorKind::InvalidSpec.exit_code(), 2);
        assert_eq!(ErrorKind::Precondition.exit_code(), 2);
        for k in [
            ErrorKind::Connection,
            ErrorKind::Database,
            ErrorKind::RowError,
            ErrorKind::Ledger,
            ErrorKind::Internal,
        ] {
            assert_eq!(k.exit_code(), 3, "{k:?}");
        }
    }

    #[test]
    fn diagnostics_render_location_code_and_hint() {
        let d = Diagnostic::error("E010", "bad").at(Some((3, 7))).hint("fix it");
        assert_eq!(d.to_string(), "3:7: error[E010]: bad\n    hint: fix it");
    }
}
