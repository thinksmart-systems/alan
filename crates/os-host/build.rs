//! Only the Host build can choose the privileged Linux guest entrypoint.
fn main() {
    println!("cargo:rerun-if-env-changed=ALAN_GUEST_BUSYBOX");
    println!("cargo:rustc-check-cfg=cfg(embedded_busybox)");
    if std::env::var_os("ALAN_GUEST_BUSYBOX").is_some() {
        println!("cargo:rustc-cfg=embedded_busybox");
    }
    println!("cargo:rerun-if-env-changed=ALAN_GUEST_MOUNT");
    println!("cargo:rustc-check-cfg=cfg(embedded_guest_mount)");
    if std::env::var_os("ALAN_GUEST_MOUNT").is_some() {
        println!("cargo:rustc-cfg=embedded_guest_mount");
    }
}
