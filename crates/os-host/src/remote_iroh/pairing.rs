//! Short-lived, single-use zero-account QR / text pairing tokens and `alan/pair/1` frames.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use iroh::{EndpointAddr, EndpointId, RelayUrl};
use qrcode::QrCode;
use rand::RngExt;
use serde::{Deserialize, Serialize};

use super::PAIR_TOKEN_PREFIX;
use super::store::{PeerRole, validate_apns_token, validate_wake_bridge_url, validate_wake_secret};

/// A short-lived single-use pairing token (`alan-pair-v1:<host_node_id>:<secret>:<relay_hint>`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingToken {
    /// Destination host's Ed25519 `NodeId` (`iroh::EndpointId`).
    pub host_node_id: String,
    /// One-time hex-encoded pairing nonce (never persisted).
    #[serde(alias = "one_time_secret")]
    pub pairing_nonce: String,
    /// Optional relay URL hint (URL-encoded in the wire token string).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_hint: Option<String>,
    /// Optional direct socket addresses for fast LAN / loopback pairing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub direct_addrs: Vec<String>,
}

impl PairingToken {
    /// Encode as `alan-pair-v1:<host_node_id>:<pairing_nonce>:<relay_hint>` (with optional
    /// comma-separated direct address hints appended as a 4th field when present).
    pub fn encode(&self) -> String {
        let relay = self
            .relay_hint
            .as_deref()
            .map(percent_encode_hint)
            .unwrap_or_default();
        if self.direct_addrs.is_empty() {
            format!(
                "{PAIR_TOKEN_PREFIX}{}:{}:{}",
                self.host_node_id, self.pairing_nonce, relay
            )
        } else {
            let addrs = self
                .direct_addrs
                .iter()
                .map(|a| percent_encode_hint(a))
                .collect::<Vec<_>>()
                .join(",");
            format!(
                "{PAIR_TOKEN_PREFIX}{}:{}:{}:{}",
                self.host_node_id, self.pairing_nonce, relay, addrs
            )
        }
    }

    /// Parse a `alan-pair-v1:...` token string.
    pub fn parse(raw: &str) -> Result<Self> {
        let trimmed = raw.trim();
        let body = trimmed
            .strip_prefix(PAIR_TOKEN_PREFIX)
            .with_context(|| format!("pairing token must start with `{PAIR_TOKEN_PREFIX}`"))?;
        let parts: Vec<&str> = body.split(':').collect();
        ensure!(
            parts.len() == 3 || parts.len() == 4,
            "invalid pairing token format; expected `{PAIR_TOKEN_PREFIX}<node_id>:<secret>:<relay_hint>`"
        );
        let host_node_id = parts[0].trim();
        let _: EndpointId = host_node_id
            .parse()
            .with_context(|| format!("invalid host NodeId `{host_node_id}` in pairing token"))?;
        let pairing_nonce = parts[1].trim();
        ensure!(
            pairing_nonce.len() >= 32 && pairing_nonce.chars().all(|c| c.is_ascii_hexdigit()),
            "pairing token nonce must be at least 32 hex characters"
        );
        let relay_hint = if parts[2].trim().is_empty() {
            None
        } else {
            let decoded = percent_decode_hint(parts[2].trim())?;
            let _: RelayUrl = decoded
                .parse()
                .with_context(|| format!("invalid relay hint `{decoded}` in pairing token"))?;
            Some(decoded)
        };
        let mut direct_addrs = Vec::new();
        if let Some(raw_addrs) = parts.get(3)
            && !raw_addrs.trim().is_empty()
        {
            for item in raw_addrs.split(',') {
                let decoded = percent_decode_hint(item.trim())?;
                let _: SocketAddr = decoded
                    .parse()
                    .with_context(|| format!("invalid direct addr `{decoded}` in pairing token"))?;
                direct_addrs.push(decoded);
            }
        }
        Ok(Self {
            host_node_id: host_node_id.to_string(),
            pairing_nonce: pairing_nonce.to_string(),
            relay_hint,
            direct_addrs,
        })
    }

    /// Convert this token's destination identity and hints into an `iroh::EndpointAddr`.
    pub fn to_endpoint_addr(&self) -> Result<EndpointAddr> {
        let id: EndpointId = self.host_node_id.parse().context("parse host NodeId")?;
        let mut addr = EndpointAddr::new(id);
        if let Some(relay) = &self.relay_hint {
            let url: RelayUrl = relay.parse().context("parse relay hint")?;
            addr = addr.with_relay_url(url);
        }
        for raw_sock in &self.direct_addrs {
            let sock: SocketAddr = raw_sock.parse().context("parse direct socket addr")?;
            addr = addr.with_ip_addr(sock);
        }
        Ok(addr)
    }

