//! Pure-Rust typed `greetd` Unix-socket IPC client (`$GREETD_SOCK`).
//!
//! Wire framing follows `greetd-ipc` (`man 7 greetd-ipc`): a 4-byte native-endian unsigned
//! length prefix followed by a UTF-8 JSON object (`<= 64 KiB`). Secret responses are redacted
//! in `Debug` output and never written to logs.

use std::fmt;
use std::io;
#[cfg(unix)]
use std::os::unix::fs::FileTypeExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
#[cfg(unix)]
use tokio::io::{AsyncReadExt, AsyncWriteExt};
#[cfg(unix)]
use tokio::net::UnixStream;

use super::state::{AuthPromptKind, SecretBuffer};

/// Environment variable providing the live `greetd` IPC socket path.
pub const ENV_GREETD_SOCK: &str = "GREETD_SOCK";

/// Maximum accepted `greetd` wire payload size (`64 KiB`, fail-closed before allocation).
pub const MAX_GREETD_MESSAGE_BYTES: usize = 64 * 1024;

/// Typed requests sent from `alan-greeter` to `greetd`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum GreetdRequest {
    CreateSession {
        username: String,
    },
    PostAuthMessageResponse {
        #[serde(skip_serializing_if = "Option::is_none")]
        response: Option<String>,
    },
    StartSession {
        cmd: Vec<String>,
        env: Vec<String>,
    },
    CancelSession,
}

impl fmt::Debug for GreetdRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CreateSession { username } => f
                .debug_struct("CreateSession")
                .field("username", username)
                .finish(),
            Self::PostAuthMessageResponse { response } => f
                .debug_struct("PostAuthMessageResponse")
                .field("response", &response.as_ref().map(|_| "[REDACTED]"))
                .finish(),
            Self::StartSession { cmd, env } => f
                .debug_struct("StartSession")
                .field("cmd", cmd)
                .field("env", env)
                .finish(),
            Self::CancelSession => write!(f, "CancelSession"),
        }
    }
}

/// Error classification returned by `greetd`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GreetdErrorType {
    AuthError,
    Error,
}

/// PAM challenge classification returned by `greetd`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GreetdAuthMessageType {
    Visible,
    Secret,
    Info,
    Error,
}

impl From<GreetdAuthMessageType> for AuthPromptKind {
    fn from(kind: GreetdAuthMessageType) -> Self {
        match kind {
            GreetdAuthMessageType::Visible => Self::Visible,
            GreetdAuthMessageType::Secret => Self::Secret,
            GreetdAuthMessageType::Info => Self::Info,
            GreetdAuthMessageType::Error => Self::Error,
        }
    }
}

/// Typed responses received from `greetd`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum GreetdResponse {
    Success,
    Error {
        error_type: GreetdErrorType,
        description: String,
    },
    AuthMessage {
        auth_message_type: GreetdAuthMessageType,
        auth_message: String,
    },
}

/// Fail-closed error type for `greetd` IPC operations.
#[derive(Debug)]
pub enum GreetdClientError {
    MissingSocketEnv,
    InvalidSocketPath(String),
    Io(io::Error),
    Json(serde_json::Error),
    EmptyFrame,
    FrameTooLarge { len: usize, max: usize },
    InvalidRequest(String),
    AuthFailed(String),
    DaemonError(String),
    UnexpectedResponse(String),
}

impl fmt::Display for GreetdClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingSocketEnv => write!(f, "{ENV_GREETD_SOCK} is not set"),
            Self::InvalidSocketPath(msg) => write!(f, "invalid greetd socket path: {msg}"),
            Self::Io(err) => write!(f, "greetd I/O error: {err}"),
            Self::Json(err) => write!(f, "greetd JSON error: {err}"),
            Self::EmptyFrame => write!(f, "greetd sent an empty frame"),
            Self::FrameTooLarge { len, max } => {
                write!(f, "greetd frame length {len} exceeds {max} bytes")
            }
            Self::InvalidRequest(msg) => write!(f, "invalid greetd request: {msg}"),
            Self::AuthFailed(msg) => write!(f, "{msg}"),
            Self::DaemonError(msg) => write!(f, "greetd error: {msg}"),
            Self::UnexpectedResponse(msg) => write!(f, "unexpected greetd response: {msg}"),
        }
    }
}

impl std::error::Error for GreetdClientError {}

impl From<io::Error> for GreetdClientError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<serde_json::Error> for GreetdClientError {
    fn from(err: serde_json::Error) -> Self {
        Self::Json(err)
    }
}

