//! Pure `aP` client for Phase 2 `/mnt/package/{taps,lock,staged}` projections and control ops.

use alan_ap::FileKind;
use alan_shell::Shell;
use anyhow::Result;
use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc};

use crate::client::{Session, fresh_uuid_v4};
use crate::worker::Update;

use super::ap_client::{
    REMOTE_CTL_TIMEOUT, read_bounded, write_global_ctl_with_timeout, write_item_ctl,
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
        let Ok(meta_bytes) =
            read_bounded(shell, &format!("{base}/meta.json"), MAX_PHASE2_JSON_BYTES).await
        else {
            continue;
        };
        let Ok(mut meta) = serde_json::from_slice::<TapMetaDoc>(&meta_bytes) else {
            continue;
        };
        if meta.alias.is_empty() {
            meta.alias = alias.clone();
        }
        let status: TapStatusDoc =
            read_bounded(shell, &format!("{base}/status"), MAX_PHASE2_JSON_BYTES)
                .await
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_else(|| TapStatusDoc {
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
                });
        let index: TapIndexDoc = if meta.trusted && !meta.pending_tofu {
            read_bounded(shell, &format!("{base}/index.json"), MAX_PHASE2_JSON_BYTES)
                .await
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_else(|| TapIndexDoc {
                    tap: meta.alias.clone(),
                    ..Default::default()
                })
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
    let Ok(bytes) = read_bounded(shell, &path, MAX_PHASE2_JSON_BYTES).await else {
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
        if let Ok(bytes) = read_bounded(shell, &path, MAX_PHASE2_JSON_BYTES).await
            && let Ok(mut review) = serde_json::from_slice::<StagedPackageReviewDto>(&bytes)
        {
            if review.staged_id.is_empty() {
                review.staged_id = id;
            }
            out.push(review);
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
    let bytes = read_bounded(shell, &path, MAX_PHASE2_JSON_BYTES)
        .await
        .ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Fetch all Phase 2 remote projections (`taps`, `lock`, `staged_reviews`) and emit `RemoteStateLoaded`.
pub(super) async fn emit_remote_state(
    shell: &Shell,
    key: String,
    updates: &mpsc::UnboundedSender<Update>,
) {
    let taps = read_taps(shell).await.unwrap_or_default();
    let lock_doc = read_lock_doc(shell).await.ok().flatten();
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
