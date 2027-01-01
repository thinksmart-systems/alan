//! Quartermaster json_first_arg entry. Same modules as the desktop, no UI runtime.
#[allow(
    dead_code,
    reason = "Library bindings are used only by desktop consumers"
)]
mod program;
mod requests;
#[allow(dead_code, reason = "The desktop also retains admitted images")]
mod rust;
mod script;
mod typescript;
mod workshop;

fn main() -> std::process::ExitCode {
    use std::{io::Write, process::ExitCode};
    let mut args = std::env::args_os().skip(1);
    let Some(data) = args.next() else {
        return ExitCode::FAILURE;
    };
    if data == "--offline-worker" {
        script::worker();
        return ExitCode::SUCCESS;
    }
    if data == "--workshop"
        && let Some(dir) = args.next()
        && args.next().is_none()
    {
        return if workshop::serve(std::path::Path::new(&dir)).is_ok() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    if args.next().is_some() {
        return ExitCode::FAILURE;
    }
    let reply = workshop::call(data.as_encoded_bytes());
    if writeln!(std::io::stdout().lock(), "{reply}").is_err() || reply.get("error_code").is_some() {
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
