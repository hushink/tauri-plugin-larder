use serde::ser::{Serialize, SerializeStruct, Serializer};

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

    #[error("`resume` requires the software id of the crashed install")]
    MissingSoftwareId,
}

impl Error {
    /// A stable, locale-independent code the WebView can branch on.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Larder(error) => larder_code(error),
            Self::UnknownSoftware(_) => "unknownSoftware",
            Self::UnknownApproval(_) => "unknownApproval",
            Self::MissingHandoff(_) => "missingHandoff",
            Self::MissingSoftwareId => "missingSoftwareId",
        }
    }
}

fn larder_code(error: &larder::Error) -> &'static str {
    use larder::Error;
    match error {
        Error::Cancelled | Error::UserCancelled => "cancelled",
        Error::ApprovalDenied { .. } => "approvalDenied",
        Error::RiskDenied { .. } => "riskDenied",
        Error::DowngradeDenied { .. } => "downgradeDenied",
        Error::Elevation(_) => "elevation",
        Error::RebootRequired => "rebootRequired",
        Error::AlreadyInstalled { .. } => "alreadyInstalled",
        Error::Locked { .. } => "rootLocked",
        Error::RecoveryRequired { .. } => "recoveryRequired",
        Error::UnsupportedInstaller { .. } => "unsupportedInstaller",
        Error::Signature { .. }
        | Error::InvalidSha256 { .. }
        | Error::VerifyMismatch { .. }
        | Error::SizeMismatch { .. } => "verificationFailed",
        Error::Source(_) => "source",
        Error::Fetch(_) => "fetch",
        _ => "larder",
    }
}

impl Serialize for Error {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut state = serializer.serialize_struct("Error", 2)?;
        state.serialize_field("code", self.code())?;
        state.serialize_field("message", &self.to_string())?;
        state.end()
    }
}
