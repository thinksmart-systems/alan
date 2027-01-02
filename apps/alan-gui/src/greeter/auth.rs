//! Lock-screen password verification abstraction (`LockVerifier`) and production Linux
//! `unix_chkpwd` stdin-pipe implementation (`ADR-0076`).
//!
//! Security invariants:
//! - Passwords are ONLY passed over a private `stdin` pipe (null-terminated) and closed
//!   immediately; they NEVER appear in `argv`, environment variables, or logs.
//! - Usernames are strictly validated before process spawning (rejecting leading `-` flag
//!   injection, NUL bytes, path separators, or control characters).
//! - Verification is strictly time-bounded; hung helpers are killed and fail closed.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::state::SecretBuffer;

/// Bounded wait duration for a password verification helper invocation.
const AUTH_HELPER_TIMEOUT: Duration = Duration::from_secs(10);

/// Trusted system locations for Linux PAM's unprivileged shadow password helper (`unix_chkpwd`).
const SYSTEM_UNIX_CHKPWD_PATHS: &[&str] = &[
    "/usr/sbin/unix_chkpwd",
    "/sbin/unix_chkpwd",
    "/usr/libexec/unix_chkpwd",
];

/// Outcome of verifying a lock-screen unlock credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LockVerifyOutcome {
    /// Credential verified; caller may issue `ext_session_lock_v1.unlock_and_destroy`.
    Unlocked,
    /// Credential rejected; session MUST stay locked.
    Denied(String),
    /// Verification backend unavailable or timed out; session MUST stay locked fail-closed.
    Unavailable(String),
}

/// Abstract lock-screen password verifier (production Linux helper vs deterministic test mocks).
pub trait LockVerifier: Send + Sync {
    /// Verify `password` for `username` synchronously (called off the Wayland/UI event loop).
    fn verify(&self, username: &str, password: &SecretBuffer) -> LockVerifyOutcome;
}

/// Validate a POSIX login username fail-closed before passing it to an auth helper.
pub fn validate_username(username: &str) -> Result<(), &'static str> {
    if username.is_empty() || username.len() > 128 {
        return Err("invalid username length");
    }
    if username.starts_with('-') {
        return Err("username must not begin with '-'");
    }
    if !username
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    {
        return Err("username contains unsupported characters");
    }
    Ok(())
}

/// Resolve the invoking OS user's login name (authoritative `getpwuid_r` on Unix, falling back
/// to `$USER` / `$LOGNAME` only when passwd lookup is unavailable).
pub fn current_session_username() -> String {
    #[cfg(unix)]
    if let Some(name) = unix_current_username() {
        return name;
    }
    std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .ok()
        .filter(|u| validate_username(u).is_ok())
        .unwrap_or_default()
}

#[cfg(unix)]
fn unix_current_username() -> Option<String> {
    use std::ffi::CStr;
    use std::mem::MaybeUninit;

    // SAFETY: `geteuid()` has no preconditions and is always safe to call.
    let uid = unsafe { libc::geteuid() };
    let mut pwd = MaybeUninit::<libc::passwd>::uninit();
    let mut buf = vec![0u8; 4096];
    let mut result: *mut libc::passwd = std::ptr::null_mut();

    // SAFETY: `pwd`, `buf`, and `result` are valid writable buffers of matching sizes for
    // `getpwuid_r`; on `rc == 0 && !result.is_null()`, `(*result).pw_name` points to a
    // NUL-terminated string inside `buf`.
    let rc = unsafe {
        libc::getpwuid_r(
            uid,
            pwd.as_mut_ptr(),
            buf.as_mut_ptr().cast::<libc::c_char>(),
            buf.len(),
            &mut result,
        )
    };
    if rc != 0 || result.is_null() {
        return None;
    }
    // SAFETY: `result` is non-null and `pw_name` is a valid C string inside `buf`.
    let name_ptr = unsafe { (*result).pw_name };
    if name_ptr.is_null() {
        return None;
    }
    // SAFETY: `name_ptr` is non-null and NUL-terminated inside `buf`.
    let name = unsafe { CStr::from_ptr(name_ptr) }
        .to_str()
        .ok()?
        .to_string();
    validate_username(&name).ok()?;
    Some(name)
}

