//! Shared view state machine and secret-hygiene buffer for both `Login` (`--mode greeter`)
//! and `Lock` (`--mode lock`) flows (`ADR-0076`).

use std::fmt;

use super::{CompositorChoice, GreeterMode};

/// Maximum password length accepted in interactive buffers (guards against unbounded allocation).
pub const MAX_SECRET_BYTES: usize = 1024;
/// Maximum visual dot count shown in password indicators.
pub const MAX_DISPLAY_DOTS: usize = 32;

/// Zeroizing UTF-8 secret buffer whose `Debug` output never reveals its contents.
#[derive(Default, PartialEq, Eq)]
pub struct SecretBuffer {
    bytes: Vec<u8>,
}

impl SecretBuffer {
    /// Construct an empty secret buffer.
    pub fn new() -> Self {
        Self { bytes: Vec::new() }
    }

    /// Construct a secret buffer from UTF-8 bytes.
    pub fn from_str_secret(raw: &str) -> Self {
        let mut bytes = Vec::with_capacity(raw.len().min(MAX_SECRET_BYTES));
        let mut end = 0usize;
        for ch in raw.chars() {
            let next = end + ch.len_utf8();
            if next > MAX_SECRET_BYTES {
                break;
            }
            end = next;
        }
        bytes.extend_from_slice(&raw.as_bytes()[..end]);
        Self { bytes }
    }

    /// Replace contents with `raw`, scrubbing the previous bytes first.
    pub fn replace_with(&mut self, raw: &str) {
        self.clear();
        let mut end = 0usize;
        for ch in raw.chars() {
            let next = end + ch.len_utf8();
            if next > MAX_SECRET_BYTES {
                break;
            }
            end = next;
        }
        self.bytes.extend_from_slice(&raw.as_bytes()[..end]);
    }

    /// Append one Unicode character if within [`MAX_SECRET_BYTES`].
    pub fn push_char(&mut self, ch: char) -> bool {
        let mut encoded = [0u8; 4];
        let slice = ch.encode_utf8(&mut encoded).as_bytes();
        if self.bytes.len().saturating_add(slice.len()) > MAX_SECRET_BYTES {
            return false;
        }
        self.bytes.extend_from_slice(slice);
        true
    }

    /// Remove the last Unicode scalar value, scrubbing the popped trailing bytes.
    pub fn pop_char(&mut self) -> bool {
        let Some(last_char) = self.as_str().chars().next_back() else {
            return false;
        };
        let keep = self.bytes.len().saturating_sub(last_char.len_utf8());
        self.bytes[keep..].fill(0);
        std::hint::black_box(self.bytes.as_slice());
        self.bytes.truncate(keep);
        true
    }

    /// Read the secret as a UTF-8 string slice (never log this).
    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.bytes).unwrap_or("")
    }

    /// Read the raw UTF-8 bytes (never log this).
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Number of Unicode scalar values currently buffered (for masked dot display).
    pub fn char_count(&self) -> usize {
        self.as_str().chars().count()
    }

    /// Whether no secret characters are currently entered.
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// Take ownership of the secret bytes and leave `self` scrubbed and empty.
    pub fn take(&mut self) -> Self {
        let taken = std::mem::take(&mut self.bytes);
        Self { bytes: taken }
    }

    /// Overwrite every allocated byte with zero and clear the buffer.
    pub fn clear(&mut self) {
        self.bytes.fill(0);
        std::hint::black_box(self.bytes.as_slice());
        self.bytes.clear();
    }
}

impl fmt::Debug for SecretBuffer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SecretBuffer([REDACTED; {} bytes])", self.bytes.len())
    }
}

impl Drop for SecretBuffer {
    fn drop(&mut self) {
        self.clear();
    }
}

/// Interactive PAM / `greetd` prompt category surfaced to the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthPromptKind {
    Visible,
    Secret,
    Info,
    Error,
}

/// Active PAM / `greetd` prompt displayed on the greeter or lock card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthPrompt {
    pub kind: AuthPromptKind,
    pub message: String,
}

/// One-shot credentials payload yielded by [`GreeterViewState::begin_submit`].
#[derive(Debug)]
pub struct SubmitPayload {
    pub username: String,
    pub secret: SecretBuffer,
    pub compositor: CompositorChoice,
}

/// Shared greeter/lock view state machine (zero secrets in `Debug`, zero secret logging).
#[derive(Debug)]
pub struct GreeterViewState {
    pub mode: GreeterMode,
    pub username: String,
    secret: SecretBuffer,
    pub prompt: Option<AuthPrompt>,
    pub error: Option<String>,
    pub status: Option<String>,
    pub busy: bool,
    pub compositor: CompositorChoice,
    pub authenticated: bool,
}

