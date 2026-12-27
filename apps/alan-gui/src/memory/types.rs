//! Pure data types and `aP` worker messages for the `Memory` (`/mnt/mem`) Desktop Tile.

/// Canonical namespace mount path for Alan's Memory Store.
pub const MEMORY_MOUNT_PATH: &str = "/mnt/mem";

/// Fallback mount path on hosts that bind a single domain at `/memory`.
pub const MEMORY_FALLBACK_MOUNT_PATH: &str = "/memory";

/// One file projected from `/mnt/mem` (or `/memory`) over `aP`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryEntry {
    pub domain: String,
    pub relative_path: String,
    pub ap_path: String,
    pub bytes: u64,
    pub modified_at: Option<String>,
    pub revisions: usize,
}

impl MemoryEntry {
    pub fn key(&self) -> String {
        format!("{}:{}", self.domain, self.relative_path)
    }
}

/// One ranked search hit from `/mnt/mem/recall/<query>` (or pure-Rust BM25+CJK fallback).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MemorySearchHit {
    pub domain: String,
    pub relative_path: String,
    pub ap_path: String,
    pub score: f64,
    pub snippet: String,
    pub recency: f64,
}

/// Full document loaded over `aP` for inspection inside the `Memory` tile.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryDocument {
    pub domain: String,
    pub relative_path: String,
    pub ap_path: String,
    pub content: String,
    pub bytes: u64,
    pub revisions: usize,
    pub wiki_links: Vec<String>,
}

/// UI-thread state for the `Target::Memory` (`/mnt/mem`) Desktop Tile.
#[derive(Clone, Debug, PartialEq)]
pub struct MemoryState {
    pub bound_boot: Option<String>,
    pub mount_root: String,
    pub domain: String,
    pub query: String,
    pub domains: Vec<String>,
    pub entries: Vec<MemoryEntry>,
    pub hits: Vec<MemorySearchHit>,
    pub selected: Option<MemoryDocument>,
    pub loading: bool,
    pub doc_loading: bool,
    pub list_request_seq: u64,
    pub doc_request_seq: u64,
    pub error: Option<String>,
    pub doc_error: Option<String>,
}

impl Default for MemoryState {
    fn default() -> Self {
        Self {
            bound_boot: None,
            mount_root: MEMORY_MOUNT_PATH.to_string(),
            domain: "all".to_string(),
            query: String::new(),
            domains: vec![
                "default".to_string(),
                "personal".to_string(),
                "continuity".to_string(),
            ],
            entries: Vec::new(),
            hits: Vec::new(),
            selected: None,
            loading: false,
            doc_loading: false,
            list_request_seq: 0,
            doc_request_seq: 0,
            error: None,
            doc_error: None,
        }
    }
}

impl MemoryState {
    /// Available domain filter options (`all` + standard domains + discovered/project domains).
    pub fn domain_options(&self, focused_project_domain: Option<&str>) -> Vec<String> {
        let mut out = vec![
            "all".to_string(),
            "default".to_string(),
            "personal".to_string(),
            "continuity".to_string(),
        ];
        if let Some(proj) = focused_project_domain
            && !proj.is_empty()
            && !out.iter().any(|d| d == proj)
        {
            out.push(proj.to_string());
        }
        for d in &self.domains {
            if !d.is_empty() && !out.iter().any(|existing| existing == d) {
                out.push(d.clone());
            }
        }
        if !self.domain.is_empty() && !out.iter().any(|existing| existing == &self.domain) {
            out.push(self.domain.clone());
        }
        out
    }

    /// Entries filtered by the currently selected domain.
    pub fn visible_entries(&self) -> Vec<MemoryEntry> {
        if self.domain == "all" {
            self.entries.clone()
        } else {
            self.entries
                .iter()
                .filter(|e| e.domain == self.domain)
                .cloned()
                .collect()
        }
    }

    /// Search hits filtered by the currently selected domain.
    pub fn visible_hits(&self) -> Vec<MemorySearchHit> {
        if self.domain == "all" {
            self.hits.clone()
        } else {
            self.hits
                .iter()
                .filter(|h| h.domain == self.domain)
                .cloned()
                .collect()
        }
    }
}

/// Worker command for `/mnt/mem` `aP` operations.
#[derive(Clone, Debug)]
pub struct MemoryIntent {
    pub key: String,
    pub op: MemoryOp,
}

#[derive(Clone, Debug)]
pub enum MemoryOp {
    Refresh {
        request_seq: u64,
        domain: String,
        mount_domain: String,
        query: String,
    },
    ReadDocument {
        request_seq: u64,
        domain: String,
        relative_path: String,
        ap_path: Option<String>,
    },
}

/// Worker update applied on the UI thread.
#[derive(Clone, Debug)]
pub enum MemoryUpdate {
    Loaded {
        key: String,
        request_seq: u64,
        mount_root: String,
        domain: String,
        query: String,
        domains: Vec<String>,
        entries: Vec<MemoryEntry>,
        hits: Vec<MemorySearchHit>,
    },
    LoadFailed {
        key: String,
        request_seq: u64,
        message: String,
    },
    DocumentLoaded {
        key: String,
        request_seq: u64,
        document: MemoryDocument,
    },
    DocumentFailed {
        key: String,
        request_seq: u64,
        message: String,
    },
}
