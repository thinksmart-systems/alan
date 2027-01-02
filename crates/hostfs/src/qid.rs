//! Qid identity must agree for descriptor metadata and non-following stat.
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::os::unix::fs::MetadataExt;
use std::time::Duration;

use alan_ap::{ErrorCode, FileKind, Qid};

use super::{HostEntryKind, entry_kind_from_stat, file_kind};

pub(super) fn from_metadata(metadata: &std::fs::Metadata) -> Result<Qid, ErrorCode> {
    Ok(Qid {
        kind: file_kind(metadata)?,
        path: identity(metadata.dev(), metadata.ino()),
        version: timestamp(metadata.mtime(), metadata.mtime_nsec()),
    })
}

// libc uses a narrower dev_t on Darwin than MetadataExt does.
#[allow(
    clippy::unnecessary_cast,
    reason = "normalize platform-specific stat field widths"
)]
pub(super) fn from_stat(stat: &libc::stat) -> Result<Qid, ErrorCode> {
    let kind = match entry_kind_from_stat(stat)? {
        HostEntryKind::Dir => FileKind::Dir,
        HostEntryKind::File => FileKind::File,
        HostEntryKind::Symlink => return Err(ErrorCode::NoAccess),
    };
    Ok(Qid {
        kind,
        path: identity(stat.st_dev as u64, stat.st_ino as u64),
        version: timestamp(stat.st_mtime as i64, stat.st_mtime_nsec as i64),
    })
}

fn identity(device: u64, inode: u64) -> u64 {
    let mut hasher = DefaultHasher::new();
    device.hash(&mut hasher);
    inode.hash(&mut hasher);
    hasher.finish()
}

fn timestamp(seconds: i64, nanos: i64) -> u32 {
    match (u64::try_from(seconds), u32::try_from(nanos)) {
        (Ok(seconds), Ok(nanos)) if nanos < 1_000_000_000 => version(Duration::new(seconds, nanos)),
        _ => 0,
    }
}

pub(super) fn for_link(rel: &[String]) -> u64 {
    let mut hasher = DefaultHasher::new();
    rel.hash(&mut hasher);
    hasher.finish()
}

pub(super) fn version(duration: Duration) -> u32 {
    let mut hasher = DefaultHasher::new();
    duration.as_secs().hash(&mut hasher);
    duration.subsec_nanos().hash(&mut hasher);
    hasher.finish() as u32
}
