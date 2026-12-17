//! Direct macOS launcher; the NSH runner uses the same registered `App`.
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
        None => discovery::discover(&discovery::search_roots()),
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

#[cfg(target_os = "macos")]
#[allow(clippy::print_stderr, reason = "CLI usage error output")]
fn main() -> std::process::ExitCode {
    use nsh_platform_macos as platform;

    init_tracing();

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
    let background = std::env::var("ALAN_GUI_BACKGROUND").as_deref() == Ok("1");
    tracing::info!(app_id = alan_gui::APP_ID, background, "launching alan-gui");
    platform::run_app(
        platform::AppSource::Rust(platform::Root::of::<alan_gui::App>().app_id(alan_gui::APP_ID)),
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

#[cfg(not(target_os = "macos"))]
#[allow(clippy::print_stderr, reason = "CLI platform error output")]
fn main() -> std::process::ExitCode {
    init_tracing();
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some("--probe") {
        return probe(args.next());
    }
    eprintln!("Alan.app targets macOS; use --probe for a headless projection.");
    std::process::ExitCode::FAILURE
}
