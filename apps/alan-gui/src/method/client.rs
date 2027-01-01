//! Installed Quartermaster entry. No path, compiler or VM launch options.
use personal_method_command::workshop;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let Some(data) = args.next() else {
        return ExitCode::FAILURE;
    };
    if args.next().is_some() {
        return ExitCode::FAILURE;
    }
    workshop::print(workshop::relay(data.as_encoded_bytes()))
}
