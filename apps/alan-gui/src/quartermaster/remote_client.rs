//! Pure `aP` client for Phase 2 `/mnt/package/{taps,lock,staged}` projections and control ops.

use alan_ap::FileKind;
use alan_shell::Shell;
use anyhow::Result;
use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc};

use crate::client::{Session, fresh_uuid_v4};
use crate::worker::Update;

use super::ap_client::{
    REMOTE_CTL_TIMEOUT, read_optional_bounded, read_optional_json, write_global_ctl_with_timeout,
    write_item_ctl,
};
use super::phase2_types::{
    PackageLockDoc, QuartermasterPhase2Op, QuartermasterPhase2Update, StagedPackageReviewDto,
    TapIndexDoc, TapMetaDoc, TapStatusDoc, TapView,
};
use super::types::{PACKAGE_MOUNT_PATH, QuartermasterUpdate};

const MAX_PHASE2_JSON_BYTES: usize = 4 * 1024 * 1024;
const LIST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(4);

/// Read all Taps projected under `/mnt/package/taps/<tap>/{meta.json,index.json,status}`.
pub async fn read_taps(shell: &Shell) -> Result<Vec<TapView>> {
    let taps_dir = format!("{PACKAGE_MOUNT_PATH}/taps");
    let Ok(Ok(mut names)) = tokio::time::timeout(LIST_TIMEOUT, shell.ls(&taps_dir)).await else {
        return Ok(Vec::new());
    };
    names.retain(|n| !n.trim().is_empty());
    names.sort();

    let mut out = Vec::new();
    for raw in names {
        let alias = raw.trim().trim_end_matches('/').to_string();
        if alias.is_empty() || alias.contains('/') || alias.contains("..") {
            continue;
        }
        let base = format!("{taps_dir}/{alias}");
        if !shell
            .stat(&base)
            .await
            .is_ok_and(|st| st.qid.kind == FileKind::Dir)
        {
            continue;
        }
        let mut meta: TapMetaDoc =
            match read_optional_json(shell, &format!("{base}/meta.json"), MAX_PHASE2_JSON_BYTES)
                .await
            {
                Ok(Some(doc)) => doc,
                Ok(None) => continue,
                Err(err) => {
                    tracing::warn!(tap = %alias, error = %err, "skipping unreadable tap meta.json");
                    continue;
                }
            };
        if meta.alias.is_empty() {
            meta.alias = alias.clone();
        }
        let mut status: TapStatusDoc =
            match read_optional_json(shell, &format!("{base}/status"), MAX_PHASE2_JSON_BYTES).await
            {
                Ok(Some(doc)) => doc,
                Ok(None) => TapStatusDoc {
                    alias: meta.alias.clone(),
                    official: meta.official,
                    trusted: meta.trusted,
                    synced: meta.last_synced_at.is_some(),
                    pending_tofu: meta.pending_tofu,
                    root_fingerprint: meta.root_fingerprint.clone(),
                    package_count: 0,
                    last_synced_at: meta.last_synced_at.clone(),
                    expires_at: meta.expires_at.clone(),
                    error: meta.error.clone(),
                },
                Err(err) => {
                    tracing::warn!(tap = %alias, error = %err, "unreadable tap status");
                    TapStatusDoc {
                        alias: meta.alias.clone(),
                        official: meta.official,
                        trusted: meta.trusted,
                        synced: meta.last_synced_at.is_some(),
                        pending_tofu: meta.pending_tofu,
                        root_fingerprint: meta.root_fingerprint.clone(),
                        package_count: 0,
                        last_synced_at: meta.last_synced_at.clone(),
                        expires_at: meta.expires_at.clone(),
                        error: Some(format!("{err:#}")),
                    }
                }
            };
        let index: TapIndexDoc = if meta.trusted && !meta.pending_tofu {
            match read_optional_json(shell, &format!("{base}/index.json"), MAX_PHASE2_JSON_BYTES)
                .await
            {
                Ok(Some(doc)) => doc,
                Ok(None) => TapIndexDoc {
                    tap: meta.alias.clone(),
                    ..Default::default()
                },
                Err(err) => {
                    tracing::warn!(tap = %alias, error = %err, "unreadable tap index.json");
                    if status.error.is_none() {
                        status.error = Some(format!("{err:#}"));
                    }
                    TapIndexDoc {
                        tap: meta.alias.clone(),
                        ..Default::default()
                    }
                }
            }
        } else {
            TapIndexDoc {
                tap: meta.alias.clone(),
                ..Default::default()
            }
        };
        out.push(TapView {
            alias,
            meta,
            status,
            index,
        });
    }
    out.sort_by(|a, b| {
        b.meta
            .official
            .cmp(&a.meta.official)
            .then_with(|| a.alias.cmp(&b.alias))
    });
    Ok(out)
}

