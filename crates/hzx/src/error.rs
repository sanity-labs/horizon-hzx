use thiserror::Error;

pub const AUTH_SPACE_KEY_HINT: &str =
    "Use a user API token (Settings → API tokens), not a space access key — both start with `persona_pat_`.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCode {
    Usage,
    BadData,
    PayloadTooLarge,
    ServerUnavailable,
    BadRequest,
    ServerTooOld,
    ServerError,
    Internal,
    OutcomeUnknown,
    SessionBusy,
    AuthInvalid,
    AuthMissing,
    ConfigError,
    NotFound,
    WaitTimeout,
    Interrupted,
}

impl ErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Usage => "usage",
            Self::BadData => "bad_data",
            Self::PayloadTooLarge => "payload_too_large",
            Self::ServerUnavailable => "server_unavailable",
            Self::BadRequest => "bad_request",
            Self::ServerTooOld => "server_too_old",
            Self::ServerError => "server_error",
            Self::Internal => "internal",
            Self::OutcomeUnknown => "outcome_unknown",
            Self::SessionBusy => "session_busy",
            Self::AuthInvalid => "auth_invalid",
            Self::AuthMissing => "auth_missing",
            Self::ConfigError => "config_error",
            Self::NotFound => "not_found",
            Self::WaitTimeout => "wait_timeout",
            Self::Interrupted => "interrupted",
        }
    }

    pub fn exit_code(self) -> i32 {
        match self {
            Self::Usage => 64,
            Self::BadData | Self::PayloadTooLarge => 65,
            Self::ServerUnavailable | Self::BadRequest | Self::ServerTooOld | Self::ServerError => {
                69
            }
            Self::Internal => 70,
            Self::OutcomeUnknown | Self::SessionBusy => 75,
            Self::AuthInvalid | Self::AuthMissing => 77,
            Self::ConfigError => 78,
            Self::NotFound => 79,
            Self::WaitTimeout => 124,
            Self::Interrupted => 130,
        }
    }
}

#[derive(Debug, Error)]
#[error("{message}")]
pub struct HzxError {
    pub code: ErrorCode,
    pub message: String,
    pub hint: Option<String>,
}

impl HzxError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            hint: None,
        }
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    pub fn exit_code(&self) -> i32 {
        self.code.exit_code()
    }

    pub fn usage(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::Usage, msg)
    }

    pub fn bad_data(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::BadData, msg)
    }

    pub fn payload_too_large(bytes: usize, limit: usize) -> Self {
        Self::new(
            ErrorCode::PayloadTooLarge,
            format!(
                "command + environment is {bytes} bytes, exceeding the safety cap of {limit} bytes (server limit 1 MiB)"
            ),
        )
        .with_hint("Unset large variables, reduce stdin input, or reset the session with `hzx session rm <name>`.")
    }

    pub fn server_unavailable(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::ServerUnavailable, msg)
    }

    pub fn bad_request(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::BadRequest, msg)
    }

    pub fn server_too_old(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::ServerTooOld, msg)
    }

    pub fn server_error(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::ServerError, msg)
    }

    pub fn internal(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::Internal, msg)
    }

    pub fn outcome_unknown(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::OutcomeUnknown, msg).with_hint(
            "The request was sent and may have had side effects; hzx does not auto-retry exec.",
        )
    }

    pub fn session_busy(name: &str) -> Self {
        Self::new(
            ErrorCode::SessionBusy,
            format!("timed out waiting for lock on session '{name}'"),
        )
        .with_hint("Another hzx process is using this session. Pick a distinct --session name for concurrent agents.")
    }

    pub fn auth_invalid(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::AuthInvalid, msg).with_hint(AUTH_SPACE_KEY_HINT)
    }

    pub fn auth_missing() -> Self {
        Self::new(ErrorCode::AuthMissing, "no API token configured")
            .with_hint("Run `hzx auth login` or set `HZX_TOKEN`.")
    }

    pub fn config(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::ConfigError, msg)
    }

    pub fn not_found(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::NotFound, msg)
    }

    pub fn wait_timeout() -> Self {
        Self::new(
            ErrorCode::WaitTimeout,
            "wait timed out before condition matched",
        )
    }

    pub fn interrupted() -> Self {
        Self::new(ErrorCode::Interrupted, "interrupted")
    }
}

pub type Result<T> = std::result::Result<T, HzxError>;
