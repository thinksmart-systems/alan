//! Byte-offset streams (§5.3). Full histories back lossless files. Producers
//! of transient event feeds choose a bounded window and report expired offsets.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use tokio::sync::watch;

use crate::{ErrorCode, Offset};

/// A shared byte stream with independent readers and full replay from zero.
#[derive(Clone, Default)]
pub struct Stream {
    inner: Arc<Inner>,
}

/// An event feed with a fixed byte budget and absolute, never rebased offsets.
#[derive(Clone)]
pub struct BoundedStream {
    inner: Arc<Inner>,
    limit: usize,
}

struct Inner {
    history: Mutex<History>,
    changed: watch::Sender<()>,
}

#[derive(Default)]
struct History {
    bytes: VecDeque<u8>,
    end: Offset,
    finished: bool,
}

impl History {
    fn first(&self) -> Offset {
        self.end - self.bytes.len() as u64
    }

    fn copy(&self, offset: Offset, count: u32) -> Vec<u8> {
        if count == 0 || offset >= self.end {
            return Vec::new();
        }
        let start = (offset - self.first()) as usize;
        let end = start.saturating_add(count as usize).min(self.bytes.len());
        self.bytes.range(start..end).copied().collect()
    }
}

impl Default for Inner {
    fn default() -> Self {
        Self {
            history: Mutex::default(),
            changed: watch::channel(()).0,
        }
    }
}

impl Inner {
    fn history(&self) -> std::sync::MutexGuard<'_, History> {
        self.history.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn append(&self, bytes: &[u8], limit: usize) {
        let mut history = self.history();
        if history.finished || bytes.is_empty() {
            return;
        }
        history.end += bytes.len() as u64;
        let tail = &bytes[bytes.len().saturating_sub(limit)..];
        let evict = history.bytes.len().saturating_sub(limit - tail.len());
        history.bytes.drain(..evict);
        history.bytes.extend(tail);
        drop(history);
        self.changed.send_replace(());
    }

    fn finish(&self) {
        self.history().finished = true;
        self.changed.send_replace(());
    }

    // Subscribe before inspecting history so publication and completion cannot
    // slip between the length check and the wait. Copy only under this lock.
    async fn read<T>(&self, offset: Offset, count: u32, copy: impl FnOnce(&History) -> T) -> T {
        let mut changed = self.changed.subscribe();
        loop {
            {
                let history = self.history();
                if count == 0 || offset < history.end || history.finished {
                    return copy(&history);
                }
            }
            // This reader keeps the sender alive. Only the producer can finish it.
            let _ = changed.changed().await;
        }
    }
}

impl Stream {
    /// Start a stream that retains every byte.
    pub fn new() -> Self {
        Self::default()
    }

    /// Append and wake readers. A finished stream cannot be reopened.
    pub fn append_sync(&self, bytes: &[u8]) {
        self.inner.append(bytes, usize::MAX);
    }

    /// Append and wake readers without suspending.
    pub async fn append(&self, bytes: &[u8]) {
        self.append_sync(bytes);
    }

    /// Seal the current end. Readers drain retained bytes before seeing EOF.
    pub fn finish(&self) {
        self.inner.finish();
    }

    /// Current byte length.
    pub fn len_sync(&self) -> u64 {
        self.inner.history().end
    }

    /// Current byte length without suspending.
    pub async fn len(&self) -> u64 {
        self.len_sync()
    }

    /// Whether no bytes have been appended.
    pub fn is_empty_sync(&self) -> bool {
        self.len_sync() == 0
    }

    /// Whether no bytes have been appended.
    pub async fn is_empty(&self) -> bool {
        self.is_empty_sync()
    }

    /// Wait for bytes at the requested offset or producer completion.
    pub async fn read(&self, offset: Offset, count: u32) -> Vec<u8> {
        self.inner
            .read(offset, count, |history| history.copy(offset, count))
            .await
    }
}

impl BoundedStream {
    /// Retain at most the last `limit` bytes, including for a single oversized append.
    pub fn new(limit: usize) -> Self {
        Self {
            inner: Arc::default(),
            limit,
        }
    }

    /// Append bytes and advance the absolute end.
    pub fn append_sync(&self, bytes: &[u8]) {
        self.inner.append(bytes, self.limit);
    }

    /// Absolute byte offset of the next append.
    pub fn len_sync(&self) -> Offset {
        self.inner.history().end
    }

    /// Wake pending readers and seal the stream.
    pub fn finish(&self) {
        self.inner.finish();
    }

    /// Read retained bytes or report a gap. A zero-length read never waits.
    pub async fn read(&self, offset: Offset, count: u32) -> Result<Vec<u8>, ErrorCode> {
        self.inner
            .read(offset, count, |history| {
                if count > 0 && offset < history.first() {
                    return Err(ErrorCode::OffsetExpired);
                }
                Ok(history.copy(offset, count))
            })
            .await
    }
}