/// Read `/mnt/package/lock` (`q.lock`) over `aP`.
pub async fn read_lock_doc(shell: &Shell) -> Result<Option<PackageLockDoc>> {
    let path = format!("{PACKAGE_MOUNT_PATH}/lock");
    let Some(bytes) = read_optional_bounded(shell, &path, MAX_PHASE2_JSON_BYTES).await? else {
        return Ok(None);
    };
    if bytes.is_empty() {
        return Ok(None);
    }
    let doc: PackageLockDoc = serde_json::from_slice(&bytes)?;
    Ok(Some(doc))
}

/// Read all staged reviews projected at `/mnt/package/staged/<staged_id>/review.json`.
pub async fn read_staged_reviews(shell: &Shell) -> Result<Vec<StagedPackageReviewDto>> {
    let staged_dir = format!("{PACKAGE_MOUNT_PATH}/staged");
    let Ok(Ok(mut names)) = tokio::time::timeout(LIST_TIMEOUT, shell.ls(&staged_dir)).await else {
        return Ok(Vec::new());
    };
    names.retain(|n| !n.trim().is_empty());
    names.sort();

    let mut out = Vec::new();
    for raw in names {
        let id = raw.trim().trim_end_matches('/').to_string();
        if id.is_empty() || id.contains('/') || id.contains("..") {
            continue;
        }
        let path = format!("{staged_dir}/{id}/review.json");
        match read_optional_json::<StagedPackageReviewDto>(shell, &path, MAX_PHASE2_JSON_BYTES)
            .await
        {
            Ok(Some(mut review)) => {
                if review.staged_id.is_empty() {
                    review.staged_id = id;
                }
                out.push(review);
            }
            Ok(None) => {}
            Err(err) => {
                tracing::warn!(staged_id = %id, error = %err, "unreadable staged review.json");
            }
        }
    }
    out.sort_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then_with(|| a.staged_id.cmp(&b.staged_id))
    });
    Ok(out)
}

/// Read `/mnt/package/installed/<pkg>/pending_upgrade.json` when an upgrade is held.
pub async fn read_pending_upgrade(
    shell: &Shell,
    package_id: &str,
) -> Option<StagedPackageReviewDto> {
    let path = format!("{PACKAGE_MOUNT_PATH}/installed/{package_id}/pending_upgrade.json");
    match read_optional_json(shell, &path, MAX_PHASE2_JSON_BYTES).await {
        Ok(doc) => doc,
        Err(err) => {
            tracing::warn!(package = %package_id, error = %err, "unreadable pending_upgrade.json");
            None
        }
    }
}

/// Fetch all Phase 2 remote projections (`taps`, `lock`, `staged_reviews`) and emit `RemoteStateLoaded`.
pub(super) async fn emit_remote_state(
    shell: &Shell,
    key: String,
    updates: &mpsc::UnboundedSender<Update>,
) {
    let taps = read_taps(shell).await.unwrap_or_default();
    let lock_doc = match read_lock_doc(shell).await {
        Ok(doc) => doc,
        Err(err) => {
            tracing::warn!(error = %err, "unreadable /mnt/package/lock");
            None
        }
    };
    let staged_reviews = read_staged_reviews(shell).await.unwrap_or_default();
    let _ = updates.send(Update::Quartermaster(QuartermasterUpdate::Phase2(
        QuartermasterPhase2Update::RemoteStateLoaded {
            key,
            taps,
            lock_doc,
            staged_reviews,
        },
    )));
}

