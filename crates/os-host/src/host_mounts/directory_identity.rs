#![allow(
    unsafe_code,
    reason = "OS directory handle syscalls (name_to_handle_at / fgetattrlist) for standing grants"
)]
//! Filesystem-issued identifiers for standing grants. All queries use the pinned directory.
use std::fs::File;
use std::io;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::os::fd::AsRawFd;

#[cfg(target_os = "linux")]
pub(super) fn read(directory: &File) -> io::Result<Vec<u8>> {
    #[repr(C)]
    struct Handle {
        header: libc::file_handle,
        bytes: [u8; libc::MAX_HANDLE_SZ as usize],
    }
    let mut handle = Handle {
        header: libc::file_handle {
            handle_bytes: libc::MAX_HANDLE_SZ as u32,
            handle_type: 0,
            f_handle: [],
        },
        bytes: [0; libc::MAX_HANDLE_SZ as usize],
    };
    let mut mount_id = 0;
    // SAFETY: repr(C) places the advertised byte buffer immediately after the UAPI header.
    // "." resolves relative to the pinned directory, without an ambient path lookup.
    if unsafe {
        libc::name_to_handle_at(
            directory.as_raw_fd(),
            c".".as_ptr(),
            std::ptr::addr_of_mut!(handle).cast(),
            &mut mount_id,
            0,
        )
    } < 0
    {
        return Err(io::Error::last_os_error());
    }
    let bytes = handle
        .bytes
        .get(..handle.header.handle_bytes as usize)
        .filter(|bytes| !bytes.is_empty())
        .ok_or_else(|| io::Error::other("invalid filesystem handle length"))?;
    let mut id = handle.header.handle_type.to_le_bytes().to_vec();
    id.extend_from_slice(bytes);
    Ok(id)
}

#[cfg(target_os = "macos")]
pub(super) fn read(directory: &File) -> io::Result<Vec<u8>> {
    let mut attrs = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: libc::ATTR_CMN_RETURNED_ATTRS | libc::ATTR_CMN_OBJPERMANENTID,
        volattr: 0,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    };
    // Darwin packs the length, five attribute masks and the eight-byte object ID on 4-byte boundaries.
    #[repr(C)]
    struct Attributes {
        length: u32,
        returned: libc::attribute_set_t,
        id: [u8; 8],
    }
    let mut result = std::mem::MaybeUninit::<Attributes>::zeroed();
    // SAFETY: result spans the supplied buffer size and attrs is a valid attribute request.
    if unsafe {
        libc::fgetattrlist(
            directory.as_raw_fd(),
            std::ptr::addr_of_mut!(attrs).cast(),
            result.as_mut_ptr().cast(),
            size_of::<Attributes>(),
            0,
        )
    } < 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the initialized buffer contains only integers and bytes. Check the returned mask
    // and byte count before using the permanent ID, which some volumes cannot provide.
    let result = unsafe { result.assume_init() };
    if result.returned.commonattr & libc::ATTR_CMN_OBJPERMANENTID == 0
        || result.length as usize != size_of::<Attributes>()
        || result.id == [0; 8]
    {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "volume has no persistent directory ID",
        ));
    }
    Ok(result.id.to_vec())
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(super) fn read(_: &File) -> io::Result<Vec<u8>> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "persistent directory identity is unavailable on this platform",
    ))
}