    /// Render the pairing token as a compact UTF-8 half-block QR code for terminal display.
    pub fn render_terminal_qr(&self) -> Result<String> {
        let encoded = self.encode();
        let code = QrCode::new(encoded.as_bytes())
            .map_err(|error| anyhow::anyhow!("encode pairing token as QR code: {error:?}"))?;
        let width = code.width();
        let colors = code.to_colors();
        let is_dark = |x: isize, y: isize| -> bool {
            if x < 0 || y < 0 || x >= width as isize || y >= width as isize {
                return false;
            }
            colors[(y as usize) * width + (x as usize)] == qrcode::Color::Dark
        };

        let quiet: isize = 2;
        let mut out = String::new();
        let mut y = -quiet;
        while y < (width as isize) + quiet {
            for x in -quiet..(width as isize + quiet) {
                let top = is_dark(x, y);
                let bottom = is_dark(x, y + 1);
                let ch = match (top, bottom) {
                    (true, true) => '█',
                    (true, false) => '▀',
                    (false, true) => '▄',
                    (false, false) => ' ',
                };
                out.push(ch);
            }
            out.push('\n');
            y += 2;
        }
        Ok(out)
    }

    /// Render the pairing token QR matrix as `(module_size, svg_path)` using
    /// run-length encoded horizontal rectangles (`M{x} {y}h{run}v1h-{run}z`) in
    /// unit module coordinates (`0..module_size`), suitable for vector canvas rendering.
    pub fn render_qr_svg_path(&self) -> Result<(usize, String)> {
        let encoded = self.encode();
        let code = QrCode::new(encoded.as_bytes())
            .map_err(|error| anyhow::anyhow!("encode pairing token as QR code: {error:?}"))?;
        let width = code.width();
        let colors = code.to_colors();
        let mut svg = String::new();
        for y in 0..width {
            let mut x = 0;
            while x < width {
                if colors[y * width + x] == qrcode::Color::Dark {
                    let start = x;
                    while x < width && colors[y * width + x] == qrcode::Color::Dark {
                        x += 1;
                    }
                    let run = x - start;
                    svg.push_str(&format!("M{start} {y}h{run}v1h-{run}z"));
                } else {
                    x += 1;
                }
            }
        }
        Ok((width, svg))
    }
}

/// Optional mobile pairing credentials sent by `alan-ios` over encrypted `alan/pair/1`.
#[derive(Clone, PartialEq, Eq)]
pub struct MobilePairingCredentials {
    /// Hex-encoded APNs device token (64..=256 hex chars).
    pub apns_token: String,
    /// Per-pair random wake secret (>= 32 non-whitespace ASCII chars; never logged).
    pub wake_secret: String,
    /// Optional custom stateless APNs wake bridge URL.
    pub wake_bridge_url: Option<String>,
}

impl MobilePairingCredentials {
    /// Validate APNs token, wake secret, and optional wake bridge URL.
    pub fn validate(&self) -> Result<()> {
        validate_apns_token(&self.apns_token)?;
        validate_wake_secret(&self.wake_secret)?;
        if let Some(url) = &self.wake_bridge_url {
            validate_wake_bridge_url(url)?;
        }
        Ok(())
    }
}

impl std::fmt::Debug for MobilePairingCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MobilePairingCredentials")
            .field("apns_token", &"[REDACTED]")
            .field("wake_secret", &"[REDACTED]")
            .field("wake_bridge_url", &self.wake_bridge_url)
            .finish()
    }
}

/// Wire request sent by the joining peer on `alan/pair/1`.
#[derive(Clone, Serialize, Deserialize)]
pub struct PairRequest {
    /// One-time secret copied/scanned from the host's pairing token.
    pub secret: String,
    /// Human-readable label for the joining device.
    pub device_label: String,
    /// Optional relay URL hint for the joining device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_url: Option<String>,
    /// Optional direct addresses for the joining device.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub direct_addrs: Vec<String>,
    /// Authorization role requested by the joining device (`standard` or `owner_mobile`).
    #[serde(default)]
    pub role: PeerRole,
    /// Optional hex-encoded APNs device token (present for `owner_mobile` peers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apns_token: Option<String>,
    /// Optional per-pair random wake secret (present for `owner_mobile` peers; never logged).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_secret: Option<String>,
    /// Optional stateless APNs wake bridge URL override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_bridge_url: Option<String>,
}

