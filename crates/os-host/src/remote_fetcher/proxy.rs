//! Ephemeral Host-side loopback HTTP/CONNECT proxy strictly pinned to one verified origin.
//!
//! Uses standard blocking sockets on dedicated short-lived threads so synchronous
//! `RemoteFetcher` calls never deadlock regardless of whether the caller is inside
//! a single-threaded Tokio runtime, multi-threaded Tokio runtime, or plain CLI thread.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};

const MAX_PROXY_HEADER_BYTES: usize = 64 * 1024;
const TUNNEL_HEADROOM_BYTES: usize = 512 * 1024;

/// Validated `(scheme, normalized_host, port)` origin tuple allowed by the proxy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PinnedOrigin {
    pub(crate) scheme: String,
    pub(crate) host: String,
    pub(crate) port: u16,
}

impl PinnedOrigin {
    /// Parse and validate an `allowed_origin` URL.
    ///
    /// Permits `https://` for any host and `http://` strictly for loopback hosts
    /// (`127.0.0.1`, `localhost`, `::1`). Rejects embedded credentials and all other schemes.
    pub(crate) fn parse(raw: &str) -> Result<Self> {
        let parsed = url::Url::parse(raw.trim())
            .with_context(|| format!("invalid allowed_origin URL `{raw}`"))?;
        ensure!(
            parsed.username().is_empty() && parsed.password().is_none(),
            "allowed_origin must not embed credentials"
        );
        let host = parsed
            .host_str()
            .map(normalize_host)
            .filter(|h| !h.is_empty())
            .context("allowed_origin must include a host")?;
        let scheme = parsed.scheme().to_ascii_lowercase();
        match scheme.as_str() {
            "https" => {}
            "http" if is_loopback_host(&host) => {}
            other => bail!(
                "allowed_origin scheme `{other}` for host `{host}` is forbidden (HTTPS required outside loopback)"
            ),
        }
        let port = parsed
            .port_or_known_default()
            .context("allowed_origin must resolve to a valid TCP port")?;
        Ok(Self { scheme, host, port })
    }

    /// Validate that `url` matches this exact pinned `(scheme, host, port)` with no credentials.
    pub(crate) fn validate_target_url(&self, raw_url: &str) -> Result<url::Url> {
        let parsed = url::Url::parse(raw_url.trim())
            .with_context(|| format!("invalid fetch URL `{raw_url}`"))?;
        ensure!(
            parsed.username().is_empty() && parsed.password().is_none(),
            "fetch URL must not embed credentials"
        );
        let scheme = parsed.scheme().to_ascii_lowercase();
        ensure!(
            scheme == self.scheme,
            "fetch URL scheme `{scheme}` does not match pinned origin scheme `{}`",
            self.scheme
        );
        let host = parsed
            .host_str()
            .map(normalize_host)
            .filter(|h| !h.is_empty())
            .context("fetch URL must include a host")?;
        ensure!(
            host == self.host,
            "fetch URL host `{host}` is outside pinned origin `{}`",
            self.host
        );
        let port = parsed
            .port_or_known_default()
            .context("fetch URL must resolve to a valid TCP port")?;
        ensure!(
            port == self.port,
            "fetch URL port `{port}` does not match pinned origin port `{}`",
            self.port
        );
        Ok(parsed)
    }

    fn matches_authority(&self, host: &str, port: u16) -> bool {
        normalize_host(host) == self.host && port == self.port
    }
}

