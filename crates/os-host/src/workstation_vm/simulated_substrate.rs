//! Deterministic, hermetic VM substrate compiled ONLY under `test` / `feature = "test-utils"`.
//!
//! Operates strictly on the Workstation's managed private disk image and personal directory
//! (zero ambient `$HOME` access) while exercising the real dual-volume lifecycle, real
//! `AlanOsHost` `aP` attachment endpoint, and real `aP` host-projection socket boundary.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;

use super::substrate::{
    VmBackendKind, VmBackendProbe, VmExecOutput, VmInstanceHandle, VmLaunchSpec, VmSubstrate,
};

/// Deterministic in-process VM substrate harness for CI and unit/integration tests.
#[derive(Clone, Debug, Default)]
pub struct SimulatedVmSubstrate {
    running: Arc<Mutex<HashMap<String, VmLaunchSpec>>>,
}

impl SimulatedVmSubstrate {
    /// Create a new deterministic in-process VM substrate harness.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of currently active simulated VMs (used by drop/cleanup regression tests).
    pub fn active_count(&self) -> usize {
        self.running.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

#[async_trait]
impl VmSubstrate for SimulatedVmSubstrate {
    fn probe(&self) -> VmBackendProbe {
        VmBackendProbe {
            backend: VmBackendKind::Simulated,
            available: true,
            detail: "deterministic local VM workstation harness".to_string(),
        }
    }

    async fn start(&self, spec: &VmLaunchSpec) -> Result<VmInstanceHandle> {
        ensure!(
            spec.personal_data_dir.is_dir() && spec.disk_image_path.is_file(),
            "simulated VM requires provisioned private disk and personal data dir"
        );
        self.running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(spec.vm_id.clone(), spec.clone());
        Ok(VmInstanceHandle {
            backend: VmBackendKind::Simulated,
            vm_id: spec.vm_id.clone(),
            pid: Some(std::process::id()),
            detail: format!("simulated persistent VM `{}`", spec.vm_id),
        })
    }

    async fn exec(&self, handle: &VmInstanceHandle, command: &str) -> Result<VmExecOutput> {
        let spec = self
            .running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&handle.vm_id)
            .cloned()
            .with_context(|| format!("simulated VM `{}` is not running", handle.vm_id))?;

        let personal = spec.personal_data_dir.join("personal");
        let trimmed = command.trim();
        if let Some(rest) = trimmed.strip_prefix("write ") {
            let (rel, content) = rest
                .split_once(' ')
                .context("simulated `write <rel> <content>` requires path and content")?;
            let target = safe_relative_target(&personal, rel)?;
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&target, content.as_bytes())?;
            return Ok(VmExecOutput {
                exit_code: 0,
                stdout: format!("wrote {rel}\n"),
                stderr: String::new(),
            });
        }
        if let Some(rel) = trimmed.strip_prefix("read ") {
            let target = safe_relative_target(&personal, rel.trim())?;
            let data = std::fs::read_to_string(&target)?;
            return Ok(VmExecOutput {
                exit_code: 0,
                stdout: data,
                stderr: String::new(),
            });
        }
        if trimmed == "wipe-personal" {
            if personal.exists() {
                for entry in std::fs::read_dir(&personal)? {
                    let entry = entry?;
                    let path = entry.path();
                    if path.is_dir() {
                        std::fs::remove_dir_all(&path)?;
                    } else {
                        std::fs::remove_file(&path)?;
                    }
                }
            }
            return Ok(VmExecOutput {
                exit_code: 0,
                stdout: "wiped personal space\n".to_string(),
                stderr: String::new(),
            });
        }
        if let Some(marker) = trimmed.strip_prefix("write-disk-header ") {
            use std::io::{Seek, SeekFrom, Write};
            let mut file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&spec.disk_image_path)?;
            file.seek(SeekFrom::Start(0))?;
            let mut block = [0u8; 64];
            let bytes = marker.as_bytes();
            let copy_len = bytes.len().min(block.len());
            block[..copy_len].copy_from_slice(&bytes[..copy_len]);
            file.write_all(&block)?;
            file.sync_all()?;
            return Ok(VmExecOutput {
                exit_code: 0,
                stdout: "updated disk header\n".to_string(),
                stderr: String::new(),
            });
        }
        bail!("unsupported simulated VM command `{trimmed}`")
    }

    async fn quiesce(&self, handle: &VmInstanceHandle) -> Result<()> {
        let running = self.running.lock().unwrap_or_else(|e| e.into_inner());
        ensure!(
            running.contains_key(&handle.vm_id),
            "simulated VM `{}` is not running",
            handle.vm_id
        );
        Ok(())
    }

    async fn stop(&self, handle: &VmInstanceHandle) -> Result<()> {
        self.running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&handle.vm_id);
        Ok(())
    }

    fn stop_sync_on_drop(&self, handle: &VmInstanceHandle) {
        self.running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&handle.vm_id);
    }

    async fn delete(&self, vm_id: &str) -> Result<()> {
        self.running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(vm_id);
        Ok(())
    }
}

fn safe_relative_target(root: &Path, rel: &str) -> Result<PathBuf> {
    let rel_path = Path::new(rel);
    ensure!(
        !rel_path.is_absolute()
            && !rel_path.as_os_str().is_empty()
            && rel_path
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_))),
        "simulated VM path must be a safe relative path inside /personal: `{rel}`"
    );
    Ok(root.join(rel_path))
}