fn emit_op_result(
    updates: &mpsc::UnboundedSender<Update>,
    key: String,
    ok: bool,
    message: String,
    refresh: bool,
) {
    let _ = updates.send(Update::Quartermaster(QuartermasterUpdate::OpResult {
        key,
        ok,
        message,
        installed_ids: Vec::new(),
        refresh,
    }));
}

/// Execute one Phase 2 `/mnt/package` control operation inside the `aP` worker loop.
pub(super) async fn handle_phase2_op(
    session: &Session,
    key: String,
    op: QuartermasterPhase2Op,
    dirty: &Notify,
    updates: &mpsc::UnboundedSender<Update>,
) {
    match op {
        QuartermasterPhase2Op::RefreshRemoteState => {
            emit_remote_state(&session.shell, key, updates).await;
        }
        QuartermasterPhase2Op::TapAdd {
            alias,
            url,
            confirm_fingerprint,
        } => {
            let req_id = fresh_uuid_v4();
            let mut cmd = json!({
                "op": "tap_add",
                "request_id": req_id,
                "alias": alias,
                "url": url,
            });
            if let Some(fp) = confirm_fingerprint {
                cmd["confirm_fingerprint"] = Value::String(fp);
            }
            match write_global_ctl_with_timeout(&session.shell, &req_id, &cmd, REMOTE_CTL_TIMEOUT)
                .await
            {
                Ok(res) => {
                    dirty.notify_one();
                    if let Some(r) = res {
                        if let Some(meta) = r.tap_meta
                            && (r.action == "tap_tofu_required"
                                || meta.pending_tofu
                                || !meta.trusted)
                        {
                            let _ =
                                updates.send(Update::Quartermaster(QuartermasterUpdate::Phase2(
                                    QuartermasterPhase2Update::TapTofuRequired {
                                        key: key.clone(),
                                        tap_meta: meta,
                                    },
                                )));
                            emit_remote_state(&session.shell, key.clone(), updates).await;
                            emit_op_result(
                                updates,
                                key,
                                true,
                                format!(
                                    "Review TOFU root fingerprint for tap `{alias}` before trusting."
                                ),
                                false,
                            );
                            return;
                        }
                        let msg = if r.message.is_empty() {
                            format!("Added tap `{alias}`")
                        } else {
                            r.message
                        };
                        emit_remote_state(&session.shell, key.clone(), updates).await;
                        emit_op_result(updates, key, true, msg, false);
                    } else {
                        emit_remote_state(&session.shell, key.clone(), updates).await;
                        emit_op_result(updates, key, true, format!("Added tap `{alias}`"), false);
                    }
                }
                Err(err) => emit_op_result(updates, key, false, format!("{err:#}"), false),
            }
        }
        QuartermasterPhase2Op::ApproveTapTofu {
            alias,
            expected_fingerprint,
        } => {
            let req_id = fresh_uuid_v4();
            let cmd = json!({
                "op": "approve_tap_tofu",
                "request_id": req_id,
                "alias": alias,
                "expected_fingerprint": expected_fingerprint,
            });
            match write_global_ctl_with_timeout(&session.shell, &req_id, &cmd, REMOTE_CTL_TIMEOUT)
                .await
            {
                Ok(res) => {
                    dirty.notify_one();
                    let msg = res
                        .filter(|r| !r.message.is_empty())
                        .map(|r| r.message)
                        .unwrap_or_else(|| format!("Trusted tap `{alias}` root fingerprint"));
                    emit_remote_state(&session.shell, key.clone(), updates).await;
                    emit_op_result(updates, key, true, msg, false);
                }
                Err(err) => emit_op_result(updates, key, false, format!("{err:#}"), false),
            }
        }
        QuartermasterPhase2Op::TapSync { alias } => {
            let req_id = fresh_uuid_v4();
            let cmd = json!({
                "op": "tap_sync",
                "request_id": req_id,
                "alias": alias,
            });
            match write_global_ctl_with_timeout(&session.shell, &req_id, &cmd, REMOTE_CTL_TIMEOUT)
                .await
            {
                Ok(res) => {
                    dirty.notify_one();
                    let msg = res
                        .filter(|r| !r.message.is_empty())
                        .map(|r| r.message)
                        .unwrap_or_else(|| "Synced signed tap metadata".into());
                    emit_remote_state(&session.shell, key.clone(), updates).await;
                    emit_op_result(updates, key, true, msg, false);
                }
                Err(err) => emit_op_result(updates, key, false, format!("{err:#}"), false),
            }
        }
        QuartermasterPhase2Op::TapRemove { alias } => {
            let req_id = fresh_uuid_v4();
            let cmd = json!({
                "op": "tap_remove",
                "request_id": req_id,
                "alias": alias,
            });
            match write_global_ctl_with_timeout(&session.shell, &req_id, &cmd, REMOTE_CTL_TIMEOUT)
                .await
            {
                Ok(res) => {
                    dirty.notify_one();
                    let msg = res
                        .filter(|r| !r.message.is_empty())
                        .map(|r| r.message)
                        .unwrap_or_else(|| format!("Removed tap `{alias}`"));
                    emit_remote_state(&session.shell, key.clone(), updates).await;
                    emit_op_result(updates, key, true, msg, false);
                }
                Err(err) => emit_op_result(updates, key, false, format!("{err:#}"), false),
            }
        }
        QuartermasterPhase2Op::StageRemote {
            package_ref,
            requested_by,
        } => {
            let req_id = fresh_uuid_v4();
            let cmd = json!({
                "op": "stage_remote",
                "request_id": req_id,
                "package_ref": package_ref,
                "requested_by": requested_by,
            });
            match write_global_ctl_with_timeout(&session.shell, &req_id, &cmd, REMOTE_CTL_TIMEOUT)
                .await
            {
                Ok(res) => {
                    dirty.notify_one();
                    emit_remote_state(&session.shell, key.clone(), updates).await;
                    if let Some(r) = res
                        && let Some(review) = r.staged_review
                    {
                        let msg = if r.message.is_empty() {
                            format!("Staged `{package_ref}` for Capability Bill review")
                        } else {
                            r.message
                        };
                        let _ = updates.send(Update::Quartermaster(QuartermasterUpdate::Phase2(
                            QuartermasterPhase2Update::StagedReviewReady {
                                key,
                                review: Box::new(review),
                                message: msg,
                            },
                        )));
                    } else {
                        emit_op_result(
                            updates,
                            key,
                            true,
                            format!("Staged `{package_ref}` for review"),
                            false,
                        );
                    }
                }
                Err(err) => emit_op_result(updates, key, false, format!("{err:#}"), false),
            }
        }
        QuartermasterPhase2Op::InstallRemote {
            package_ref,
            expected_tree_sha256,
        } => {
            let req_id = fresh_uuid_v4();
            let mut cmd = json!({
                "op": "install_remote",
                "request_id": req_id,
                "package_ref": package_ref,
            });
            if let Some(sha) = expected_tree_sha256 {
                cmd["expected_tree_sha256"] = Value::String(sha);
            }
            match write_global_ctl_with_timeout(&session.shell, &req_id, &cmd, REMOTE_CTL_TIMEOUT)
                .await
            {
                Ok(res) => {
                    dirty.notify_one();
                    let msg = res
                        .filter(|r| !r.message.is_empty())
                        .map(|r| r.message)
                        .unwrap_or_else(|| format!("Installed `{package_ref}` into Catalog"));
                    emit_op_result(updates, key, true, msg, true);
                }
                Err(err) => emit_op_result(updates, key, false, format!("{err:#}"), false),
            }
        }
        QuartermasterPhase2Op::UpgradeRemote { package_ref } => {
            let req_id = fresh_uuid_v4();
            let cmd = json!({
                "op": "upgrade_remote",
                "request_id": req_id,
                "package_ref": package_ref,
            });
            match write_global_ctl_with_timeout(&session.shell, &req_id, &cmd, REMOTE_CTL_TIMEOUT)
                .await
            {
                Ok(res) => {
                    dirty.notify_one();
                    if let Some(r) = res {
                        if let Some(review) = r.staged_review {
                            let msg = if r.message.is_empty() {
                                format!(
                                    "Upgrade for `{package_ref}` held: capability expansion requires review"
                                )
                            } else {
                                r.message
                            };
                            emit_remote_state(&session.shell, key.clone(), updates).await;
                            let _ =
                                updates.send(Update::Quartermaster(QuartermasterUpdate::Phase2(
                                    QuartermasterPhase2Update::StagedReviewReady {
                                        key: key.clone(),
                                        review: Box::new(review),
                                        message: msg,
                                    },
                                )));
                            emit_op_result(
                                updates,
                                key,
                                true,
                                format!("Upgrade held for `{package_ref}` — review diff"),
                                true,
                            );
                            return;
                        }
                        let msg = if r.message.is_empty() {
                            format!("Upgraded `{package_ref}`")
                        } else {
                            r.message
                        };
                        emit_op_result(updates, key, true, msg, true);
                    } else {
                        emit_op_result(
                            updates,
                            key,
                            true,
                            format!("Upgraded `{package_ref}`"),
                            true,
                        );
                    }
                }
                Err(err) => emit_op_result(updates, key, false, format!("{err:#}"), false),
            }
        }
        QuartermasterPhase2Op::ApproveStaged {
            staged_id,
            expected_tree_sha256,
        } => {
            let req_id = fresh_uuid_v4();
            let mut cmd = json!({
                "op": "approve_staged",
                "request_id": req_id,
                "staged_id": staged_id,
            });
            if let Some(sha) = expected_tree_sha256 {
                cmd["expected_tree_sha256"] = Value::String(sha);
            }
            match write_global_ctl_with_timeout(&session.shell, &req_id, &cmd, REMOTE_CTL_TIMEOUT)
                .await
            {
                Ok(res) => {
                    dirty.notify_one();
                    let msg = res
                        .filter(|r| !r.message.is_empty())
                        .map(|r| r.message)
                        .unwrap_or_else(|| format!("Approved staged package `{staged_id}`"));
                    emit_op_result(updates, key, true, msg, true);
                }
                Err(err) => emit_op_result(updates, key, false, format!("{err:#}"), false),
            }
        }
        QuartermasterPhase2Op::RejectStaged { staged_id } => {
            let req_id = fresh_uuid_v4();
            let cmd = json!({
                "op": "reject_staged",
                "request_id": req_id,
                "staged_id": staged_id,
            });
            match write_global_ctl_with_timeout(&session.shell, &req_id, &cmd, REMOTE_CTL_TIMEOUT)
                .await
            {
                Ok(res) => {
                    dirty.notify_one();
                    let msg = res
                        .filter(|r| !r.message.is_empty())
                        .map(|r| r.message)
                        .unwrap_or_else(|| format!("Rejected staged package `{staged_id}`"));
                    emit_op_result(updates, key, true, msg, true);
                }
                Err(err) => emit_op_result(updates, key, false, format!("{err:#}"), false),
            }
        }
        QuartermasterPhase2Op::ApproveUpgrade {
            package_id,
            staged_id,
            expected_tree_sha256,
        } => {
            let req_id = fresh_uuid_v4();
            let mut cmd = json!({
                "op": "approve_upgrade",
                "request_id": req_id,
            });
            if let Some(sid) = staged_id {
                cmd["staged_id"] = Value::String(sid);
            }
            if let Some(sha) = expected_tree_sha256 {
                cmd["expected_tree_sha256"] = Value::String(sha);
            }
            match write_item_ctl(&session.shell, &package_id, &req_id, &cmd).await {
                Ok(res) => {
                    dirty.notify_one();
                    let msg = res
                        .filter(|r| !r.message.is_empty())
                        .map(|r| r.message)
                        .unwrap_or_else(|| format!("Approved upgrade for `{package_id}`"));
                    emit_op_result(updates, key, true, msg, true);
                }
                Err(err) => emit_op_result(updates, key, false, format!("{err:#}"), false),
            }
        }
        QuartermasterPhase2Op::RejectUpgrade {
            package_id,
            staged_id,
        } => {
            let req_id = fresh_uuid_v4();
            let mut cmd = json!({
                "op": "reject_upgrade",
                "request_id": req_id,
            });
            if let Some(sid) = staged_id {
                cmd["staged_id"] = Value::String(sid);
            }
            match write_item_ctl(&session.shell, &package_id, &req_id, &cmd).await {
                Ok(res) => {
                    dirty.notify_one();
                    let msg = res
                        .filter(|r| !r.message.is_empty())
                        .map(|r| r.message)
                        .unwrap_or_else(|| format!("Rejected held upgrade for `{package_id}`"));
                    emit_op_result(updates, key, true, msg, true);
                }
                Err(err) => emit_op_result(updates, key, false, format!("{err:#}"), false),
            }
        }
        QuartermasterPhase2Op::VerifyLocked => {
            let req_id = fresh_uuid_v4();
            let cmd = json!({
                "op": "verify",
                "request_id": req_id,
            });
            match write_global_ctl_with_timeout(&session.shell, &req_id, &cmd, REMOTE_CTL_TIMEOUT)
                .await
            {
                Ok(res) => {
                    let msg = res
                        .filter(|r| !r.message.is_empty())
                        .map(|r| r.message)
                        .unwrap_or_else(|| "All locked package digests verified cleanly.".into());
                    let _ = updates.send(Update::Quartermaster(QuartermasterUpdate::Phase2(
                        QuartermasterPhase2Update::VerifyResult {
                            key,
                            ok: true,
                            message: msg,
                        },
                    )));
                }
                Err(err) => {
                    let _ = updates.send(Update::Quartermaster(QuartermasterUpdate::Phase2(
                        QuartermasterPhase2Update::VerifyResult {
                            key,
                            ok: false,
                            message: format!("{err:#}"),
                        },
                    )));
                }
            }
        }
        QuartermasterPhase2Op::SyncLocked => {
            let req_id = fresh_uuid_v4();
            let cmd = json!({
                "op": "sync_locked",
                "request_id": req_id,
            });
            match write_global_ctl_with_timeout(&session.shell, &req_id, &cmd, REMOTE_CTL_TIMEOUT)
                .await
            {
                Ok(res) => {
                    dirty.notify_one();
                    let msg = res
                        .filter(|r| !r.message.is_empty())
                        .map(|r| r.message)
                        .unwrap_or_else(|| "Synchronized packages from q.lock".into());
                    let _ = updates.send(Update::Quartermaster(QuartermasterUpdate::Phase2(
                        QuartermasterPhase2Update::VerifyResult {
                            key: key.clone(),
                            ok: true,
                            message: msg.clone(),
                        },
                    )));
                    emit_op_result(updates, key, true, msg, true);
                }
                Err(err) => {
                    let msg = format!("{err:#}");
                    let _ = updates.send(Update::Quartermaster(QuartermasterUpdate::Phase2(
                        QuartermasterPhase2Update::VerifyResult {
                            key: key.clone(),
                            ok: false,
                            message: msg.clone(),
                        },
                    )));
                    emit_op_result(updates, key, false, msg, false);
                }
            }
        }
    }
}

