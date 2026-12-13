//! Durable MCP replay barrier, shared by command and aP submissions.
//! Only an already authorized operation may reserve, immediately before
//! remote I/O. Losing the writer leaves an unresolved effect, never a retry.
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;
use uuid::Uuid;

pub const MAX_CALL_BYTES: usize = 64 * 1024;

/// Caller supplies the exact advertised name, not a canonicalized alias.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Call {
    pub version: u8,
    pub effect_id: Uuid,
    pub tool: String,
    pub schema_revision: String,
    pub arguments: Value,
}

impl Call {
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        ensure!(bytes.len() <= MAX_CALL_BYTES, "MCP call exceeds limit");
        let mut call: Self =
            serde_json::from_slice(bytes).map_err(|_| anyhow::anyhow!("invalid MCP call"))?;
        call.arguments.sort_all_objects();
        call.validate()?;
        Ok(call)
    }
    fn validate(&self) -> Result<()> {
        ensure!(
            self.version == 1
                && !self.effect_id.is_nil()
                && self.arguments.is_object()
                && !self.tool.trim().is_empty()
                && self.tool.len() <= 1024
                && !self.tool.chars().any(char::is_control)
                && self.schema_revision.len() == 64
                && self
                    .schema_revision
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                && serde_json::to_vec(self)?.len() <= MAX_CALL_BYTES,
            "invalid MCP call"
        );
        Ok(())
    }
}

/// The service derives every field from its live authority. A request
/// cannot pick the principal, server, package or Connection.
#[derive(Serialize)]
pub struct Authority<'a> {
    pub principal: &'a str,
    pub server: &'a str,
    pub package: &'a str,
    pub revision: &'a str,
    pub grant: &'a str,
    pub connection: &'a str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Unknown,
    Succeeded,
    RemoteError,
}

/// Safe for the owning caller's event stream. Never include arguments,
/// remote content, transport errors, native paths or credentials.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub effect_id: Uuid,
    pub outcome: Outcome,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    version: u8,
    fingerprint: String,
    receipt: Receipt,
}

pub enum Admission {
    Existing(Receipt),
    Dispatch(Reservation),
}

/// The unique right to publish the answer. There is no unlock on Drop.
pub struct Reservation {
    path: PathBuf,
    record: Record,
}

fn stage(path: &Path, record: &Record) -> Result<NamedTempFile> {
    let mut temp = NamedTempFile::new_in(path.parent().context("missing effects store")?)?;
    temp.write_all(&serde_json::to_vec(record)?)?;
    temp.as_file().sync_all()?;
    Ok(temp)
}

fn existing(path: &Path, expected: &Record) -> Result<Receipt> {
    let info = fs::symlink_metadata(path)?;
    ensure!(info.is_file() && info.len() <= 1024, "invalid MCP receipt");
    let mut opts = File::options();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let mut bytes = Vec::new();
    opts.open(path)?.take(1025).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 1024, "invalid MCP receipt");
    let record: Record =
        serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("invalid MCP receipt"))?;
    ensure!(
        record.version == expected.version
            && record.receipt.effect_id == expected.receipt.effect_id
            && record.fingerprint == expected.fingerprint,
        "MCP effect identity conflict"
    );
    Ok(record.receipt)
}

/// The metadata directory belongs to the Host and must survive restarts.
/// Run filesystem work outside the actor and runtime executor.
pub fn reserve(metadata: &Path, authority: &Authority<'_>, call: &Call) -> Result<Admission> {
    call.validate()?;
    ensure!(
        [
            authority.principal,
            authority.server,
            authority.package,
            authority.revision,
            authority.grant,
            authority.connection
        ]
        .iter()
        .all(|s| !s.trim().is_empty()),
        "incomplete MCP authority"
    );
    ensure!(
        fs::symlink_metadata(metadata)?.is_dir(),
        "missing Host metadata directory"
    );
    let dir = metadata.join("mcp-effects");
    match fs::create_dir(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    ensure!(
        fs::symlink_metadata(&dir)?.is_dir(),
        "invalid MCP effects directory"
    );
    File::open(metadata)?.sync_all()?;
    let path = dir.join(format!("{}.json", call.effect_id));
    let mut identity = serde_json::to_value((authority, call))?;
    identity.sort_all_objects();
    let record = Record {
        version: 1,
        fingerprint: hex::encode(Sha256::digest(serde_json::to_vec(&identity)?)),
        receipt: Receipt {
            effect_id: call.effect_id,
            outcome: Outcome::Unknown,
        },
    };
    match stage(&path, &record)?.persist_noclobber(&path) {
        Ok(_) => {
            File::open(dir)?.sync_all()?;
            Ok(Admission::Dispatch(Reservation { path, record }))
        }
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
            Ok(Admission::Existing(existing(&path, &record)?))
        }
        Err(e) => Err(e.error.into()),
    }
}

impl Reservation {
    pub fn receipt(&self) -> Receipt {
        self.record.receipt
    }

    /// Only a correlated response is terminal. Timeout, cancellation and
    /// unparseable responses leave the original marker untouched.
    pub fn finish(mut self, remote_error: bool) -> Result<Receipt> {
        ensure!(
            existing(&self.path, &self.record)?.outcome == Outcome::Unknown,
            "effect already settled"
        );
        self.record.receipt.outcome = if remote_error {
            Outcome::RemoteError
        } else {
            Outcome::Succeeded
        };
        stage(&self.path, &self.record)?.persist(&self.path)?;
        File::open(self.path.parent().context("missing effects store")?)?.sync_all()?;
        Ok(self.record.receipt)
    }
}

#[cfg(test)]
mod tests;