impl GreeterViewState {
    /// Construct a fresh view state for either `Greeter` (login) or `Lock` mode.
    pub fn new(
        mode: GreeterMode,
        default_compositor: CompositorChoice,
        initial_username: impl Into<String>,
    ) -> Self {
        Self {
            mode,
            username: initial_username.into(),
            secret: SecretBuffer::new(),
            prompt: None,
            error: None,
            status: None,
            busy: false,
            compositor: default_compositor,
            authenticated: false,
        }
    }

    /// Update username (ignored in `Lock` mode where the locked session user is fixed).
    pub fn set_username(&mut self, username: impl Into<String>) {
        if self.mode == GreeterMode::Greeter && !self.busy {
            self.username = username.into();
            self.error = None;
        }
    }

    /// Replace the interactive secret buffer (used by NSH controlled inputs).
    pub fn replace_secret(&mut self, raw: &str) {
        if !self.busy {
            self.secret.replace_with(raw);
            self.error = None;
        }
    }

    /// Append one character from Wayland keyboard input (used by `ext-session-lock-v1`).
    pub fn push_secret_char(&mut self, ch: char) -> bool {
        if self.busy {
            return false;
        }
        self.error = None;
        self.secret.push_char(ch)
    }

    /// Backspace one character from Wayland keyboard input.
    pub fn pop_secret_char(&mut self) -> bool {
        if self.busy {
            return false;
        }
        self.secret.pop_char()
    }

    /// Clear and zero the buffered secret immediately (e.g. Escape or Ctrl+U).
    pub fn clear_secret(&mut self) {
        self.secret.clear();
    }

    /// Count of masked dots to display for the current secret buffer.
    pub fn masked_dots(&self) -> usize {
        self.secret.char_count().min(MAX_DISPLAY_DOTS)
    }

    /// Raw character count of the buffered secret (never reveals characters).
    pub fn secret_char_len(&self) -> usize {
        self.secret.char_count()
    }

    /// Whether the secret buffer is currently empty.
    pub fn secret_is_empty(&self) -> bool {
        self.secret.is_empty()
    }

    /// Toggle between `alan-comp` (default) and `niri` fallback (Greeter mode only).
    pub fn toggle_compositor(&mut self) {
        if self.mode == GreeterMode::Greeter && !self.busy {
            self.compositor = self.compositor.toggled();
        }
    }

    /// Validate fields, move & zero the secret buffer into a [`SubmitPayload`], and mark busy.
    pub fn begin_submit(&mut self) -> Result<SubmitPayload, &'static str> {
        if self.busy {
            return Err("Authentication already in progress");
        }
        let trimmed_user = self.username.trim().to_string();
        if trimmed_user.is_empty() {
            self.error = Some("Enter a username".to_string());
            return Err("Enter a username");
        }
        if self.mode == GreeterMode::Lock && self.secret.is_empty() {
            self.error = Some("Enter your password to unlock".to_string());
            return Err("Enter your password to unlock");
        }
        let secret = self.secret.take();
        self.error = None;
        self.busy = true;
        self.status = Some(match self.mode {
            GreeterMode::Greeter => "Signing in…".to_string(),
            GreeterMode::Lock => "Unlocking…".to_string(),
        });
        Ok(SubmitPayload {
            username: trimmed_user,
            secret,
            compositor: self.compositor,
        })
    }

    /// Record an interactive PAM / `greetd` auth challenge prompt and clear any stale secret.
    pub fn apply_auth_prompt(&mut self, kind: AuthPromptKind, message: impl Into<String>) {
        self.secret.clear();
        self.busy = false;
        self.status = None;
        let message = message.into();
        if kind == AuthPromptKind::Error {
            self.error = Some(message.clone());
        } else {
            self.error = None;
        }
        self.prompt = Some(AuthPrompt { kind, message });
    }

    /// Record authentication failure, scrubbing any buffered secret immediately.
    pub fn apply_failure(&mut self, message: impl Into<String>) {
        self.secret.clear();
        self.busy = false;
        self.status = None;
        self.authenticated = false;
        self.error = Some(message.into());
    }

    /// Record verified authentication success, scrubbing any remaining secret bytes.
    pub fn apply_success(&mut self) {
        self.secret.clear();
        self.busy = false;
        self.error = None;
        self.prompt = None;
        self.status = Some(match self.mode {
            GreeterMode::Greeter => "Starting session…".to_string(),
            GreeterMode::Lock => "Unlocked".to_string(),
        });
        self.authenticated = true;
    }

    /// Reset an interrupted or cancelled authentication attempt cleanly.
    pub fn cancel_and_reset(&mut self) {
        self.secret.clear();
        self.busy = false;
        self.status = None;
        self.prompt = None;
    }
}