#[cfg(test)]
mod optional_read_tests {
    use std::collections::HashSet;
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::{Arc, Mutex};

    use alan_ap::reference::MemFs;
    use alan_ap::{
        ErrorCode, Fid, FileKind, FileServer, InProcessTransport, Offset, OpenMode, Qid, Stat,
    };
    use alan_shell::Shell;

    use super::super::ap_client::{FileserverGrantDirDto, read_installed_packages};
    use super::super::types::{BindingMode, MountAccess};
    use super::read_lock_doc;

    type Reply<'a, T> = Pin<Box<dyn Future<Output = Result<T, ErrorCode>> + Send + 'a>>;

    struct FaultingReadFs {
        inner: Arc<MemFs>,
        fail_paths: Vec<Vec<String>>,
        fault_fids: Mutex<HashSet<Fid>>,
    }

    impl FaultingReadFs {
        fn new(inner: Arc<MemFs>, fail_paths: Vec<Vec<String>>) -> Self {
            Self {
                inner,
                fail_paths,
                fault_fids: Mutex::new(HashSet::new()),
            }
        }
    }

    impl FileServer for FaultingReadFs {
        fn walk<'life0, 'life1, 'async_trait>(
            &'life0 self,
            fid: Fid,
            newfid: Fid,
            names: &'life1 [String],
        ) -> Reply<'async_trait, Qid>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                let qid = self.inner.walk(fid, newfid, names).await?;
                if self
                    .fail_paths
                    .iter()
                    .any(|target| target.as_slice() == names)
                {
                    self.fault_fids
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .insert(newfid);
                }
                Ok(qid)
            })
        }

        fn open<'life0, 'async_trait>(
            &'life0 self,
            fid: Fid,
            mode: OpenMode,
        ) -> Reply<'async_trait, Qid>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { self.inner.open(fid, mode).await })
        }

        fn read<'life0, 'async_trait>(
            &'life0 self,
            fid: Fid,
            offset: Offset,
            count: u32,
        ) -> Reply<'async_trait, Vec<u8>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                if self
                    .fault_fids
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .contains(&fid)
                {
                    return Err(ErrorCode::Io);
                }
                self.inner.read(fid, offset, count).await
            })
        }

        fn write<'life0, 'life1, 'async_trait>(
            &'life0 self,
            fid: Fid,
            offset: Offset,
            data: &'life1 [u8],
        ) -> Reply<'async_trait, u32>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { self.inner.write(fid, offset, data).await })
        }

        fn stat<'life0, 'async_trait>(&'life0 self, fid: Fid) -> Reply<'async_trait, Stat>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { self.inner.stat(fid).await })
        }

        fn create<'life0, 'life1, 'async_trait>(
            &'life0 self,
            fid: Fid,
            newfid: Fid,
            name: &'life1 str,
            kind: FileKind,
        ) -> Reply<'async_trait, Qid>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { self.inner.create(fid, newfid, name, kind).await })
        }

        fn remove<'life0, 'async_trait>(&'life0 self, fid: Fid) -> Reply<'async_trait, ()>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { self.inner.remove(fid).await })
        }

        fn clunk<'life0, 'async_trait>(&'life0 self, fid: Fid) -> Reply<'async_trait, ()>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                self.fault_fids
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .remove(&fid);
                self.inner.clunk(fid).await
            })
        }

        fn discard<'life0, 'async_trait>(&'life0 self, fid: Fid) -> Reply<'async_trait, ()>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                self.fault_fids
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .remove(&fid);
                self.inner.discard(fid).await
            })
        }
    }

    async fn seed_pkg(fs: &MemFs, next_fid: &mut u64, installed_fid: Fid, id: &str) -> Fid {
        let dir_fid = Fid::new(*next_fid);
        *next_fid += 1;
        fs.create(installed_fid, dir_fid, id, FileKind::Dir)
            .await
            .expect("pkg dir");
        let man_fid = Fid::new(*next_fid);
        *next_fid += 1;
        fs.create(dir_fid, man_fid, "manifest.json", FileKind::File)
            .await
            .expect("manifest");
        fs.open(man_fid, OpenMode::Write)
            .await
            .expect("open manifest");
        let manifest = format!(r#"{{"schema_version":2,"id":"{id}","revision":"rev-1"}}"#);
        fs.write(man_fid, 0, manifest.as_bytes())
            .await
            .expect("write manifest");
        fs.clunk(man_fid).await.expect("clunk manifest");
        dir_fid
    }

    #[tokio::test]
    async fn read_installed_packages_distinguishes_corrupt_or_io_binding_from_not_found() {
        let inner = Arc::new(MemFs::writable());
        inner
            .create(Fid::ROOT, Fid::new(10), "mnt", FileKind::Dir)
            .await
            .expect("mnt");
        inner
            .create(Fid::new(10), Fid::new(11), "package", FileKind::Dir)
            .await
            .expect("package");
        inner
            .create(Fid::new(11), Fid::new(12), "installed", FileKind::Dir)
            .await
            .expect("installed");

        let mut next = 20_u64;
        let io_dir = seed_pkg(&inner, &mut next, Fid::new(12), "io-fail").await;
        let corrupt_dir = seed_pkg(&inner, &mut next, Fid::new(12), "corrupt-json").await;
        let unbound_dir = seed_pkg(&inner, &mut next, Fid::new(12), "unbound-missing").await;
        let ok_dir = seed_pkg(&inner, &mut next, Fid::new(12), "fileserver-ok").await;

        for (dir, payload) in [
            (io_dir, br#"{"package_id":"io-fail","mode":"active"}"#.as_slice()),
            (corrupt_dir, br#"{not-valid-json"#.as_slice()),
            (
                ok_dir,
                br#"{"package_id":"fileserver-ok","mode":"active","access":"read_write","allow_network":true,"grant_dirs":[{"path":"/srv/data","access":"read_only"}],"allow_local_unix_sockets":true}"#.as_slice(),
            ),
        ] {
            let f = Fid::new(next);
            next += 1;
            inner
                .create(dir, f, "binding.json", FileKind::File)
                .await
                .expect("binding file");
            inner.open(f, OpenMode::Write).await.expect("open binding");
            inner.write(f, 0, payload).await.expect("write binding");
            inner.clunk(f).await.expect("clunk binding");
        }
        for fid in [
            io_dir,
            corrupt_dir,
            unbound_dir,
            ok_dir,
            Fid::new(12),
            Fid::new(11),
            Fid::new(10),
        ] {
            inner.clunk(fid).await.expect("clunk dir");
        }

        let fault_fs = Arc::new(FaultingReadFs::new(
            Arc::clone(&inner),
            vec![vec![
                "mnt".into(),
                "package".into(),
                "installed".into(),
                "io-fail".into(),
                "binding.json".into(),
            ]],
        ));
        let shell = Shell::new(InProcessTransport::new(fault_fs));

        let pkgs = read_installed_packages(&shell)
            .await
            .expect("read_installed_packages");
        assert_eq!(pkgs.len(), 4);

        let by_id = |id: &str| pkgs.iter().find(|p| p.id == id).expect("pkg present");

        let io_pkg = by_id("io-fail");
        assert!(!io_pkg.binding_known());
        assert!(
            io_pkg
                .binding_error
                .as_deref()
                .is_some_and(|e| e.contains("Io")),
            "expected Io error detail, got {:?}",
            io_pkg.binding_error
        );

        let corrupt_pkg = by_id("corrupt-json");
        assert!(!corrupt_pkg.binding_known());
        assert!(
            corrupt_pkg
                .binding_error
                .as_deref()
                .is_some_and(|e| e.contains("decode")),
            "expected decode error detail, got {:?}",
            corrupt_pkg.binding_error
        );

        let unbound_pkg = by_id("unbound-missing");
        assert!(unbound_pkg.binding_known());
        assert_eq!(unbound_pkg.binding.mode, BindingMode::Catalog);

        let ok_pkg = by_id("fileserver-ok");
        assert!(ok_pkg.binding_known());
        assert_eq!(ok_pkg.binding.mode, BindingMode::Active);
        assert_eq!(ok_pkg.binding.access, MountAccess::ReadWrite);
        assert_eq!(
            ok_pkg.binding.grant_dirs,
            vec![FileserverGrantDirDto {
                path: "/srv/data".into(),
                access: MountAccess::ReadOnly,
            }]
        );
        assert!(ok_pkg.binding.allow_local_unix_sockets);

        // Missing `/mnt/package/lock` (`NotFound`) resolves cleanly to `Ok(None)`.
        assert!(read_lock_doc(&shell).await.expect("missing lock").is_none());
    }
}