pub(crate) fn normalize_host(host: &str) -> String {
    host.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

pub(crate) fn is_loopback_host(normalized_host: &str) -> bool {
    matches!(normalized_host, "127.0.0.1" | "localhost" | "::1")
}

/// Ephemeral loopback HTTP/CONNECT proxy bound to `127.0.0.1:<port>` pinned to one [`PinnedOrigin`].
pub(crate) struct OriginPinnedProxy {
    port: u16,
    shutdown: Arc<AtomicBool>,
    accept_thread: Option<JoinHandle<()>>,
}

impl OriginPinnedProxy {
    pub(crate) fn start(origin: PinnedOrigin, max_bytes: usize, timeout: Duration) -> Result<Self> {
        let listener =
            TcpListener::bind("127.0.0.1:0").context("bind origin-pinned fetcher proxy")?;
        let port = listener
            .local_addr()
            .context("read origin-pinned fetcher proxy port")?
            .port();
        let shutdown = Arc::new(AtomicBool::new(false));
        let thread_shutdown = Arc::clone(&shutdown);
        let origin = Arc::new(origin);

        let accept_thread = thread::Builder::new()
            .name(format!("alan-fetcher-proxy-{port}"))
            .spawn(move || {
                for incoming in listener.incoming() {
                    if thread_shutdown.load(Ordering::Acquire) {
                        break;
                    }
                    let Ok(stream) = incoming else {
                        break;
                    };
                    if thread_shutdown.load(Ordering::Acquire) {
                        break;
                    }
                    let origin = Arc::clone(&origin);
                    let _ = thread::Builder::new()
                        .name("alan-fetcher-conn".to_string())
                        .spawn(move || {
                            let _ = handle_connection(stream, &origin, max_bytes, timeout);
                        });
                }
            })
            .context("spawn origin-pinned fetcher proxy thread")?;

        Ok(Self {
            port,
            shutdown,
            accept_thread: Some(accept_thread),
        })
    }

    pub(crate) const fn port(&self) -> u16 {
        self.port
    }
}

impl Drop for OriginPinnedProxy {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }
    }
}

fn handle_connection(
    mut client: TcpStream,
    origin: &PinnedOrigin,
    max_bytes: usize,
    timeout: Duration,
) -> Result<()> {
    let _ = client.set_read_timeout(Some(timeout));
    let _ = client.set_write_timeout(Some(timeout));

    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        if let Some(pos) = find_header_end(&buf) {
            break pos;
        }
        if buf.len() >= MAX_PROXY_HEADER_BYTES {
            write_simple_response(
                &mut client,
                "431 Request Header Fields Too Large",
                Some("header-too-large"),
            );
            bail!("proxy request headers exceeded limit");
        }
        let read = client.read(&mut chunk)?;
        if read == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..read]);
    };

    let head = std::str::from_utf8(&buf[..header_end]).context("proxy request is not UTF-8")?;
    let body_prefix = &buf[header_end + 4..];
    let mut lines = head.split("\r\n");
    let request_line = lines.next().context("missing HTTP request line")?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next().context("missing HTTP method")?;
    let target = parts.next().context("missing HTTP request target")?;
    let version = parts.next().unwrap_or("HTTP/1.1");

    let upstream_byte_cap = max_bytes.saturating_add(TUNNEL_HEADROOM_BYTES);

    if method.eq_ignore_ascii_case("CONNECT") {
        let default_port = if origin.scheme == "https" { 443 } else { 80 };
        let Some((host, port)) = parse_authority(target, default_port) else {
            write_simple_response(&mut client, "400 Bad Request", Some("invalid-authority"));
            return Ok(());
        };
        if !origin.matches_authority(&host, port) {
            write_simple_response(&mut client, "403 Forbidden", Some("origin-denied"));
            return Ok(());
        }
        let Ok(mut upstream) = connect_upstream(&origin.host, origin.port, timeout) else {
            write_simple_response(&mut client, "502 Bad Gateway", Some("upstream-unreachable"));
            return Ok(());
        };
        client.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")?;
        if !body_prefix.is_empty() {
            upstream.write_all(body_prefix)?;
        }
        relay_bidirectional(client, upstream, upstream_byte_cap);
        return Ok(());
    }

    if origin.scheme != "http" {
        write_simple_response(&mut client, "403 Forbidden", Some("https-required"));
        return Ok(());
    }

    let Ok(parsed_url) = origin.validate_target_url(target) else {
        write_simple_response(&mut client, "403 Forbidden", Some("origin-denied"));
        return Ok(());
    };

    let Ok(mut upstream) = connect_upstream(&origin.host, origin.port, timeout) else {
        write_simple_response(&mut client, "502 Bad Gateway", Some("upstream-unreachable"));
        return Ok(());
    };

    let mut path_and_query = parsed_url.path().to_string();
    if path_and_query.is_empty() {
        path_and_query.push('/');
    }
    if let Some(query) = parsed_url.query() {
        path_and_query.push('?');
        path_and_query.push_str(query);
    }

    let mut outbound = format!("{method} {path_and_query} {version}\r\n");
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if let Some((name, _)) = line.split_once(':') {
            let trimmed = name.trim();
            if trimmed.eq_ignore_ascii_case("proxy-connection")
                || trimmed.eq_ignore_ascii_case("proxy-authorization")
                || trimmed.eq_ignore_ascii_case("connection")
            {
                continue;
            }
        }
        outbound.push_str(line);
        outbound.push_str("\r\n");
    }
    outbound.push_str("Connection: close\r\n\r\n");

    upstream.write_all(outbound.as_bytes())?;
    if !body_prefix.is_empty() {
        upstream.write_all(body_prefix)?;
    }
    relay_bidirectional(client, upstream, upstream_byte_cap);
    Ok(())
}

