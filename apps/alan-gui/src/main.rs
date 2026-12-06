//! Direct macOS launcher; the NSH runner uses the same registered `App`.
//!
//! `alan-gui --probe [runtime-dir]` prints one read-only projection without a
//! window, for verifying the aP path against a live terminal instance.

fn probe(dir: Option<String>) -> std::process::ExitCode {
    use alan_gui::{client, discovery};
    let candidates = match dir {
        Some(dir) => {
            match discovery::inspect(std::path::Path::new(&dir), discovery::current_uid(), |_| {
                true
            }) {
                Ok(c) => vec![c],
                Err(err) => {
                    eprintln!("not attachable: {err:?}");
                    return std::process::ExitCode::FAILURE;
                }
            }
        }
        None => discovery::discover(&discovery::search_roots()),
    };
    println!("{} candidate(s)", candidates.len());
    let runtime = tokio::runtime::Runtime::new().expect("tokio runtime");
    for candidate in candidates {
        println!(
            "— {} · {}",
            candidate.short_id(),
            candidate.runtime_dir.display()
        );
        let result = runtime.block_on(async {
            let session = client::attach(&candidate).await?;
            let agent = session.root_agent().await?;
            anyhow::Ok((agent.clone(), session.snapshot(&agent).await?))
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
                    discovery::attach_command(&candidate.runtime_dir, &agent)
                );
            }
            Err(err) => println!("  error: {err:#}"),
        }
    }
    std::process::ExitCode::SUCCESS
}

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    use nsh_platform_macos as platform;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--probe" => return probe(args.next()),
            "--attach" => match args.next() {
                Some(dir) => alan_gui::attach_on_launch(dir.into()),
                None => {
                    eprintln!(
                        "usage: alan-gui [--open <project-dir>] [--attach <runtime-dir>] [--stage <conversation|tape|changes>] [--drawer <mnt|fs|closed>] [--rack <top|side>] [--rack-bay <open|closed>] [--probe [runtime-dir]]"
                    );
                    return std::process::ExitCode::FAILURE;
                }
            },
            "--open" => match args.next() {
                Some(dir) => alan_gui::open_on_launch(dir.into()),
                None => {
                    eprintln!(
                        "usage: alan-gui [--open <project-dir>] [--attach <runtime-dir>] [--stage <conversation|tape|changes>] [--drawer <mnt|fs|closed>] [--rack <top|side>] [--rack-bay <open|closed>] [--probe [runtime-dir]]"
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
            "--rack" => match args.next() {
                Some(rack) => alan_gui::rack_on_launch(&rack),
                None => return std::process::ExitCode::FAILURE,
            },
            "--rack-bay" => match args.next() {
                Some(bay) => alan_gui::rack_bay_on_launch(&bay),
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
            "--style" => match args.next() {
                Some(style) => alan_gui::style_on_launch(&style),
                None => return std::process::ExitCode::FAILURE,
            },
            _ => {}
        }
    }
    platform::run_app(
        platform::AppSource::Rust(platform::Root::of::<alan_gui::App>().app_id(alan_gui::APP_ID)),
        platform::AppOptions {
            title: "Alan".to_owned(),
            app_id: alan_gui::APP_ID.to_owned(),
            size: (1280, 820),
            keep_alive_on_close: true,
            ..Default::default()
        },
    )
}

#[cfg(not(target_os = "macos"))]
fn main() -> std::process::ExitCode {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some("--probe") {
        return probe(args.next());
    }
    eprintln!("Alan.app targets macOS; use --probe for a headless projection.");
    std::process::ExitCode::FAILURE
}