impl std::fmt::Debug for PairRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PairRequest")
            .field("secret", &"[REDACTED]")
            .field("device_label", &self.device_label)
            .field("relay_url", &self.relay_url)
            .field("direct_addrs", &self.direct_addrs)
            .field("role", &self.role)
            .field(
                "apns_token",
                &self.apns_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "wake_secret",
                &self.wake_secret.as_ref().map(|_| "[REDACTED]"),
            )
            .field("wake_bridge_url", &self.wake_bridge_url)
            .finish()
    }
}

/// Wire response returned by the host on `alan/pair/1`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PairResponse {
    /// Whether pairing succeeded and the joining peer was added to the host allowlist.
    pub accepted: bool,
    /// Host's human-readable label (present when `accepted == true`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_label: Option<String>,
    /// Failure reason when `accepted == false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

struct PendingSecret {
    expires_at: Instant,
    host_label: String,
    allowed_role: PeerRole,
}

/// In-memory registry of active short-lived single-use pairing secrets on the host.
#[derive(Default)]
pub struct PendingPairingRegistry {
    secrets: Mutex<HashMap<String, PendingSecret>>,
}

impl PendingPairingRegistry {
    /// Create an empty pairing registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Generate and register a fresh cryptographically random single-use secret
    /// authorizing [`PeerRole::Standard`].
    pub fn issue(&self, ttl: Duration, host_label: String) -> String {
        self.issue_with_role(ttl, host_label, PeerRole::Standard)
    }

    /// Generate and register a fresh cryptographically random single-use secret
    /// bound strictly to `allowed_role`.
    pub fn issue_with_role(
        &self,
        ttl: Duration,
        host_label: String,
        allowed_role: PeerRole,
    ) -> String {
        let mut bytes = [0u8; 24];
        rand::rng().fill(&mut bytes);
        let secret = hex::encode(bytes);
        let expires_at = Instant::now() + ttl;
        let mut guard = self
            .secrets
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        prune_expired(&mut guard);
        guard.insert(
            secret.clone(),
            PendingSecret {
                expires_at,
                host_label,
                allowed_role,
            },
        );
        secret
    }

    /// Consume a pairing secret once if it exists and has not expired.
    ///
    /// Returns `Ok((host_label, allowed_role))` on success, or an error if expired,
    /// unknown, or already used.
    pub fn consume(&self, candidate: &str) -> Result<(String, PeerRole)> {
        let mut guard = self
            .secrets
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        prune_expired(&mut guard);

        let matched_key = guard
            .keys()
            .find(|existing| constant_time_eq(existing.as_bytes(), candidate.as_bytes()))
            .cloned();

        let Some(key) = matched_key else {
            anyhow::bail!("pairing secret is invalid, expired, or already used");
        };
        let Some(entry) = guard.remove(&key) else {
            anyhow::bail!("pairing secret is invalid, expired, or already used");
        };
        if Instant::now() > entry.expires_at {
            anyhow::bail!("pairing secret has expired");
        }
        Ok((entry.host_label, entry.allowed_role))
    }

    /// Count currently unexpired pending pairing secrets.
    pub fn active_count(&self) -> usize {
        let mut guard = self
            .secrets
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        prune_expired(&mut guard);
        guard.len()
    }
}

fn prune_expired(map: &mut HashMap<String, PendingSecret>) {
    let now = Instant::now();
    map.retain(|_, entry| now <= entry.expires_at);
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (lhs, rhs) in a.iter().zip(b.iter()) {
        diff |= lhs ^ rhs;
    }
    diff == 0
}

fn percent_encode_hint(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
    }
    out
}

fn percent_decode_hint(raw: &str) -> Result<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            ensure!(i + 2 < bytes.len(), "truncated percent-encoding in token");
            let hex_pair = std::str::from_utf8(&bytes[i + 1..i + 3])
                .context("non-UTF8 percent escape in token")?;
            let val = u8::from_str_radix(hex_pair, 16)
                .with_context(|| format!("invalid hex escape `%{hex_pair}` in token"))?;
            out.push(val);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).context("invalid UTF-8 in pairing token hint")
}
