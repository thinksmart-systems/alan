fn main() {
    println!("cargo:rerun-if-changed=src/ios_qr_scanner.m");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("ios") {
        cc::Build::new()
            .file("src/ios_qr_scanner.m")
            .flag("-fobjc-arc")
            .compile("alan_ios_qr_scanner");
        println!("cargo:rustc-link-lib=framework=AVFoundation");
        println!("cargo:rustc-link-lib=framework=UIKit");
        println!("cargo:rustc-link-lib=framework=QuartzCore");
    }
}
