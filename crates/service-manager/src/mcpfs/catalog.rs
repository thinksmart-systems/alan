//! One immutable view of one negotiated MCP connection. No process-wide cache.
use std::collections::BTreeMap;

use alan_agent_engine::runtime::mcp::{McpClient, McpRemoteToolDefinition as Tool, McpResource};
use anyhow::{Result, ensure};
use sha2::{Digest, Sha256};

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Catalog {
    pub tools: BTreeMap<String, Tool>,
    pub resources: BTreeMap<String, McpResource>,
}

impl Catalog {
    pub async fn discover(client: &McpClient) -> Result<Self> {
        let tools = if client.advertises_tools() {
            client.list_tools().await?
        } else {
            vec![]
        };
        Self::new(tools, client.list_resources().await?)
    }

    fn new(tools: Vec<Tool>, resources: Vec<McpResource>) -> Result<Self> {
        let mut catalog = Self::default();
        for tool in tools {
            let key = segment(&tool.name)?;
            ensure!(
                catalog.tools.insert(key, tool).is_none(),
                "ambiguous tool name"
            );
        }
        let mut seen = std::collections::BTreeSet::new();
        for resource in resources {
            ensure!(
                resource.uri.len() <= 4096
                    && !resource.uri.trim().is_empty()
                    && !resource.uri.chars().any(char::is_control)
                    && seen.insert(resource.uri.clone()),
                "invalid or ambiguous resource URI"
            );
            // The URI never becomes a path. Metadata gives the exact reverse
            // mapping and adding another display name never retargets a key.
            let key = format!(
                "{}@{}",
                segment(&resource.name)?,
                hex::encode(Sha256::digest(resource.uri.as_bytes()))
            );
            ensure!(
                catalog.resources.insert(key, resource).is_none(),
                "ambiguous resource name"
            );
        }
        Ok(catalog)
    }
}

pub(super) fn skill(resource: &McpResource) -> bool {
    resource.uri.starts_with("skill://") && resource.uri.ends_with("/SKILL.md")
}

fn segment(name: &str) -> Result<String> {
    ensure!(
        !name.trim().is_empty()
            && name.len() <= 1024
            && !name.chars().any(char::is_control)
            && !name.split(['/', '\\']).any(|s| matches!(s, "." | "..")),
        "invalid MCP name"
    );
    let mut out = String::new();
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.') {
            out.push(char::from(b));
        } else {
            out.push('~');
            out.push_str(&hex::encode([b]));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn tool(name: &str) -> Tool {
        Tool {
            name: name.into(),
            description: None,
            input_schema: serde_json::json!({"type":"object"}),
        }
    }
    fn resource(uri: &str) -> McpResource {
        McpResource {
            name: "docs".into(),
            description: None,
            uri: uri.into(),
            mime_type: None,
            size: None,
        }
    }

    #[test]
    fn stable_names_keep_distinct_tools_and_resource_uris_separate() {
        let a = resource("skill://demo/SKILL.md");
        let b = resource("data://docs");
        let catalog = Catalog::new(
            vec![tool("a/b"), tool("a~2fb"), tool("a.b"), tool("a_b")],
            vec![a.clone(), b.clone()],
        )
        .unwrap();
        assert_eq!(catalog.tools["a~2fb"].name, "a/b");
        assert_eq!(catalog.tools["a~7e2fb"].name, "a~2fb");
        assert_eq!(catalog.tools.len(), 4);
        assert_eq!(catalog.resources.len(), 2);
        let single = Catalog::new(vec![], vec![a.clone()]).unwrap();
        assert_eq!(
            catalog.resources[single.resources.keys().next().unwrap()],
            a
        );
        assert!(skill(&a));
        assert!(!skill(&b));
        assert!(Catalog::new(vec![], vec![a.clone(), a]).is_err());
    }
    #[test]
    fn no_ambiguous_or_traversing_names() {
        for name in [".", "..", "a/../b", "..\\escape", "new\nline", ""] {
            assert!(Catalog::new(vec![tool(name)], vec![]).is_err());
        }
        assert!(Catalog::new(vec![tool("a"), tool("a")], vec![]).is_err());
    }
}
