//! Bounded, per-fid storage for files that commit on clunk.

use crate::{ErrorCode, Offset};
use std::sync::Arc;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

// The attachment supplies accounting, never authority. A document retains its
// charge even when ownership moves out of the request that allocated it.
tokio::task_local! {
    pub(crate) static BUFFER_BUDGET: Arc<Semaphore>;
}

pub(crate) fn current_budget() -> Option<Arc<Semaphore>> {
    BUFFER_BUDGET.try_with(Arc::clone).ok()
}

/// An open document. Only a successful write (including an empty one) can
/// produce a value for the owner to validate and publish at clunk.
#[derive(Debug, Default)]
pub struct Document {
    bytes: Vec<u8>,
    state: State,
    bytes_held: Option<OwnedSemaphorePermit>,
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
    pub fn seeded(bytes: Vec<u8>) -> Result<Self, ErrorCode> {
        let mut doc = Self::default();
        doc.charge(bytes.len())?;
        doc.bytes = bytes;
        Ok(doc)
    }

    fn charge(&mut self, end: usize) -> Result<(), ErrorCode> {
        if end <= self.bytes.len() {
            return Ok(());
        }
        let budget = self
            .bytes_held
            .as_ref()
            .map(|p| p.semaphore().clone())
            .or_else(current_budget);
        let Some(budget) = budget else {
            return Ok(());
        };
        let already = self
            .bytes_held
            .as_ref()
            .map_or(0, OwnedSemaphorePermit::num_permits);
        let more = u32::try_from(end - already).map_err(|_| ErrorCode::RateLimited)?;
        let permits = budget
            .try_acquire_many_owned(more)
            .map_err(|_| ErrorCode::RateLimited)?;
        match &mut self.bytes_held {
            Some(held) => held.merge(permits),
            None => self.bytes_held = Some(permits),
        }
        Ok(())
    }

    /// Place a chunk, zero-filling gaps. A rejected chunk invalidates all
    /// earlier bytes on this fid, even when they form a valid document.
    pub fn write(&mut self, offset: Offset, data: &[u8], limit: usize) -> Result<u32, ErrorCode> {
        if self.state == State::Failed {
            return Err(ErrorCode::BadRequest);
        }
        let result = checked_range(offset, data, limit).and_then(|range| {
            self.charge(range.end)?;
            Ok(put(&mut self.bytes, range, data))
        });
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
        self.bytes_held = None;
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
    let range = checked_range(offset, data, limit)?;
    Ok(put(buf, range, data))
}

fn checked_range(
    offset: Offset,
    data: &[u8],
    limit: usize,
) -> Result<std::ops::Range<usize>, ErrorCode> {
    u32::try_from(data.len()).map_err(|_| ErrorCode::BadRequest)?;
    let start = usize::try_from(offset).map_err(|_| ErrorCode::BadRequest)?;
    let end = start
        .checked_add(data.len())
        .filter(|&end| end <= limit)
        .ok_or(ErrorCode::BadRequest)?;
    Ok(start..end)
}

fn put(buf: &mut Vec<u8>, range: std::ops::Range<usize>, data: &[u8]) -> u32 {
    if buf.len() < range.end {
        buf.resize(range.end, 0);
    }
    buf[range].copy_from_slice(data);
    data.len() as u32
}
