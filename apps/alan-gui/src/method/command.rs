//! Owner-side evaluator. Keep the native VM outside the installed package.
use personal_method_command::{worker, workshop};

fn main() -> std::process::ExitCode {
    use std::process::ExitCode;
    let mut args = std::env::args_os().skip(1);
    let Some(data) = args.next() else {
        return ExitCode::FAILURE;
    };
    if data == "--offline-worker" {
        worker();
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
    workshop::print(workshop::call(data.as_encoded_bytes()))
}