/// Production Linux lock verifier invoking `unix_chkpwd <username> nullok` over a `stdin` pipe.
#[derive(Debug, Clone)]
pub struct UnixChkpwdVerifier {
    helper_path: Option<PathBuf>,
    timeout: Duration,
}

impl UnixChkpwdVerifier {
    /// Locate the canonical system `unix_chkpwd` binary.
    pub fn system() -> Self {
        let helper_path = SYSTEM_UNIX_CHKPWD_PATHS
            .iter()
            .map(PathBuf::from)
            .find(|p| p.is_file());
        Self {
            helper_path,
            timeout: AUTH_HELPER_TIMEOUT,
        }
    }

    /// Construct a verifier pointing at an explicit executable path (used by integration tests).
    pub fn with_helper_path(path: impl Into<PathBuf>) -> Self {
        Self {
            helper_path: Some(path.into()),
            timeout: AUTH_HELPER_TIMEOUT,
        }
    }

    /// Override verification timeout (used by timeout tests).
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    fn verify_with_helper(
        &self,
        helper: &Path,
        username: &str,
        password: &SecretBuffer,
    ) -> LockVerifyOutcome {
        if let Err(reason) = validate_username(username) {
            return LockVerifyOutcome::Denied(format!("Invalid username: {reason}"));
        }
        if !helper.is_absolute() || !helper.is_file() {
            return LockVerifyOutcome::Unavailable(
                "Authentication helper is not available".to_string(),
            );
        }

        let mut child = match Command::new(helper)
            .arg(username)
            .arg("nullok")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(child) => child,
            Err(err) => {
                return LockVerifyOutcome::Unavailable(format!(
                    "Failed to invoke authentication helper: {err}"
                ));
            }
        };

        if let Some(mut stdin) = child.stdin.take() {
            let mut payload = Vec::with_capacity(password.as_bytes().len() + 1);
            payload.extend_from_slice(password.as_bytes());
            payload.push(0);
            let write_res = stdin.write_all(&payload).and_then(|()| stdin.flush());
            payload.fill(0);
            std::hint::black_box(payload.as_slice());
            drop(stdin);
            if let Err(err) = write_res {
                let _ = child.kill();
                let _ = child.wait();
                return LockVerifyOutcome::Unavailable(format!(
                    "Failed to send credentials to helper: {err}"
                ));
            }
        } else {
            let _ = child.kill();
            let _ = child.wait();
            return LockVerifyOutcome::Unavailable(
                "Authentication helper stdin pipe unavailable".to_string(),
            );
        }

        let deadline = Instant::now() + self.timeout;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    return if status.success() {
                        LockVerifyOutcome::Unlocked
                    } else {
                        LockVerifyOutcome::Denied("Incorrect password".to_string())
                    };
                }
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        return LockVerifyOutcome::Unavailable(
                            "Authentication helper timed out".to_string(),
                        );
                    }
                    std::thread::sleep(Duration::from_millis(15));
                }
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return LockVerifyOutcome::Unavailable(format!(
                        "Failed waiting on authentication helper: {err}"
                    ));
                }
            }
        }
    }
}

impl LockVerifier for UnixChkpwdVerifier {
    fn verify(&self, username: &str, password: &SecretBuffer) -> LockVerifyOutcome {
        match &self.helper_path {
            Some(helper) => self.verify_with_helper(helper, username, password),
            None => LockVerifyOutcome::Unavailable(
                "System unix_chkpwd authentication helper not found".to_string(),
            ),
        }
    }
}

/// Deterministic in-memory [`LockVerifier`] for cross-platform unit tests.
#[derive(Debug, Clone)]
pub struct MockLockVerifier {
    expected_username: String,
    expected_password: String,
}

impl MockLockVerifier {
    /// Construct a verifier accepting only `(expected_username, expected_password)`.
    pub fn new(expected_username: impl Into<String>, expected_password: impl Into<String>) -> Self {
        Self {
            expected_username: expected_username.into(),
            expected_password: expected_password.into(),
        }
    }
}

impl LockVerifier for MockLockVerifier {
    fn verify(&self, username: &str, password: &SecretBuffer) -> LockVerifyOutcome {
        if username == self.expected_username && password.as_str() == self.expected_password {
            LockVerifyOutcome::Unlocked
        } else {
            LockVerifyOutcome::Denied("Incorrect password".to_string())
        }
    }
}
