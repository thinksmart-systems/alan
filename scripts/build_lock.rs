//! Small Unix primitives absent from Node. Compile directly with the repo rustc.
//! stdin duplicates the caller's open file description. flock survives here as
//! long as the parent or an inherited child descriptor holds that description.
use std::env;
use std::fs::{self, File, TryLockError};
use std::io;
use std::os::fd::AsFd;
use std::os::unix::fs::MetadataExt;

fn main() -> io::Result<()> {
    let mut args = env::args_os().skip(1);
    let action = args.next().unwrap_or_default();
    if action == "remove-scratch" {
        let path = args.next().ok_or(io::ErrorKind::InvalidInput)?;
        let info = fs::symlink_metadata(&path)?;
        if !info.is_dir()
            || args.next() != Some(info.dev().to_string().into())
            || args.next() != Some(info.ino().to_string().into())
        {
            return Err(io::Error::other("scratch directory changed"));
        }
        return fs::remove_dir_all(path);
    }

    let file = File::from(io::stdin().as_fd().try_clone_to_owned()?);
    let result = if action == "shared" {
        file.try_lock_shared()
    } else if action == "exclusive" {
        file.try_lock()
    } else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    match result {
        Ok(()) => Ok(()),
        Err(TryLockError::WouldBlock) => std::process::exit(75),
        Err(TryLockError::Error(error)) => Err(error),
    }
}
