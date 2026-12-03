/// Why a call failed.
///
/// A plugin sends the first six kinds. The last three are set by the host
/// (`ProcessProvider`) and never cross the pipe as themselves.
#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("unsupported")]
    Unsupported,
    #[error("authentication failed: {0}")]
    Auth(String),
    #[error("rate limited: {0}")]
    Limited(String),
    #[error("blocked: {0}")]
    Blocked(String),
    #[error("bad request: {0}")]
    BadRequest(String),
    #[error("{0}")]
    Internal(String),
    // Set by the host, never sent by a plugin:
    #[error("timed out")]
    Timeout,
    #[error("plugin process failed: {0}")]
    Crashed(String),
    #[error("incompatible plugin: {0}")]
    Incompatible(String),
}

impl ProviderError {
    /// "unsupported", "auth", "limited", "blocked", "bad_request", "internal",
    /// "timeout", "crashed", "incompatible".
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Unsupported => "unsupported",
            Self::Auth(_) => "auth",
            Self::Limited(_) => "limited",
            Self::Blocked(_) => "blocked",
            Self::BadRequest(_) => "bad_request",
            Self::Internal(_) => "internal",
            Self::Timeout => "timeout",
            Self::Crashed(_) => "crashed",
            Self::Incompatible(_) => "incompatible",
        }
    }

    /// The inner text; "" for Unsupported and Timeout.
    pub fn detail(&self) -> &str {
        match self {
            Self::Unsupported | Self::Timeout => "",
            Self::Auth(s)
            | Self::Limited(s)
            | Self::Blocked(s)
            | Self::BadRequest(s)
            | Self::Internal(s)
            | Self::Crashed(s)
            | Self::Incompatible(s) => s,
        }
    }
}
