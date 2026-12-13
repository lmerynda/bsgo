//! A Python exception as the runtime reports it: its type name and its message.
//!
//! Reasons and errors written by the Python runtime read `f"{type(exc).__name__}: {exc}"`
//! ("RuntimeError: game_window_not_in_front"); routines catch some kinds and not others
//! (`except RuntimeError`, `except ValueError`). This keeps both parts.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exception {
    pub kind: String,
    pub message: String,
}

impl Exception {
    pub fn new(kind: &str, message: impl Into<String>) -> Self {
        Exception { kind: kind.into(), message: message.into() }
    }

    pub fn runtime(message: impl Into<String>) -> Self {
        Exception::new("RuntimeError", message)
    }

    pub fn value(message: impl Into<String>) -> Self {
        Exception::new("ValueError", message)
    }

    /// `f"{type(exc).__name__}: {exc}"`.
    pub fn described(&self) -> String {
        format!("{}: {}", self.kind, self.message)
    }
}

impl std::fmt::Display for Exception {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Exception {}
