//! Binary entrypoint for `alan-ios` (iOS companion shell + macOS preview launcher).

fn init_tracing() {
    use tracing_subscriber::EnvFilter;

    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("alan_ios=info,warn"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_target(true)
        .try_init();
}

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    use nsh_platform_macos as platform;

    init_tracing();
    alan_ios::ota_update::ensure_crypto_provider();
    let background = nsh_ui_sdk::is_background_launch_requested(Some("ALAN_IOS_BACKGROUND"));
    tracing::info!(
        app_id = alan_ios::APP_ID,
        background,
        "launching alan-ios preview"
    );
    platform::run_app(
        platform::AppSource::Rust(
            platform::Root::of::<alan_ios::AlanIosApp>().app_id(alan_ios::APP_ID),
        ),
        platform::AppOptions {
            title: "Alan Anywhere (iOS Preview)".to_owned(),
            app_id: alan_ios::APP_ID.to_owned(),
            size: (393, 852),
            keep_alive_on_close: false,
            background,
            ..Default::default()
        },
    )
}

#[cfg(target_os = "ios")]
fn main() -> std::process::ExitCode {
    use nsh_platform_ios as platform;

    init_tracing();
    alan_ios::ota_update::ensure_crypto_provider();
    tracing::info!(app_id = alan_ios::APP_ID, "launching alan-ios on iOS UIKit");
    alan_ios::platform_ios::install_apns_observer();
    platform::run_app(
        platform::AppSource::Rust(
            platform::Root::of::<alan_ios::AlanIosApp>().app_id(alan_ios::APP_ID),
        ),
        platform::AppOptions::default(),
    )
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
fn main() -> std::process::ExitCode {
    init_tracing();
    alan_ios::ota_update::ensure_crypto_provider();
    tracing::info!(app_id = alan_ios::APP_ID, "alan-ios runtime initialized");
    std::process::ExitCode::SUCCESS
}
