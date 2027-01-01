//! Bounded bridge to the native command library shared by `check_command` and
//! `codemode`'s explicit `keep_command` opt-in. The library only ever sees
//! immutable values; namespace reads stay on the caller's side.

use anyhow::{Context, Result};
use serde_json::Value;

/// At most two command checks compile or evaluate at once so a cancelled
/// request cannot leave an unbounded queue of confined workers behind.
static CHECKS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

/// Run one bounded method request on the blocking pool under the shared permit.
pub(super) async fn run(bytes: Vec<u8>) -> Result<Value> {
    let permit = CHECKS
        .try_acquire()
        .context("Other command checks in progress. Retry after they finish.")?;
    let reply = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        personal_method_command::methods(&bytes)
    })
    .await?;
    Ok(reply)
}
