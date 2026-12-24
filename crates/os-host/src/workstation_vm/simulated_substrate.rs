//! Deterministic, hermetic VM substrate compiled ONLY under `test` / `feature = "test-utils"`.
//!
//! Operates strictly on the Workstation's managed private disk image, persistent rootfs, and
//! personal directory (zero ambient `$HOME` access) while exercising the real dual-volume
//! lifecycle, real `AlanOsHost` `aP` attachment endpoint, VM-routed `bash` execution,
//! suspend/resume snapshot quiescing, and real `aP` host-projection socket boundary.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;

use super::substrate::{
    VmBackendKind, VmBackendProbe, VmExecOutput, VmInstanceHandle, VmLaunchSpec, VmSubstrate,
};

#[derive(Debug, Default)]
struct SimulatedState {
    running: HashMap<String, VmLaunchSpec>,
    suspended: HashSet<String>,
    recorded_commands: Vec<String>,
    suspend_count: usize,
    resume_count: usize,
}

/// Deterministic in-process VM substrate harness for CI and unit/integration tests.
#[derive(Clone, Debug, Default)]
pub struct SimulatedVmSubstrate {
    state: Arc<Mutex<SimulatedState>>,
}

impl SimulatedVmSubstrate {
    /// Create a new deterministic in-process VM substrate harness.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of currently active simulated VMs (used by drop/cleanup regression tests).
    pub fn active_count(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .running
            .len()
    }

    /// Snapshot of all commands routed through `SimulatedVmSubstrate::exec`.
    pub fn recorded_commands(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .recorded_commands
            .clone()
    }

    /// Count of `(suspend_for_snapshot, resume_after_snapshot)` calls observed.
    pub fn suspend_resume_counts(&self) -> (usize, usize) {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        (guard.suspend_count, guard.resume_count)
    }

    /// Whether `vm_id` is currently suspended for an online snapshot.
    pub fn is_suspended(&self, vm_id: &str) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .suspended
            .contains(vm_id)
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
            spec.personal_dir.is_dir()
                && spec.rootfs_dir.is_dir()
                && spec.disk_image_path.is_file(),
            "simulated VM requires provisioned private disk, rootfs, and personal dir"
        );
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.suspended.remove(&spec.vm_id);
        guard.running.insert(spec.vm_id.clone(), spec.clone());
        Ok(VmInstanceHandle {
            backend: VmBackendKind::Simulated,
            vm_id: spec.vm_id.clone(),
            pid: Some(std::process::id()),
            detail: format!("simulated persistent VM `{}`", spec.vm_id),
        })
    }

    async fn exec(&self, handle: &VmInstanceHandle, command: &str) -> Result<VmExecOutput> {
        let spec = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            ensure!(
                !guard.suspended.contains(&handle.vm_id),
                "simulated VM `{}` is suspended for snapshot",
                handle.vm_id
            );
            let spec = guard
                .running
                .get(&handle.vm_id)
                .cloned()
                .with_context(|| format!("simulated VM `{}` is not running", handle.vm_id))?;
            guard.recorded_commands.push(command.to_string());
            spec
        };

        let mut active_dir = spec.personal_dir.clone();
        let mut active_guest_cwd = "/personal".to_string();
        let rootfs = &spec.rootfs_dir;
        let mut trimmed = command.trim();
        // Support `WorkstationVmBashTool`'s non-default cwd prefix (`cd '/personal/<sub>' || exit $?\n<cmd>`).
        if let Some((first_line, rest)) = trimmed.split_once('\n')
            && let Some(dir_quoted) = first_line
                .strip_prefix("cd '")
                .and_then(|s| s.strip_suffix("' || exit $?"))
        {
            let rel = dir_quoted
                .strip_prefix("/personal/")
                .with_context(|| format!("simulated VM unsupported cd target `{dir_quoted}`"))?;
            let resolved = safe_relative_target(&spec.personal_dir, rel)?;
            ensure!(
                resolved.is_dir(),
                "simulated VM directory does not exist: {dir_quoted}"
            );
            active_dir = resolved;
            active_guest_cwd = dir_quoted.to_string();
            trimmed = rest.trim();
        }
        let personal = &active_dir;
        if let Some(rest) = trimmed.strip_prefix("write ") {
            let (rel, content) = rest
                .split_once(' ')
                .context("simulated `write <rel> <content>` requires path and content")?;
            let target = safe_relative_target(personal, rel)?;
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
            let target = safe_relative_target(personal, rel.trim())?;
            let data = std::fs::read_to_string(&target)?;
            return Ok(VmExecOutput {
                exit_code: 0,
                stdout: data,
                stderr: String::new(),
            });
        }
        if let Some(rest) = trimmed.strip_prefix("write-rootfs ") {
            let (rel, content) = rest
                .split_once(' ')
                .context("simulated `write-rootfs <rel> <content>` requires path and content")?;
            let target = safe_relative_target(rootfs, rel)?;
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&target, content.as_bytes())?;
            return Ok(VmExecOutput {
                exit_code: 0,
                stdout: format!("wrote rootfs {rel}\n"),
                stderr: String::new(),
            });
        }
        if let Some(rel) = trimmed.strip_prefix("read-rootfs ") {
            let target = safe_relative_target(rootfs, rel.trim())?;
            let data = std::fs::read_to_string(&target)?;
            return Ok(VmExecOutput {
                exit_code: 0,
                stdout: data,
                stderr: String::new(),
            });
        }
        if let Some(text) = trimmed.strip_prefix("echo ") {
            return Ok(VmExecOutput {
                exit_code: 0,
                stdout: format!("{text}\n"),
                stderr: String::new(),
            });
        }
        if trimmed == "pwd" {
            return Ok(VmExecOutput {
                exit_code: 0,
                stdout: format!("{active_guest_cwd}\n"),
                stderr: String::new(),
            });
        }
        if trimmed == "wipe-personal" {
            if personal.exists() {
                for entry in std::fs::read_dir(personal)? {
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

    async fn suspend_for_snapshot(&self, handle: &VmInstanceHandle) -> Result<()> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        ensure!(
            guard.running.contains_key(&handle.vm_id),
            "simulated VM `{}` is not running",
            handle.vm_id
        );
        ensure!(
            guard.suspended.insert(handle.vm_id.clone()),
            "simulated VM `{}` is already suspended",
            handle.vm_id
        );
        guard.suspend_count += 1;
        Ok(())
    }

    async fn resume_after_snapshot(&self, handle: &VmInstanceHandle) -> Result<()> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        ensure!(
            guard.running.contains_key(&handle.vm_id),
            "simulated VM `{}` is not running",
            handle.vm_id
        );
        guard.suspended.remove(&handle.vm_id);
        guard.resume_count += 1;
        Ok(())
    }

    async fn stop(&self, handle: &VmInstanceHandle) -> Result<()> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.suspended.remove(&handle.vm_id);
        guard.running.remove(&handle.vm_id);
        Ok(())
    }

    fn stop_sync_on_drop(&self, handle: &VmInstanceHandle) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.suspended.remove(&handle.vm_id);
        guard.running.remove(&handle.vm_id);
    }

    async fn delete(&self, vm_id: &str) -> Result<()> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.suspended.remove(vm_id);
        guard.running.remove(vm_id);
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
        "simulated VM path must be a safe relative path: `{rel}`"
    );
    Ok(root.join(rel_path))
}
