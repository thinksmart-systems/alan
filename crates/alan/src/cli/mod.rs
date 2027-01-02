pub mod about;
pub mod account;
pub mod attach;
pub mod attachments;
pub mod codemode;
mod codemode_capture;
pub(crate) mod companion_bridge;
pub mod connection;
pub(crate) mod connection_setup;
pub(crate) mod custom_endpoint;
pub mod dispatch;
mod dispatch_subcommands;
pub mod doctor;
pub mod fileserver_browser;
pub mod fileserver_desktop;
pub mod fileserver_gdrive;
pub mod fileserver_github;
pub mod fileserver_sys_compositor;
pub mod fileserver_sys_host;
pub mod goal;
pub mod host;
pub mod host_serve;
pub(crate) mod host_serve_mounts;
pub mod login;
pub(crate) mod login_providers;
pub mod man;
pub mod mcp_serve;
pub mod memory;
pub mod ns;
pub mod project;
pub mod q;
pub mod remote;
pub(crate) mod remote_proxy;
pub mod reset;
pub mod routing;
pub mod rpc;
pub mod skill_authoring;
pub mod skill_eval;
pub mod skills;
pub mod skills_list;
pub mod trust;
pub mod update;
pub mod workflow;
pub mod workstation;

/// Serialize CLI `--json` output compactly on pipes and pretty-printed on interactive TTYs.
pub(crate) fn encode_cli_json<T: serde::Serialize>(value: &T) -> anyhow::Result<String> {
    use std::io::IsTerminal;
    let encoded = if std::io::stdout().is_terminal() {
        serde_json::to_string_pretty(value)?
    } else {
        serde_json::to_string(value)?
    };
    Ok(encoded)
}
