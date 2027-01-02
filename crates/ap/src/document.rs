//! Bounded, per-fid storage for files that commit on clunk.

use crate::{ErrorCode, Offset};

/// An open document. Only a successful write (including an empty one) can
/// produce a value for the owner to validate and publish at clunk.
#[derive(Clone, Debug, Default)]
pub struct Document {
    bytes: Vec<u8>,
    state: State,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum State {
    #[default]
    Untouched,
    Written,
    Failed,
}

impl Document {
    /// Start an offset edit without publishing the seed on an untouched clunk.
    pub fn seeded(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            state: State::Untouched,
        }
    }

    /// Place a chunk, zero-filling gaps. A rejected chunk invalidates all
    /// earlier bytes on this fid, even when they form a valid document.
    pub fn write(&mut self, offset: Offset, data: &[u8], limit: usize) -> Result<u32, ErrorCode> {
        if self.state == State::Failed {
            return Err(ErrorCode::BadRequest);
        }
        let result = write_at(&mut self.bytes, offset, data, limit);
        if result.is_err() {
            self.fail();
        } else {
            self.state = State::Written;
        }
        result
    }

    /// Accept only the next contiguous chunk of a sequential document.
    pub fn append(&mut self, offset: Offset, data: &[u8], limit: usize) -> Result<u32, ErrorCode> {
        if offset != self.bytes.len() as u64 {
            self.fail();
            return Err(ErrorCode::BadRequest);
        }
        self.write(offset, data, limit)
    }

    /// Invalidate the document when the owner rejects a write before copying it.
    pub fn fail(&mut self) {
        self.bytes = Vec::new();
        self.state = State::Failed;
    }

    /// Borrow staged bytes for a file supporting read-your-writes.
    pub fn written(&self) -> Option<&[u8]> {
        (self.state == State::Written).then_some(&self.bytes)
    }

    /// Consume the document, preserving the distinction between an untouched
    /// fid, a successful (possibly empty) write, and a failed write.
    pub fn finish(self) -> Result<Option<Vec<u8>>, ErrorCode> {
        match self.state {
            State::Untouched => Ok(None),
            State::Written => Ok(Some(self.bytes)),
            State::Failed => Err(ErrorCode::BadRequest),
        }
    }
}

pub(crate) fn write_at(
    buf: &mut Vec<u8>,
    offset: Offset,
    data: &[u8],
    limit: usize,
) -> Result<u32, ErrorCode> {
    let count = u32::try_from(data.len()).map_err(|_| ErrorCode::BadRequest)?;
    let start = usize::try_from(offset).map_err(|_| ErrorCode::BadRequest)?;
    let end = start
        .checked_add(data.len())
        .filter(|&end| end <= limit)
        .ok_or(ErrorCode::BadRequest)?;
    if buf.len() < end {
        buf.resize(end, 0);
    }
    buf[start..end].copy_from_slice(data);
    Ok(count)
}
