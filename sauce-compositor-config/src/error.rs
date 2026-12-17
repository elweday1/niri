use std::fmt;

/// Error returned when converting or validating a [`sauce_compositor_ipc::CompositorState`]
/// into a runtime [`crate::Config`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError(pub String);

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

impl From<String> for ConfigError {
    fn from(s: String) -> Self {
        Self(s)
    }
}

impl From<&str> for ConfigError {
    fn from(s: &str) -> Self {
        Self(s.to_owned())
    }
}
