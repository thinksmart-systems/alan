//! aP — Alan's file-service protocol (the 9P analog).
//!
//! Everything in Alan OS is a file; aP is the single contract every file server
//! and client speaks. This crate owns the protocol shape only: the
//! [`FileServer`] trait, fid/qid value types, byte/offset stream conventions,
//! the wire [`Request`]/[`Response`] messages, error codes, and the in-process
//! fast-path transport. It depends on no other Alan crate (ADR-0025 D1/D2).
//!
//! The contract is *wire-shaped* (ADR-0024 D5): every operation is expressible
//! over fids, paths, byte buffers, offsets, and error codes, so the same
//! operations can later cross a process boundary unchanged. v1 runs servers
//! in-process over [`InProcessTransport`] with no serialization cost.

#![deny(unsafe_code, clippy::print_stdout, clippy::print_stderr)]

mod actor;
mod document;
pub mod reference;
mod server;
mod stream;
mod types;
mod version;
mod wire;

pub use actor::{
    ActorExitHandle, ActorExitReason, ActorFileServer, ActorOutcome, FileServerActor,
    spawn_file_actor,
};

pub use document::{Document, FidBuffer};
pub use server::{
    FileServer, ImportedFileServer, InProcessTransport, OwnedFid, ProcessEvent, ProcessEventSink,
    ProcessEventSource, ProcessInputEventSink, ProcessInputEventSource, ProcessIoEventKind,
    ProcessIoEventSink, ProcessIoEventSource, ProcessOutputEventSink, ProcessOutputEventSource,
    WireTransportClient, export_file_server, export_file_server_until, write_chunks,
};
pub use stream::{BoundedStream, Stream};
pub use types::{ErrorCode, Fid, FileKind, Offset, OpenMode, Qid, Stat};
pub use version::VersionTable;
pub use wire::{
    MAX_WIRE_FRAME_BYTES, READ_CHUNK_BYTES, Request, Response, WireError, WireRequestFrame,
    WireResponseFrame, WireTag, decode_request_frame, decode_response_frame,
    decode_tagged_request_frame, decode_tagged_response_frame, encode_request_frame,
    encode_response_frame, encode_tagged_request_frame, encode_tagged_response_frame,
    read_request_frame, read_response_frame, read_tagged_request_frame, read_tagged_response_frame,
    write_request_frame, write_response_frame, write_tagged_request_frame,
    write_tagged_response_frame,
};

/// Read at most `count` bytes from a finite snapshot. Offsets at or beyond
/// the end, including offsets too large for the local address space, mean EOF.
pub fn slice_bytes(bytes: &[u8], offset: Offset, count: u32) -> Vec<u8> {
    let start = usize::try_from(offset)
        .unwrap_or(usize::MAX)
        .min(bytes.len());
    let end = start.saturating_add(count as usize).min(bytes.len());
    bytes[start..end].to_vec()
}

#[test]
fn snapshot_reads_clip_to_eof_without_wrapping() {
    let bytes = b"a\xffc";
    assert_eq!(slice_bytes(bytes, 1, 1), [255]);
    assert_eq!(slice_bytes(bytes, 1, u32::MAX), [255, b'c']);
    assert!(slice_bytes(bytes, 1, 0).is_empty());
    assert!(slice_bytes(bytes, 3, 1).is_empty());
    assert!(slice_bytes(bytes, u64::MAX, u32::MAX).is_empty());
}
