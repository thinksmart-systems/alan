//! A read-only NFSv3 projection over an owner-verified Unix socket.

mod ap_bridge;
pub mod mount;
pub mod nfs_server;
pub mod rpc;
pub mod xdr;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_mount;

pub use mount::ReifiedMountHandle;
pub use nfs_server::{NfsServerConfig, NfsService};
