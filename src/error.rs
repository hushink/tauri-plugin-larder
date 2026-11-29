use serde::ser::{Serialize, Serializer};

/// Result alias used by the plugin commands and Rust API.
pub type Result<T> = std::result::Result<T, Error>;

/// Errors returned to the WebView and to Rust callers.
///
/// Command errors serialize as their `Display` string, matching Tauri's
/// convention for `#[tauri::command]` results.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("larder error: {0}")]
    Larder(#[from] larder::Error),

    #[error("unknown software `{0}`; register it with LarderBuilder::catalog")]
    UnknownSoftware(String),

    #[error("unknown approval request `{0}`; it may have already been answered")]
    UnknownApproval(u64),

    #[error("no pending elevation handoff for install `{0}`")]
    MissingHandoff(String),

    #[error("recovery action `{0}` is not supported; use `abandon`, `rollback`, or `resume`")]
    UnsupportedRecoveryAction(String),

    #[error("`resume` requires the software id of the crashed install")]
    MissingSoftwareId,
}

impl Serialize for Error {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.to_string().as_ref())
    }
}
