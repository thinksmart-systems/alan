//! Atomic pre-I/O cumulative byte budget shared across concurrent `NamespaceFs` reads.

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use alan_agent_engine::tools::alan_ap::{ErrorCode, FileKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NamespaceReadSliceError {
    Protocol(ErrorCode),
    SpecialFile(FileKind),
    TooLarge { limit: usize },
    BudgetExceeded { limit: usize },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NamespaceReadBudgetExceeded {
    pub limit: usize,
}

impl std::fmt::Display for NamespaceReadBudgetExceeded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "cumulative read limit ({} bytes) exceeded", self.limit)
    }
}

impl std::error::Error for NamespaceReadBudgetExceeded {}

/// Shared cumulative byte budget enforcing atomic pre-I/O reservation across concurrent reads.
#[derive(Clone, Debug)]
pub(crate) struct NamespaceReadBudget {
    used_and_reserved: Arc<AtomicUsize>,
    committed: Arc<AtomicUsize>,
    limit: usize,
}

impl NamespaceReadBudget {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            used_and_reserved: Arc::new(AtomicUsize::new(0)),
            committed: Arc::new(AtomicUsize::new(0)),
            limit,
        }
    }

    pub(crate) fn limit(&self) -> usize {
        self.limit
    }

    pub(crate) fn bytes_read(&self) -> usize {
        self.committed.load(Ordering::SeqCst)
    }

    /// Atomically reserve and commit `amount` bytes against the cumulative read budget.
    ///
    /// Returns `false` without mutating the budget when `amount` would exceed `self.limit`.
    pub(crate) fn charge(&self, amount: usize) -> bool {
        let Ok(_) = self
            .used_and_reserved
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |cur| {
                cur.checked_add(amount).filter(|&next| next <= self.limit)
            })
        else {
            return false;
        };
        self.committed.fetch_add(amount, Ordering::SeqCst);
        true
    }

    pub(super) fn reserve_exact(&self, amount: usize) -> Option<ReadBudgetReservation> {
        self.used_and_reserved
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |cur| {
                cur.checked_add(amount).filter(|&next| next <= self.limit)
            })
            .ok()?;
        Some(ReadBudgetReservation {
            budget: self.clone(),
            reserved_unused: amount,
        })
    }

    fn reserve_up_to(&self, want: usize) -> usize {
        let mut granted = 0usize;
        let _ = self
            .used_and_reserved
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |cur| {
                let remaining = self.limit.saturating_sub(cur);
                let grant = want.min(remaining);
                granted = grant;
                Some(cur.saturating_add(grant))
            });
        granted
    }
}

pub(super) struct ReadBudgetReservation {
    budget: NamespaceReadBudget,
    reserved_unused: usize,
}

impl ReadBudgetReservation {
    pub(super) fn limit(&self) -> usize {
        self.budget.limit
    }

    pub(super) fn remaining_reserved(&self) -> usize {
        self.reserved_unused
    }

    pub(super) fn try_reserve_more(&mut self, want: usize) -> usize {
        let grant = self.budget.reserve_up_to(want);
        self.reserved_unused = self.reserved_unused.saturating_add(grant);
        grant
    }

    pub(super) fn commit_chunk(&mut self, actual: usize) {
        let from_reserved = actual.min(self.reserved_unused);
        self.reserved_unused -= from_reserved;
        let extra = actual - from_reserved;
        if extra > 0 {
            self.budget
                .used_and_reserved
                .fetch_add(extra, Ordering::SeqCst);
        }
        self.budget.committed.fetch_add(actual, Ordering::SeqCst);
    }
}

impl Drop for ReadBudgetReservation {
    fn drop(&mut self) {
        if self.reserved_unused > 0 {
            self.budget
                .used_and_reserved
                .fetch_sub(self.reserved_unused, Ordering::SeqCst);
        }
    }
}
