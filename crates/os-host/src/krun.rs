//! Child process entry for the two Linux libkrun workloads. Unshare has already
//! established the user, mount and optional network namespaces at this point.
#![allow(
    unsafe_code,
    reason = "dynamic libkrun.so.1 C ABI at the Linux platform boundary"
)]

use anyhow::{Context, Result, bail, ensure};
use std::ffi::{CStr, CString, OsString, c_char};
use std::os::unix::ffi::OsStrExt;

type Ptr = *const c_char;

static CHILD_EXECUTABLE: std::sync::OnceLock<OsString> = std::sync::OnceLock::new();

/// Embedders without a `dispatch_child` entry point must provide the absolute
/// path of their trusted alan-os-host binary once, before launching guests.
/// Never look up a helper via PATH or the workspace.
pub fn set_child_executable(path: &std::path::Path) -> Result<()> {
    ensure!(path.is_absolute(), "expected absolute alan-os-host path");
    ensure!(
        CHILD_EXECUTABLE.get_or_init(|| path.as_os_str().to_owned()) == path.as_os_str(),
        "libkrun child executable already configured"
    );
    Ok(())
}

/// Arguments following the namespace flags for both kinds of guest.
pub(crate) fn child_args(kind: &str) -> Result<[OsString; 3]> {
    Ok([
        match CHILD_EXECUTABLE.get() {
            Some(path) => path.clone(),
            None => std::env::current_exe()?.into_os_string(),
        },
        "--alan-krun-child".into(),
        kind.into(),
    ])
}

/// Re-enter the executable as the dedicated VMM before creating Tokio threads.
#[cfg(target_os = "linux")]
pub fn dispatch_child() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new("--alan-krun-child")) {
        return Ok(());
    }
    run(c"libkrun.so.1", &args.collect::<Vec<_>>())?;
    // krun_start_enter normally exits with the guest's status.
    std::process::exit(125)
}

pub(crate) fn run(library: &CStr, args: &[OsString]) -> Result<()> {
    let persistent = match args.first().and_then(|s| s.to_str()) {
        Some("workstation") if matches!(args.len(), 9 | 10) => true,
        Some("cow") if matches!(args.len(), 2 | 3) => false,
        _ => bail!("invalid libkrun guest arguments"),
    };
    let strings = args
        .iter()
        .map(|s| CString::new(s.as_bytes()))
        .collect::<Result<Vec<_>, _>>()?;
    let (cpus, ram, network, socket) = if persistent {
        let network = strings[8].to_bytes();
        ensure!(matches!(network, b"0" | b"1"), "invalid network flag");
        (
            strings[6].to_str()?.parse::<u8>()?,
            strings[7].to_str()?.parse::<u32>()?,
            network == b"1",
            strings.get(9),
        )
    } else {
        (1, 256, false, strings.get(2))
    };
    // SAFETY: production uses the fixed platform soname in an env-cleared
    // child. Keep it mapped for the lifetime of this dedicated VMM process.
    let handle = unsafe { libc::dlopen(library.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    ensure!(!handle.is_null(), "cannot load libkrun.so.1");
    // Signatures follow libkrun v1.19 include/libkrun.h. All strings and
    // NULL-terminated vectors stay alive through krun_start_enter.
    macro_rules! call {
        ($name:ident($($ty:ty),*) $(, $arg:expr)* ) => {{
            let name = concat!(stringify!($name), "\0");
            // SAFETY: handle is live and name is a nul-terminated constant.
            let symbol = unsafe { libc::dlsym(handle, name.as_ptr().cast()) };
            ensure!(!symbol.is_null(), "missing {}",stringify!($name));
            // SAFETY: each symbol is checked against its declared v1 ABI below.
            let f = unsafe { std::mem::transmute::<*mut libc::c_void,unsafe extern "C" fn($($ty),*)->i32>(symbol) };
            // SAFETY: all pointer arguments refer to the owned buffers above or static C literals.
            let result = unsafe { f($($arg),*) };
            if result < 0 {
                return Err(std::io::Error::from_raw_os_error(result.saturating_neg())).context(stringify!($name));
            }
            result
        }};
    }
    call!(krun_set_log_level(u32), 1);
    let ctx = call!(krun_create_ctx()) as u32;
    call!(krun_set_vm_config(u32, u8, u32), ctx, cpus, ram);
    call!(krun_disable_implicit_vsock(u32), ctx);
    call!(krun_set_root(u32, Ptr), ctx, strings[1].as_ptr());
    let (exe, script, path) = if persistent {
        for (tag, dir) in [c"personal", c"alan_cache", c"alan_browser"]
            .iter()
            .zip(&strings[2..5])
        {
            call!(
                krun_add_virtiofs(u32, Ptr, Ptr),
                ctx,
                tag.as_ptr(),
                dir.as_ptr()
            );
        }
        call!(
            krun_add_disk(u32, Ptr, Ptr, bool),
            ctx,
            c"alandisk".as_ptr(),
            strings[5].as_ptr(),
            false
        );
        (
            c"/sbin/alan/busybox",
            c"/sbin/alan-boot.sh",
            c"PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
        )
    } else {
        (c"/bin/busybox", c"/boot.sh", c"PATH=/bin")
    };
    if network || socket.is_some() {
        // KRUN_TSI_HIJACK_INET only for explicitly networked workstations.
        call!(krun_add_vsock(u32, u32), ctx, u32::from(network));
    }
    let mode = if let Some(socket) = socket {
        call!(
            krun_add_vsock_port(u32, u32, Ptr),
            ctx,
            9100,
            socket.as_ptr()
        );
        c"--vsock"
    } else {
        c"--offline"
    };
    let argv = [
        c"sh".as_ptr(),
        script.as_ptr(),
        mode.as_ptr(),
        std::ptr::null(),
    ];
    let env = [path.as_ptr(), std::ptr::null()];
    call!(
        krun_set_exec(u32, Ptr, *const Ptr, *const Ptr),
        ctx,
        exe.as_ptr(),
        argv.as_ptr(),
        env.as_ptr()
    );
    call!(krun_start_enter(u32), ctx);
    Ok(())
}

#[test]
fn embedded_guest_launch_uses_the_explicit_host_binary_for_both_backends() -> Result<()> {
    use std::path::Path;
    assert!(set_child_executable(Path::new("alan-os-host")).is_err());
    let host = Path::new("/trusted/bin/alan-os-host");
    set_child_executable(host)?;
    assert!(set_child_executable(Path::new("/other/alan-os-host")).is_err());
    for kind in ["cow", "workstation"] {
        let [exe, flag, mode] = child_args(kind)?;
        assert_eq!(exe, host.as_os_str());
        assert_eq!(flag, "--alan-krun-child");
        assert_eq!(mode, kind);
    }
    Ok(())
}
