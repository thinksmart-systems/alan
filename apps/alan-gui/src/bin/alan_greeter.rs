//! Standalone AlanOS Login Greeter (`greetd`) and Wayland `ext-session-lock-v1` Lock Screen.
//!
//! Deliberately isolated from `alan-gui`'s desktop `Store`, `Host Store`, `alan host serve`,
//! `Board`, and `sys-surface-bridge.sock` so it runs cleanly under an unprivileged `greeter` UID.

use std::process::ExitCode;

use alan_gui::greeter::{
    CliAction, GreeterMode, format_help, format_version, parse_cli_args, run_greeter_ui,
    run_lock_screen,
};

fn init_tracing() {
    use tracing_subscriber::EnvFilter;

    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("alan_greeter=info,alan_gui::greeter=info,warn"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_target(true)
        .try_init();
}

#[allow(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "CLI binary prints usage, version, and argument errors"
)]
fn main() -> ExitCode {
    init_tracing();

    let action = match parse_cli_args(std::env::args().skip(1)) {
        Ok(action) => action,
        Err(err) => {
            eprintln!("alan-greeter: {err}");
            return ExitCode::FAILURE;
        }
    };

    match action {
        CliAction::Help => {
            println!("{}", format_help());
            ExitCode::SUCCESS
        }
        CliAction::Version => {
            println!("{}", format_version());
            ExitCode::SUCCESS
        }
        CliAction::Run(config) => match config.mode {
            GreeterMode::Greeter => run_greeter_ui(config),
            GreeterMode::Lock => run_lock_screen(config),
        },
    }
}