/// Resolve `$GREETD_SOCK` from the environment.
pub fn resolve_greetd_socket_path() -> Result<PathBuf, GreetdClientError> {
    let raw = std::env::var_os(ENV_GREETD_SOCK).ok_or(GreetdClientError::MissingSocketEnv)?;
    if raw.is_empty() {
        return Err(GreetdClientError::MissingSocketEnv);
    }
    Ok(PathBuf::from(raw))
}

/// Encode a `greetd` request with its 4-byte native-endian length prefix.
pub fn encode_request(req: &GreetdRequest) -> Result<Vec<u8>, GreetdClientError> {
    validate_request(req)?;
    let mut payload = serde_json::to_vec(req)?;
    let res = (|| {
        if payload.is_empty() {
            return Err(GreetdClientError::EmptyFrame);
        }
        if payload.len() > MAX_GREETD_MESSAGE_BYTES {
            return Err(GreetdClientError::FrameTooLarge {
                len: payload.len(),
                max: MAX_GREETD_MESSAGE_BYTES,
            });
        }
        let len_u32 =
            u32::try_from(payload.len()).map_err(|_| GreetdClientError::FrameTooLarge {
                len: payload.len(),
                max: MAX_GREETD_MESSAGE_BYTES,
            })?;
        let mut out = Vec::with_capacity(4 + payload.len());
        out.extend_from_slice(&len_u32.to_ne_bytes());
        out.extend_from_slice(&payload);
        Ok(out)
    })();
    payload.fill(0);
    std::hint::black_box(payload.as_slice());
    res
}

/// Validate request invariants fail-closed before serialization.
pub fn validate_request(req: &GreetdRequest) -> Result<(), GreetdClientError> {
    match req {
        GreetdRequest::CreateSession { username } => {
            if username.trim().is_empty() || username.contains('\0') {
                return Err(GreetdClientError::InvalidRequest(
                    "username must be non-empty and contain no NUL bytes".to_string(),
                ));
            }
        }
        GreetdRequest::PostAuthMessageResponse { response } => {
            if let Some(resp) = response
                && resp.contains('\0')
            {
                return Err(GreetdClientError::InvalidRequest(
                    "auth response must not contain NUL bytes".to_string(),
                ));
            }
        }
        GreetdRequest::StartSession { cmd, env } => {
            if cmd.is_empty() || cmd[0].trim().is_empty() {
                return Err(GreetdClientError::InvalidRequest(
                    "start_session cmd must not be empty".to_string(),
                ));
            }
            if cmd.iter().chain(env.iter()).any(|s| s.contains('\0')) {
                return Err(GreetdClientError::InvalidRequest(
                    "start_session cmd/env must not contain NUL bytes".to_string(),
                ));
            }
        }
        GreetdRequest::CancelSession => {}
    }
    Ok(())
}

/// Async client connected to a `greetd` Unix stream socket.
#[cfg(unix)]
pub struct GreetdClient {
    stream: UnixStream,
}

#[cfg(unix)]
impl GreetdClient {
    /// Connect to `socket_path`, verifying that it is an actual Unix socket fail-closed.
    pub async fn connect(socket_path: impl AsRef<Path>) -> Result<Self, GreetdClientError> {
        let path = socket_path.as_ref();
        let meta = std::fs::symlink_metadata(path).map_err(|err| {
            GreetdClientError::InvalidSocketPath(format!("{}: {err}", path.display()))
        })?;
        if !meta.file_type().is_socket() {
            return Err(GreetdClientError::InvalidSocketPath(format!(
                "{} is not a Unix socket",
                path.display()
            )));
        }
        let stream = UnixStream::connect(path).await?;
        Ok(Self { stream })
    }

    /// Connect using `$GREETD_SOCK`.
    pub async fn connect_env() -> Result<Self, GreetdClientError> {
        let path = resolve_greetd_socket_path()?;
        Self::connect(path).await
    }

    /// Send one typed request and read one bounded response frame.
    pub async fn roundtrip(
        &mut self,
        req: &GreetdRequest,
    ) -> Result<GreetdResponse, GreetdClientError> {
        let mut frame = encode_request(req)?;
        let write_res = self.stream.write_all(&frame).await;
        // Scrub serialized request buffer immediately in case it carried a password.
        frame.fill(0);
        std::hint::black_box(frame.as_slice());
        write_res?;
        self.stream.flush().await?;

        let mut header = [0u8; 4];
        self.stream.read_exact(&mut header).await?;
        let payload_len = u32::from_ne_bytes(header) as usize;
        if payload_len == 0 {
            return Err(GreetdClientError::EmptyFrame);
        }
        if payload_len > MAX_GREETD_MESSAGE_BYTES {
            return Err(GreetdClientError::FrameTooLarge {
                len: payload_len,
                max: MAX_GREETD_MESSAGE_BYTES,
            });
        }
        let mut buf = vec![0u8; payload_len];
        self.stream.read_exact(&mut buf).await?;
        let resp: GreetdResponse = serde_json::from_slice(&buf)?;
        Ok(resp)
    }

