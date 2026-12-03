//! Disposable view models. Paths name alan9 namespace evidence, never host files.

#[derive(Clone, Copy)]
pub(crate) struct Row {
    pub label: &'static str,
    pub detail: &'static str,
    pub source: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Focus {
    Root,
    Child,
}

impl Focus {
    pub const fn path(self) -> &'static str {
        match self {
            Self::Root => "/agent/root",
            Self::Child => "/agent/42",
        }
    }
}

pub(crate) struct Projection {
    pub attention: &'static [Row],
    pub inbox: &'static [Row],
    pub projects: &'static [Row],
    pub root_plan: Row,
    pub child_plan: Row,
    pub root_receipt: Row,
    pub evidence: Row,
    pub inspector: &'static [Row],
}

/// Preview only: no reader, credentials, runtime handle, or file writes.
pub(crate) const FIXTURE: Projection = Projection {
    attention: &[Row {
        label: "Sync-back review · Docs cleanup",
        detail: "Waiting for you. Inspect the diff and retained Action before deciding.",
        source: "/agent/42/requests/7",
    }],
    inbox: &[Row {
        label: "Morning digest · Documentation",
        detail: "A quiet summary from a persistent stream; no decision requested.",
        source: "inbox/* · owner-provided projection",
    }],
    projects: &[Row {
        label: "Documentation · example project",
        detail: "1 active · 1 idle · 1 unread · Governed · budget 12k / 30k tokens",
        source: "Project Ledger + /agent/root/machine/ui/budget",
    }],
    root_plan: Row {
        label: "Progress plan · Root",
        detail: "✓ Scope documentation   ·   → Review proposed edits   ·   ○ Close out",
        source: "/agent/root/machine/ui/plan",
    },
    child_plan: Row {
        label: "Progress plan · Docs cleanup",
        detail: "✓ Prepare isolated changes   ·   → Await sync-back review",
        source: "/agent/42/machine/ui/plan",
    },
    root_receipt: Row {
        label: "Root receipt · Docs cleanup",
        detail: "one_off · Tier-3 worktree · awaiting review · 2m 14s · 3.2k tokens",
        source: "/mnt/route/log · /proc/42",
    },
    evidence: Row {
        label: "Diff & Action review · docs/guide.md",
        detail: "− Run setup manually.\n+ Follow the documented setup steps.",
        source: "/agent/42/actions/3/output · illustrative retained Action",
    },
    inspector: &[
        Row {
            label: "AgentFS",
            detail: "Root Agent Process",
            source: "/agent/root",
        },
        Row {
            label: "Process tree",
            detail: "Root → Docs cleanup (42)",
            source: "/proc",
        },
        Row {
            label: "LLM roles & quota health",
            detail: "default · quota unknown",
            source: "/mnt/llm",
        },
        Row {
            label: "Mounts & grants",
            detail: "example-docs · read-only",
            source: "/mnt/grants",
        },
    ],
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_focus_has_its_own_plan_source() {
        assert!(FIXTURE.root_plan.source.starts_with(Focus::Root.path()));
        assert!(FIXTURE.child_plan.source.starts_with(Focus::Child.path()));
        assert!(FIXTURE.attention[0].source.starts_with(Focus::Child.path()));
    }
}