fn connect_upstream(host: &str, port: u16, timeout: Duration) -> Result<TcpStream> {
    use std::net::ToSocketAddrs;
    let addr = (host, port)
        .to_socket_addrs()?
        .next()
        .context("failed to resolve pinned origin address")?;
    let stream = TcpStream::connect_timeout(&addr, timeout)?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    Ok(stream)
}

fn relay_bidirectional(client: TcpStream, upstream: TcpStream, max_upstream_bytes: usize) {
    let (Ok(mut client_reader), Ok(mut upstream_writer)) =
        (client.try_clone(), upstream.try_clone())
    else {
        return;
    };
    let mut client_writer = client;
    let mut upstream_reader = upstream;

    let exceeded = Arc::new(AtomicBool::new(false));
    let exceeded_c2u = Arc::clone(&exceeded);
    let c2u = thread::spawn(move || {
        let mut buf = [0u8; 16 * 1024];
        loop {
            if exceeded_c2u.load(Ordering::Acquire) {
                break;
            }
            match client_reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if upstream_writer.write_all(&buf[..n]).is_err() {
                        break;
                    }
                }
            }
        }
        let _ = upstream_writer.shutdown(Shutdown::Write);
    });

    let total_down = AtomicUsize::new(0);
    let mut buf = [0u8; 16 * 1024];
    loop {
        match upstream_reader.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let next_total = total_down.fetch_add(n, Ordering::Relaxed).saturating_add(n);
                if next_total > max_upstream_bytes {
                    exceeded.store(true, Ordering::Release);
                    let _ = client_writer.shutdown(Shutdown::Both);
                    let _ = upstream_reader.shutdown(Shutdown::Both);
                    break;
                }
                if client_writer.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
        }
    }
    let _ = client_writer.shutdown(Shutdown::Both);
    let _ = upstream_reader.shutdown(Shutdown::Both);
    let _ = c2u.join();
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|window| window == b"\r\n\r\n")
}

fn parse_authority(authority: &str, default_port: u16) -> Option<(String, u16)> {
    let trimmed = authority.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        let port = match after.strip_prefix(':') {
            Some(p) => p.parse::<u16>().ok()?,
            None if after.is_empty() => default_port,
            None => return None,
        };
        return Some((host.to_string(), port));
    }
    match trimmed.rsplit_once(':') {
        Some((host, port_str)) if !host.is_empty() => {
            let port = port_str.parse::<u16>().ok()?;
            Some((host.to_string(), port))
        }
        _ => Some((trimmed.to_string(), default_port)),
    }
}

fn write_simple_response(client: &mut TcpStream, status: &str, policy: Option<&str>) {
    let policy_header = policy
        .map(|val| format!("X-Alan-Fetcher-Policy: {val}\r\n"))
        .unwrap_or_default();
    let response = format!(
        "HTTP/1.1 {status}\r\n{policy_header}Content-Length: 0\r\nConnection: close\r\n\r\n"
    );
    let _ = client.write_all(response.as_bytes());
    let _ = client.shutdown(Shutdown::Both);
}
