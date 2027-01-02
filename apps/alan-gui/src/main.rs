//! Direct desktop launcher (macOS and Linux/Wayland); the NSH runner uses
//! the same registered `App`.
//!
//! `alan-gui --probe [runtime-dir]` prints one read-only projection without a
//! window, for verifying the aP path against a live terminal instance.

fn init_tracing() {
    use tracing_subscriber::EnvFilter;

    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("alan_gui=info,warn"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_target(true)
        .try_init();
}

#[allow(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "CLI --probe subcommand writes human-readable output"
)]
fn probe(dir: Option<String>) -> std::process::ExitCode {
    use alan_gui::{client, discovery};
    let _span = tracing::debug_span!("alan_gui.probe", dir = ?dir).entered();
    let candidates = match dir {
        Some(dir) => match discovery::inspect_live(std::path::Path::new(&dir)) {
            Ok(c) => vec![c],
            Err(err) => {
                eprintln!("not attachable: {err:?}");
                return std::process::ExitCode::FAILURE;
            }
        },
        None => {
            let mut list = discovery::inspect_canonical()
                .into_iter()
                .collect::<Vec<_>>();
            for c in discovery::discover(&discovery::search_roots()) {
                if !list
                    .iter()
                    .any(|existing| existing.status.boot_id == c.status.boot_id)
                {
                    list.push(c);
                }
            }
            list
        }
    };
    println!("{} candidate(s)", candidates.len());
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("failed to start tokio runtime: {err}");
            return std::process::ExitCode::FAILURE;
        }
    };
    for candidate in candidates {
        println!(
            "— {} · {}",
            candidate.short_id(),
            candidate.runtime_dir.display()
        );
        let result = runtime.block_on(async {
            let session = client::attach(&candidate).await?;
            let agent = session.root_agent().await?;
            let snapshot = session.snapshot(&agent).await?;
            anyhow::ensure!(snapshot.child_issue.is_none(), "Agent unavailable");
            anyhow::Ok((agent, snapshot))
        });
        match result {
            Ok((agent, snap)) => {
                println!(
                    "  {agent} · {:?} · {} messages · {} actions · {} pending · plan {}",
                    snap.activity,
                    snap.messages.len(),
                    snap.actions.len(),
                    snap.requests.len(),
                    snap.plan.len()
                );
                println!("  grants: {:?}", snap.grants);
                println!(
                    "  attach: {}",
                    discovery::attach_command(
                        &candidate.runtime_dir,
                        &agent,
                        &candidate.status.boot_id
                    )
                );
            }
            Err(err) => println!("  error: {err:#}"),
        }
    }
    std::process::ExitCode::SUCCESS
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
const APP_BACKGROUND_ENV: &str = "ALAN_GUI_BACKGROUND";

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[allow(clippy::print_stderr, reason = "CLI usage error output")]
fn main() -> std::process::ExitCode {
    if std::env::args().nth(1).as_deref() == Some("--offline-worker") {
        alan_gui::offline_worker();
        return std::process::ExitCode::SUCCESS;
    }
    if std::env::args().nth(1).as_deref() == Some("--methods") {
        use std::io::{Read, Write};
        let mut bytes = vec![];
        if !std::env::args().skip(2).eq(["--json"])
            || std::io::stdin()
                .take(32769)
                .read_to_end(&mut bytes)
                .is_err()
        {
            bytes.clear();
        }
        let response = alan_gui::methods(&bytes);
        return if writeln!(std::io::stdout().lock(), "{response}").is_ok()
            && response.get("error_code").is_none()
        {
            std::process::ExitCode::SUCCESS
        } else {
            std::process::ExitCode::FAILURE
        };
    }
    init_tracing();
    if std::env::args().nth(1).as_deref() == Some("--setup-agents") {
        let flags: Vec<_> = std::env::args().skip(2).collect();
        if !flags.is_empty() && flags != ["--check"] {
            eprintln!("usage: alan-gui --setup-agents [--check]");
            return std::process::ExitCode::FAILURE;
        }
        return match alan_gui::setup_agents(!flags.is_empty()) {
            Ok(message) => {
                eprintln!("{message}");
                std::process::ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("Setup failed: {err:#}");
                std::process::ExitCode::FAILURE
            }
        };
    }

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--probe" => return probe(args.next()),
            "--attach" => match args.next() {
                Some(dir) => alan_gui::attach_on_launch(dir.into()),
                None => {
                    eprintln!(
                        "usage: alan-gui [--open <project-dir>] [--attach <runtime-dir>] [--stage <conversation|tape|changes>] [--drawer <context|usage|closed>] [--settings <tab>] [--theme <system|light|dark>] [--probe [runtime-dir]]"
                    );
                    return std::process::ExitCode::FAILURE;
                }
            },
            "--open" => match args.next() {
                Some(dir) => alan_gui::open_on_launch(dir.into()),
                None => {
                    eprintln!(
                        "usage: alan-gui [--open <project-dir>] [--attach <runtime-dir>] [--stage <conversation|tape|changes>] [--drawer <context|usage|closed>] [--settings <tab>] [--theme <system|light|dark>] [--probe [runtime-dir]]"
                    );
                    return std::process::ExitCode::FAILURE;
                }
            },
            "--stage" => match args.next() {
                Some(stage) => alan_gui::stage_on_launch(&stage),
                None => return std::process::ExitCode::FAILURE,
            },
            "--drawer" => match args.next() {
                Some(drawer) => alan_gui::drawer_on_launch(&drawer),
                None => return std::process::ExitCode::FAILURE,
            },
            "--settings" => match args.next() {
                Some(tab) => alan_gui::settings_on_launch(&tab),
                None => return std::process::ExitCode::FAILURE,
            },
            "--theme" => match args.next() {
                Some(theme) => alan_gui::theme_on_launch(&theme),
                None => return std::process::ExitCode::FAILURE,
            },
            _ => {}
        }
    }
    let background = nsh_ui_sdk::is_background_launch_requested(Some(APP_BACKGROUND_ENV));
    tracing::info!(app_id = alan_gui::APP_ID, background, "launching alan-gui");
    #[cfg(target_os = "macos")]
    {
        use nsh_platform_macos as platform;
        platform::run_app(
            platform::AppSource::Rust(
                platform::Root::of::<alan_gui::App>().app_id(alan_gui::APP_ID),
            ),
            platform::AppOptions {
                title: "Alan".to_owned(),
                app_id: alan_gui::APP_ID.to_owned(),
                size: (1280, 820),
                keep_alive_on_close: true,
                background,
                ..Default::default()
            },
        )
    }
    #[cfg(target_os = "linux")]
    {
        use nsh_platform_linux as platform;
        platform::set_components(alan_gui::register_linux_native_components);
        let code = platform::run_app(
            platform::AppSource::Rust(
                platform::Root::of::<alan_gui::App>().app_id(alan_gui::APP_ID),
            ),
            platform::AppOptions {
                title: "Alan".to_owned(),
                app_id: alan_gui::APP_ID.to_owned(),
                size: (1280, 820),
                background,
                ..Default::default()
            },
        );
        std::process::ExitCode::from(code.get())
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
#[allow(clippy::print_stderr, reason = "CLI platform error output")]
fn main() -> std::process::ExitCode {
    init_tracing();
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some("--probe") {
        return probe(args.next());
    }
    eprintln!("alan-gui targets macOS and Linux; use --probe for a headless projection.");
    std::process::ExitCode::FAILURE
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::sync::Mutex;

    use super::APP_BACKGROUND_ENV;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    struct EnvGuard {
        key: &'static str,
        previous: Option<OsString>,
    }

    impl EnvGuard {
        fn set(key: &'static str, value: Option<&str>) -> Self {
            let previous = std::env::var_os(key);
            // SAFETY: serialized by `ENV_LOCK` across all env-mutating tests in this module.
            unsafe {
                match value {
                    Some(v) => std::env::set_var(key, v),
                    None => std::env::remove_var(key),
                }
            }
            Self { key, previous }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            // SAFETY: serialized by `ENV_LOCK` across all env-mutating tests in this module.
            unsafe {
                match &self.previous {
                    Some(v) => std::env::set_var(self.key, v),
                    None => std::env::remove_var(self.key),
                }
            }
        }
    }

    #[test]
    fn background_launch_honors_unified_and_legacy_env_vars() {
        let _lock = ENV_LOCK.lock().expect("env lock");

        {
            let _g = EnvGuard::set(nsh_ui_sdk::ENV_AGENT_BACKGROUND, None);
            let _a = EnvGuard::set(APP_BACKGROUND_ENV, None);
            assert!(!nsh_ui_sdk::is_background_launch_requested(Some(
                APP_BACKGROUND_ENV
            )));
        }
        {
            let _g = EnvGuard::set(nsh_ui_sdk::ENV_AGENT_BACKGROUND, Some("0"));
            let _a = EnvGuard::set(APP_BACKGROUND_ENV, Some("false"));
            assert!(!nsh_ui_sdk::is_background_launch_requested(Some(
                APP_BACKGROUND_ENV
            )));
        }
        {
            let _g = EnvGuard::set(nsh_ui_sdk::ENV_AGENT_BACKGROUND, Some("1"));
            let _a = EnvGuard::set(APP_BACKGROUND_ENV, None);
            assert!(nsh_ui_sdk::is_background_launch_requested(Some(
                APP_BACKGROUND_ENV
            )));
        }
        {
            let _g = EnvGuard::set(nsh_ui_sdk::ENV_AGENT_BACKGROUND, None);
            let _a = EnvGuard::set(APP_BACKGROUND_ENV, Some("1"));
            assert!(nsh_ui_sdk::is_background_launch_requested(Some(
                APP_BACKGROUND_ENV
            )));
        }
    }
}
