#![allow(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "CLI binary crate writes user-facing output to stdout/stderr"
)]
//! Alan command-line and Host integration library.
//!
//! This crate provides direct CLI and host integration functionality.

pub mod cli;
pub mod installation_migration;
pub mod legacy_state;
