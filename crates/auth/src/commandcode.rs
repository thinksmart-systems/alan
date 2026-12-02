//! Command Code browser sign-in and API key validation.

use std::fmt;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use reqwest::StatusCode;
use tokio::net::TcpListener;
use url::Url;

use crate::browser::{self, LoopbackCallbackError};

mod callback;
#[cfg(test)]
mod tests;

const API_BASE_URL: &str = "https://api.commandcode.ai";
const CALLBACK_PATH: &str = "/callback";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Upstream URLs and loopback listener settings for Command Code browser sign-in.
#[derive(Debug, Clone)]
pub struct CommandCodeLoginConfig {
    pub studio_base_url: String,
    pub api_base_url: String,
    pub start_port: u16,
    pub port_range: u16,
    pub allowed_origins: Vec<String>,
}

impl Default for CommandCodeLoginConfig {
    fn default() -> Self {
        Self {
            studio_base_url: "https://commandcode.ai".into(),
            api_base_url: API_BASE_URL.into(),
            start_port: 5959,
            port_range: 10,
            allowed_origins: vec![
                "https://commandcode.ai".into(),
                "https://staging.commandcode.ai".into(),
                "http://localhost:3000".into(),
            ],
        }
    }
}

impl CommandCodeLoginConfig {
    /// Override the studio and API bases while keeping default listener settings.
    pub fn with_base_urls(studio: impl Into<String>, api: impl Into<String>) -> Self {
        Self {
            studio_base_url: studio.into(),
            api_base_url: api.into(),
            ..Self::default()
        }
    }

    /// Try `count` ports starting at `start` before asking the OS for a free port.
    pub fn with_ports(mut self, start: u16, count: u16) -> Self {
        self.start_port = start;
        self.port_range = count;
        self
    }

    /// Replace the allowlist of browser origins.
    pub fn with_allowed_origins(mut self, origins: Vec<String>) -> Self {
        self.allowed_origins = origins;
        self
    }
}

/// Credentials and identity returned by the Command Code Studio callback.
#[derive(Clone, PartialEq, Eq)]
pub struct CommandCodeBrowserLoginSuccess {
    pub api_key: String,
    pub user_id: String,
    pub user_name: String,
    pub key_name: String,
}

impl fmt::Debug for CommandCodeBrowserLoginSuccess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CommandCodeBrowserLoginSuccess")
            .field("api_key", &"[REDACTED]")
            .field("user_id", &self.user_id)
            .field("user_name", &self.user_name)
            .field("key_name", &self.key_name)
            .finish()
    }
}

/// Bound listener for one Command Code browser sign-in.
pub struct PendingCommandCodeBrowserLogin {
    listener: TcpListener,
    authorize_url: String,
    state: String,
    allowed_origins: Vec<String>,
}

impl PendingCommandCodeBrowserLogin {
    /// Bind an IPv4 loopback port and construct the Studio authorization URL.
    pub async fn start(config: CommandCodeLoginConfig) -> Result<Self> {
        let ports =
            (0..config.port_range).map_while(|offset| config.start_port.checked_add(offset));
        let mut listener = None;
        for port in ports.chain(std::iter::once(0)) {
            match TcpListener::bind(("127.0.0.1", port)).await {
                Ok(bound) => {
                    listener = Some(bound);
                    break;
                }
                Err(error) if port == 0 => return Err(error).context("bind Command Code callback"),
                Err(_) => continue,
            }
        }
        let listener = listener.context("bind Command Code callback")?;
        let port = listener.local_addr()?.port();
        let state = browser::generate_state();
        let mut url = Url::parse(&format!(
            "{}/studio/auth/cli",
            config.studio_base_url.trim_end_matches('/')
        ))?;
        url.query_pairs_mut()
            .append_pair(
                "callback",
                &format!("http://localhost:{port}{CALLBACK_PATH}"),
            )
            .append_pair("state", &state);
        Ok(Self {
            listener,
            authorize_url: url.into(),
            state,
            allowed_origins: config.allowed_origins,
        })
    }

    /// Studio URL to open or display to the user.
    pub fn authorize_url(&self) -> &str {
        &self.authorize_url
    }

    /// Open the Studio sign-in page in the default browser.
    pub fn open_browser(&self) -> Result<()> {
        browser::open_browser(self.authorize_url()).context("open Command Code Studio sign-in")
    }

    /// Wait for a valid callback or a provider error, ignoring rejected requests.
    pub async fn wait_for_callback(
        self,
        timeout: Duration,
    ) -> Result<CommandCodeBrowserLoginSuccess> {
        tokio::time::timeout(timeout, self.receive())
            .await
            .map_err(|_| LoopbackCallbackError::TimedOut)?
    }

    async fn receive(self) -> Result<CommandCodeBrowserLoginSuccess> {
        loop {
            let (stream, _) = self.listener.accept().await?;
            if let Ok(Ok(Some(result))) = tokio::time::timeout(
                REQUEST_TIMEOUT,
                callback::handle(stream, &self.state, &self.allowed_origins),
            )
            .await
            {
                return result.map_err(Into::into);
            }
        }
    }
}

/// Check whether Command Code accepts the key on its identity endpoint.
pub async fn validate_commandcode_api_key(api_key: &str, api_base_url: Option<&str>) -> Result<()> {
    ensure!(!api_key.trim().is_empty(), "Command Code API key is empty");
    let base = api_base_url.unwrap_or(API_BASE_URL).trim_end_matches('/');
    let response = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(REQUEST_TIMEOUT)
        .build()?
        .get(format!("{base}/alpha/whoami"))
        .bearer_auth(api_key)
        .send()
        .await
        .context("Command Code identity request failed")?;
    let status: StatusCode = response.status();
    ensure!(
        status.is_success(),
        "Command Code identity request returned {status}"
    );
    Ok(())
}
