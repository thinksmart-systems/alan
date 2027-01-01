//! Only a Host build can select privileged boot inputs. Development builds
//! may omit the complete set. Distribution builds require it explicitly.
use std::{env, fs, path::Path};

fn main() -> Result<(), &'static str> {
    for key in [
        "ALAN_GUEST_MOUNT",
        "ALAN_GUEST_BUSYBOX",
        "ALAN_GUEST_RUST_SHA256",
        "ALAN_REQUIRE_GUEST",
    ] {
        println!("cargo:rerun-if-env-changed={key}");
    }
    println!("cargo:rustc-check-cfg=cfg(embedded_guest_mount)");
    println!("cargo:rustc-check-cfg=cfg(embedded_busybox)");

    let linux = env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux");
    let required = env::var_os("ALAN_REQUIRE_GUEST").is_some();
    let helper = env::var_os("ALAN_GUEST_MOUNT");
    let busybox = env::var_os("ALAN_GUEST_BUSYBOX");
    let rust = env::var("ALAN_GUEST_RUST_SHA256").ok();
    if !required && helper.is_none() && busybox.is_none() && rust.is_none() {
        return Ok(());
    }
    let machine = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => 183,
        Ok("x86_64") => 62,
        _ => return Err("unsupported Guest architecture"),
    };
    let helper = helper.ok_or("a Guest build requires ALAN_GUEST_MOUNT")?;
    validate("ALAN_GUEST_MOUNT", Path::new(&helper), machine);
    println!("cargo:rustc-cfg=embedded_guest_mount");
    if linux {
        let busybox = busybox.ok_or("a Linux Guest build requires ALAN_GUEST_BUSYBOX")?;
        validate("ALAN_GUEST_BUSYBOX", Path::new(&busybox), machine);
        println!("cargo:rustc-cfg=embedded_busybox");
        if required || rust.is_some() {
            let hash = rust.ok_or("a Linux release requires ALAN_GUEST_RUST_SHA256")?;
            assert!(
                hash.len() == 64
                    && hash
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
                "invalid ALAN_GUEST_RUST_SHA256"
            );
        }
    }
    Ok(())
}

fn validate(name: &str, path: &Path, machine: u16) {
    assert!(path.is_absolute(), "{name} must be an absolute file path");
    println!("cargo:rerun-if-changed={}", path.display());
    let bytes = fs::read(path).unwrap_or_else(|e| panic!("cannot read {name}: {e}"));
    assert!(
        static_linux_binary(&bytes, machine),
        "{name} must be a matching static Linux ELF"
    );
}

// Both supported Guest targets use ELF64 little-endian. A PT_INTERP
// segment requires a loader absent from the minimal boot filesystem.
fn static_linux_binary(bytes: &[u8], machine: u16) -> bool {
    let Ok(header) = <&[u8; 64]>::try_from(bytes.get(..64).unwrap_or_default()) else {
        return false;
    };
    if &header[..6] != b"\x7fELF\x02\x01"
        || header[18..20] != machine.to_le_bytes()
        || !matches!(u16::from_le_bytes([header[16], header[17]]), 2 | 3)
    {
        return false;
    }
    let mut offset = [0; 8];
    offset.copy_from_slice(&header[32..40]);
    let start = u64::from_le_bytes(offset) as usize;
    let size = u16::from_le_bytes([header[54], header[55]]) as usize;
    let count = u16::from_le_bytes([header[56], header[57]]) as usize;
    let Some(table) = bytes.get(start..start.saturating_add(size * count)) else {
        return false;
    };
    size == 56
        && table
            .chunks_exact(size)
            .any(|h| h[..4] == 1u32.to_le_bytes())
        && !table
            .chunks_exact(size)
            .any(|h| h[..4] == 3u32.to_le_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_truncated_incompatible_or_loader_dependent_boot_files() {
        let mut elf = [0u8; 64 + 2 * 56];
        elf[..6].copy_from_slice(b"\x7fELF\x02\x01");
        elf[16] = 2;
        elf[18] = 62;
        elf[32] = 64;
        elf[54] = 56;
        elf[56] = 2;
        elf[64] = 1;
        assert!(static_linux_binary(&elf, 62));
        assert!(!static_linux_binary(&elf, 183));
        for end in 0..elf.len() {
            assert!(!static_linux_binary(&elf[..end], 62));
        }
        elf[120] = 3;
        assert!(!static_linux_binary(&elf, 62));
        elf[32..40].fill(0xff);
        assert!(!static_linux_binary(&elf, 62));
    }
}
