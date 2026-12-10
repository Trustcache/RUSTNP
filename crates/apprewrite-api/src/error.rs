use apprewrite_core::Error as CoreError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiErrorKind {
    Config,
    Network,
    Timeout,
    Server,
    ViewChanged,
    Unverified,
    Other,
}

impl UiErrorKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Config => "Configuration",
            Self::Network => "Network",
            Self::Timeout => "Timed out",
            Self::Server => "Server",
            Self::ViewChanged => "Update required",
            Self::Unverified => "Unverified server contract",
            Self::Other => "Other",
        }
    }
}

/// Error information needed by widgets, without exposing worker or core types.
#[derive(Debug, Clone)]
pub struct UiError {
    pub kind: UiErrorKind,
    pub message: String,
}

impl UiError {
    pub fn disabled() -> Self {
        Self {
            kind: UiErrorKind::Config,
            message: "Live network is unavailable.".to_owned(),
        }
    }
}

impl UiError {
    pub fn from_core(err: CoreError) -> Self {
        let kind = match &err {
            CoreError::ViewChanged { .. } => UiErrorKind::ViewChanged,
            CoreError::Unverified(_) | CoreError::MissingField(_) => UiErrorKind::Unverified,
            CoreError::RequestTimeout { .. }
            | CoreError::SuspendedPollExhausted { .. }
            | CoreError::Suspended(_) => UiErrorKind::Timeout,
            CoreError::Server { .. } => UiErrorKind::Server,
            CoreError::Http(error) if error.is_timeout() => UiErrorKind::Timeout,
            CoreError::Http(_) | CoreError::HttpStatus(..) | CoreError::Url(_) => {
                UiErrorKind::Network
            }
            #[allow(unreachable_patterns)]
            _ => UiErrorKind::Other,
        };
        Self {
            kind,
            message: err.to_string(),
        }
    }
}

impl From<CoreError> for UiError {
    fn from(err: CoreError) -> Self {
        Self::from_core(err)
    }
}
