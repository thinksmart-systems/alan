use super::*;
use std::process::Command;

fn exit_at(root: &Path, step: &str, action: &str) {
    let result = Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "workstation_vm::disk::switch_tests::switch_child",
        ])
        .env("ALAN_TEST_DISK_EXIT", step)
        .env("ALAN_TEST_DISK_ACTION", action)
        .env("ALAN_TEST_DISK_ROOT", root)
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(86), "{step} {result:?}");
}

#[test]
#[ignore = "subprocess entry point"]
fn switch_child() {
    let Some(root) = std::env::var_os("ALAN_TEST_DISK_ROOT") else {
        return;
    };
    let d = WorkstationDiskLayout::from_root(root.into());
    let _guard = d.try_acquire_lock().unwrap();
    match std::env::var("ALAN_TEST_DISK_ACTION").unwrap().as_str() {
        "cleanup-error" => {
            d.reset_disk(MIN_DISK_SIZE_BYTES, false).unwrap();
            assert!(d.disk_notice().unwrap().contains("Cleanup pending"));
            d.ensure_provisioned(MIN_DISK_SIZE_BYTES).unwrap();
            fs::write(d.personal_dir.join("new"), "retained").unwrap();
            assert!(d.create_snapshot("unsafe", None).is_err());
            return;
        }
        "flush-error" => {
            assert!(d.reset_disk(MIN_DISK_SIZE_BYTES, false).is_err());
            return;
        }
        "rollback" => d.rollback_to_snapshot("base"),
        "recover" => d.ensure_provisioned(MIN_DISK_SIZE_BYTES),
        action => d.reset_disk(MIN_DISK_SIZE_BYTES, action == "purge"),
    }
    .unwrap();
}

#[test]
fn interrupted_replacements_recover_once() {
    for action in ["rollback", "reset", "purge"] {
        for step in ["prepared", "moved", "activated", "purged", "cleanup"] {
            if step == "purged" && action != "purge" {
                continue;
            }
            let tmp = tempfile::tempdir().unwrap();
            let d = WorkstationDiskLayout::from_root(tmp.path().join("ws"));
            let host = tmp.path().join("outside");
            fs::write(&host, "unchanged").unwrap();
            let files = [
                &d.personal_dir,
                &d.cache_dir,
                &d.rootfs_dir,
                &d.browser_profile_dir,
            ];
            {
                let _guard = d.try_acquire_lock().unwrap();
                d.ensure_provisioned(MIN_DISK_SIZE_BYTES).unwrap();
                for dir in files {
                    fs::write(dir.join("file"), "base").unwrap();
                }
                use std::os::unix::fs::FileExt;
                let image = OpenOptions::new().write(true).open(&d.image_path).unwrap();
                image.write_all_at(b"B", 0).unwrap();
                d.create_snapshot("base", None).unwrap();
                image.write_all_at(b"A", 0).unwrap();
                for dir in files {
                    fs::write(dir.join("file"), "updated").unwrap();
                }
            }
            let markers = [".alan-apple-gen", ".alan-apple-rootfs-captured"];
            for marker in markers {
                fs::write(d.root.join(marker), "old").unwrap();
            }
            let state = serde_json::json!({
                "name":"ws","disk_size_bytes":1,"cpus":2,"memory_mib":2048,
                "network_enabled":false,"vm_id":"ws","backend":"simulated",
                "host_pid":55,"updated_at_ms":1,"last_snapshot":"previous"
            });
            fs::write(d.root.join("state.json"), state.to_string()).unwrap();
            exit_at(&d.root, step, action);
            assert!(d.disk_notice().is_some());
            if step == "moved" {
                exit_at(&d.root, "restored", "recover");
            }
            let applied = !matches!(step, "moved" | "prepared");
            for _ in 0..2 {
                let _guard = d.try_acquire_lock().unwrap();
                d.ensure_provisioned(MIN_DISK_SIZE_BYTES).unwrap();
                for dir in files {
                    let file = dir.join("file");
                    if applied && action != "rollback" {
                        assert!(!file.exists());
                    } else {
                        assert_eq!(
                            fs::read_to_string(file).unwrap(),
                            if applied { "base" } else { "updated" }
                        );
                    }
                }
                let mut marker = [0];
                File::open(&d.image_path)
                    .unwrap()
                    .read_exact(&mut marker)
                    .unwrap();
                assert_eq!(
                    marker[0],
                    if !applied {
                        b'A'
                    } else if action == "rollback" {
                        b'B'
                    } else {
                        0
                    }
                );
                for marker in markers {
                    assert_eq!(d.root.join(marker).exists(), !applied);
                }
                let state = super::super::read_persisted_state(&d.root)
                    .unwrap()
                    .unwrap();
                assert_eq!(state.host_pid, if applied { None } else { Some(55) });
                assert_eq!(
                    state.disk_size_bytes,
                    if applied { MIN_DISK_SIZE_BYTES } else { 1 }
                );
                assert_eq!(
                    state.last_snapshot.as_deref(),
                    if !applied {
                        Some("previous")
                    } else if action == "rollback" {
                        Some("base")
                    } else {
                        None
                    }
                );
                assert_eq!(fs::read(&host).unwrap(), b"unchanged");
                assert_eq!(
                    d.list_snapshots().unwrap().len(),
                    usize::from(!(applied && action == "purge"))
                );
                assert_eq!(fs::read_dir(&d.staging_dir).unwrap().count(), 0);
                assert!(d.disk_notice().is_none());
            }
        }
    }
}

#[test]
fn failed_stage_preserves_old_and_failed_retirement_preserves_new() {
    let tmp = tempfile::tempdir().unwrap();
    let d = WorkstationDiskLayout::from_root(tmp.path().join("ws"));
    d.ensure_provisioned(MIN_DISK_SIZE_BYTES).unwrap();
    fs::write(d.personal_dir.join("old"), "original").unwrap();
    for step in ["flush", "cleanup"] {
        let result = Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "workstation_vm::disk::switch_tests::switch_child",
            ])
            .env("ALAN_TEST_DISK_FAIL", step)
            .env("ALAN_TEST_DISK_ACTION", format!("{step}-error"))
            .env("ALAN_TEST_DISK_ROOT", &d.root)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        let _guard = d.try_acquire_lock().unwrap();
        d.ensure_provisioned(MIN_DISK_SIZE_BYTES).unwrap();
        assert_eq!(fs::read_dir(&d.staging_dir).unwrap().count(), 0);
        assert_eq!(d.personal_dir.join("old").exists(), step == "flush");
        assert_eq!(d.personal_dir.join("new").exists(), step == "cleanup");
    }
    fs::write(d.root.join("disk-switch-v1.json"), b"{}").unwrap();
    assert!(d.reset_disk(MIN_DISK_SIZE_BYTES, true).is_err());
    assert!(d.personal_dir.join("new").exists());
}
