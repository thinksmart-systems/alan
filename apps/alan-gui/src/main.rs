//! Direct macOS launcher; the NSH runner uses the same registered `App`.

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    use nsh_platform_macos as platform;

    platform::run_app(
        platform::AppSource::Rust(platform::Root::of::<alan_gui::App>().app_id(alan_gui::APP_ID)),
        platform::AppOptions {
            title: "Alan".to_owned(),
            app_id: alan_gui::APP_ID.to_owned(),
            size: (1100, 760),
            ..Default::default()
        },
    )
}

#[cfg(not(target_os = "macos"))]
fn main() -> std::process::ExitCode {
    eprintln!("Alan GUI v0.1 preview targets macOS.");
    std::process::ExitCode::FAILURE
}