    /// Best-effort `cancel_session` cleanup after an aborted or failed authentication attempt.
    pub async fn cancel_best_effort(&mut self) {
        let _ = self.roundtrip(&GreetdRequest::CancelSession).await;
    }

    /// Run a complete PAM conversation (`create_session` -> zero or more `auth_message` steps ->
    /// `start_session`), canceling the session automatically on any auth error.
    ///
    /// `on_challenge` is invoked for each `Secret` or `Visible` PAM prompt; `Info` and `Error`
    /// notices are automatically acknowledged with `response: None` after notifying `on_notice`.
    pub async fn authenticate_and_start<FNotice, FPrompt>(
        &mut self,
        username: &str,
        cmd: Vec<String>,
        env: Vec<String>,
        mut on_notice: FNotice,
        mut on_challenge: FPrompt,
    ) -> Result<(), GreetdClientError>
    where
        FNotice: FnMut(GreetdAuthMessageType, &str),
        FPrompt: FnMut(GreetdAuthMessageType, &str) -> Option<SecretBuffer>,
    {
        const MAX_PAM_ROUNDS: usize = 16;

        let mut response = self
            .roundtrip(&GreetdRequest::CreateSession {
                username: username.to_string(),
            })
            .await?;

        for _ in 0..MAX_PAM_ROUNDS {
            match response {
                GreetdResponse::Success => {
                    let start = self
                        .roundtrip(&GreetdRequest::StartSession { cmd, env })
                        .await?;
                    return match start {
                        GreetdResponse::Success => Ok(()),
                        GreetdResponse::Error {
                            error_type: GreetdErrorType::AuthError,
                            description,
                        } => {
                            self.cancel_best_effort().await;
                            Err(GreetdClientError::AuthFailed(description))
                        }
                        GreetdResponse::Error {
                            error_type: GreetdErrorType::Error,
                            description,
                        } => {
                            self.cancel_best_effort().await;
                            Err(GreetdClientError::DaemonError(description))
                        }
                        other => {
                            self.cancel_best_effort().await;
                            Err(GreetdClientError::UnexpectedResponse(format!("{other:?}")))
                        }
                    };
                }
                GreetdResponse::AuthMessage {
                    auth_message_type,
                    auth_message,
                } => match auth_message_type {
                    GreetdAuthMessageType::Info | GreetdAuthMessageType::Error => {
                        on_notice(auth_message_type, &auth_message);
                        response = self
                            .roundtrip(&GreetdRequest::PostAuthMessageResponse { response: None })
                            .await?;
                    }
                    GreetdAuthMessageType::Secret | GreetdAuthMessageType::Visible => {
                        let Some(mut answer) = on_challenge(auth_message_type, &auth_message)
                        else {
                            self.cancel_best_effort().await;
                            return Err(GreetdClientError::AuthFailed(auth_message));
                        };
                        let mut req = GreetdRequest::PostAuthMessageResponse {
                            response: Some(answer.as_str().to_string()),
                        };
                        answer.clear();
                        let res = self.roundtrip(&req).await;
                        if let GreetdRequest::PostAuthMessageResponse {
                            response: Some(ref mut s),
                        } = req
                        {
                            let zeros = "\0".repeat(s.len());
                            s.replace_range(.., &zeros);
                            s.clear();
                        }
                        response = res?;
                    }
                },
                GreetdResponse::Error {
                    error_type: GreetdErrorType::AuthError,
                    description,
                } => {
                    self.cancel_best_effort().await;
                    return Err(GreetdClientError::AuthFailed(description));
                }
                GreetdResponse::Error {
                    error_type: GreetdErrorType::Error,
                    description,
                } => {
                    self.cancel_best_effort().await;
                    return Err(GreetdClientError::DaemonError(description));
                }
            }
        }

        self.cancel_best_effort().await;
        Err(GreetdClientError::DaemonError(
            "PAM conversation exceeded maximum rounds".to_string(),
        ))
    }
}
