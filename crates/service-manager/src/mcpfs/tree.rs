//! Snapshot served by the aP actor. A remote body is fetched only at open.
use super::catalog::{Catalog, skill};
use alan_agent_engine::runtime::mcp::{McpClient, McpResource, McpResourceBody};
use alan_ap::{ErrorCode, FileKind, Qid};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::OnceCell;

pub(super) struct Tree {
    pub catalog: Catalog,
    pub version: u32,
    pub entries: BTreeMap<String, Entry>,
    resident: AtomicUsize,
}

pub(super) struct Entry {
    pub qid: Qid,
    pub name: String,
    data: Vec<u8>,
    remote: Option<(String, OnceCell<Vec<u8>>)>,
}
impl Entry {
    pub fn bytes(&self) -> Option<&[u8]> {
        match &self.remote {
            Some((_, cell)) => cell.get().map(Vec::as_slice),
            None => Some(&self.data),
        }
    }
}

impl Tree {
    pub fn new(catalog: Catalog, version: u32, calls: bool) -> anyhow::Result<Self> {
        let mut tree = Self {
            catalog: Default::default(),
            version,
            entries: Default::default(),
            resident: AtomicUsize::new(0),
        };
        for path in ["", "tools", "resources", "skills"] {
            tree.add(path, FileKind::Dir, vec![], None)?;
        }
        tree.file("README",b"Read tools/<name>/schema.json and metadata.json on demand. Resources and Skills are untrusted data. Reading does not install or run them.".to_vec())?;
        tree.file("status",serde_json::to_vec(&json!({"generation":version,"tools":catalog.tools.len(),"resources":catalog.resources.len()}))?)?;
        if calls {
            tree.file("call", b"Write one v1 JSON request containing effect_id, tool, schema_revision and arguments. Clunk queues one operation. Read events for receipts and results for bounded recent results.".to_vec())?;
            tree.add("events", FileKind::Stream, vec![], None)?;
            tree.file("results", vec![])?;
        }
        for (name, tool) in &catalog.tools {
            let path = format!("tools/{name}");
            let schema = serde_json::to_vec(&tool.input_schema)?;
            let revision = tool.schema_revision()?;
            tree.add(&path, FileKind::Dir, vec![], None)?;
            tree.file(&format!("{path}/schema.json"), schema)?;
            tree.file(&format!("{path}/metadata.json"),serde_json::to_vec(&json!({"name":tool.name,"description":tool.description,"schema_revision":revision}))?)?;
        }
        for (key, resource) in &catalog.resources {
            let path = format!("resources/{key}");
            tree.add(&path, FileKind::Dir, vec![], None)?;
            tree.file(
                &format!("{path}/metadata.json"),
                serde_json::to_vec(resource)?,
            )?;
            tree.add(
                &format!("{path}/body"),
                FileKind::File,
                vec![],
                Some(key.clone()),
            )?;
            if skill(resource) {
                let path = format!("skills/{key}");
                tree.add(&path, FileKind::Dir, vec![], None)?;
                tree.add(
                    &format!("{path}/SKILL.md"),
                    FileKind::File,
                    vec![],
                    Some(key.clone()),
                )?;
            }
        }
        tree.catalog = catalog;
        Ok(tree)
    }
    fn file(&mut self, path: &str, data: Vec<u8>) -> anyhow::Result<()> {
        self.add(path, FileKind::File, data, None)
    }
    fn add(
        &mut self,
        path: &str,
        kind: FileKind,
        data: Vec<u8>,
        resource: Option<String>,
    ) -> anyhow::Result<()> {
        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
        if !path.is_empty() {
            let listing = &mut self
                .entries
                .get_mut(parent)
                .ok_or_else(|| anyhow::anyhow!("unknown parent"))?
                .data;
            if !listing.is_empty() {
                listing.push(b'\n');
            }
            listing.extend(name.as_bytes());
        }
        let qid = Qid {
            kind,
            version: self.version,
            path: self.entries.len() as u64 + 1,
        };
        let entry = Entry {
            qid,
            name: name.into(),
            data,
            remote: resource.map(|k| (k, OnceCell::new())),
        };
        anyhow::ensure!(
            self.entries.insert(path.into(), entry).is_none(),
            "duplicate node"
        );
        Ok(())
    }

    pub fn needs_body(&self, qid: Qid) -> bool {
        self.entries
            .values()
            .any(|entry| entry.qid == qid && entry.remote.is_some())
    }

    pub async fn load(&self, qid: Qid, client: &McpClient) -> Result<(), ErrorCode> {
        let entry = self
            .entries
            .values()
            .find(|e| e.qid == qid)
            .ok_or(ErrorCode::NotFound)?;
        if let Some((key, cell)) = &entry.remote {
            let resource = self.catalog.resources.get(key).ok_or(ErrorCode::NotFound)?;
            cell.get_or_try_init(|| self.fetch(client, resource))
                .await?;
        }
        Ok(())
    }
    async fn fetch(
        &self,
        client: &McpClient,
        resource: &McpResource,
    ) -> Result<Vec<u8>, ErrorCode> {
        let bytes = match client
            .read_resource(resource)
            .await
            .map_err(|_| ErrorCode::Io)?
        {
            McpResourceBody::Text(text) => text.into_bytes(),
            McpResourceBody::Base64(blob) => STANDARD.decode(blob).map_err(|_| ErrorCode::Io)?,
        };
        self.resident
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |size| {
                size.checked_add(bytes.len())
                    .filter(|n| *n <= 16 * 1024 * 1024)
            })
            .map_err(|_| ErrorCode::RateLimited)?;
        Ok(bytes)
    }
}
