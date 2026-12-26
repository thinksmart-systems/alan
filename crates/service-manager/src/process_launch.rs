use std::{any::Any, collections::BTreeMap, sync::Arc};

use alan_agent_engine::tools::{Tool, ToolSecretResolver};
use alan_agent_engine::{ProcessDescriptor, ProcessPackageReference};
use alan_ap::InProcessTransport;
use alan_kernel::{Credentials, LiveNamespace, Namespace};
use anyhow::Result;

/// Service-owned Process assembly inputs. Agent Execution Engine never receives
/// namespace, credential, descriptor-number, or retained authority ownership.
#[derive(Clone)]
pub struct ProcessLaunchContext {
    pub namespace: Namespace,
    /// Host floor for command execution, inherited by children.
    pub isolation: Option<alan_agent_engine::ExecutionIsolation>,
    pub descriptors: BTreeMap<String, ProcessDescriptor>,
    pub package_references: Vec<ProcessPackageReference>,
    pub packaged_tools: Vec<Arc<dyn Tool>>,
    pub(crate) mcp_mounts: BTreeMap<String, crate::mcpfs::binding::Bridge>,
    pub(crate) packaged_tool_manifests: Vec<(String, Vec<u8>)>,
    /// Read-only `/man/<pkg>` manual mounts re-applied whenever an Agent namespace is rebuilt.
    pub(crate) package_manual_mounts: Vec<(String, InProcessTransport)>,
    pub(crate) package_script_projections: Vec<crate::PackageScriptProjection>,
    pub(crate) tool_secret_resolver: Option<Arc<dyn ToolSecretResolver>>,
    pub credentials: Credentials,
    pub cwd: String,
    live_namespace: Option<LiveNamespace>,
    retained_authorities: Vec<Arc<dyn Any + Send + Sync>>,
}

impl std::fmt::Debug for ProcessLaunchContext {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ProcessLaunchContext")
            .field("namespace", &self.namespace.describe())
            .field("descriptors", &self.descriptors)
            .field("package_references", &self.package_references)
            .field("packaged_tools_count", &self.packaged_tools.len())
            .field("credentials", &self.credentials)
            .field("cwd", &self.cwd)
            .field("live_namespace", &self.live_namespace.is_some())
            .field("retained_authorities", &self.retained_authorities.len())
            .finish()
    }
}

impl ProcessLaunchContext {
    pub fn new(
        namespace: Namespace,
        credentials: Credentials,
        cwd: impl Into<String>,
    ) -> Result<Self> {
        Ok(Self {
            namespace,
            isolation: None,
            descriptors: BTreeMap::new(),
            package_references: Vec::new(),
            packaged_tools: Vec::new(),
            mcp_mounts: Default::default(),
            packaged_tool_manifests: Vec::new(),
            package_manual_mounts: Vec::new(),
            package_script_projections: Vec::new(),
            tool_secret_resolver: None,
            credentials,
            cwd: normalize_namespace_path(&cwd.into())?,
            live_namespace: None,
            retained_authorities: Vec::new(),
        })
    }

    pub fn root() -> Self {
        Self {
            namespace: Namespace::new(),
            isolation: None,
            descriptors: BTreeMap::new(),
            package_references: Vec::new(),
            packaged_tools: Vec::new(),
            mcp_mounts: Default::default(),
            packaged_tool_manifests: Vec::new(),
            package_manual_mounts: Vec::new(),
            package_script_projections: Vec::new(),
            tool_secret_resolver: None,
            credentials: Credentials::user("root-agent"),
            cwd: "/".to_string(),
            live_namespace: None,
            retained_authorities: Vec::new(),
        }
    }

    pub fn with_descriptor(
        mut self,
        name: impl Into<String>,
        descriptor: ProcessDescriptor,
    ) -> Self {
        self.descriptors.insert(name.into(), descriptor);
        self
    }

    pub fn descriptor(&self, name: &str) -> Option<&ProcessDescriptor> {
        self.descriptors.get(name)
    }

    pub fn add_package_reference(&mut self, reference: ProcessPackageReference) {
        self.package_references.push(reference);
    }

    pub fn add_packaged_tool(&mut self, tool: Arc<dyn Tool>) {
        self.packaged_tools.push(tool);
    }

    pub(crate) fn add_packaged_tool_manifest(&mut self, name: String, manifest_bytes: Vec<u8>) {
        self.packaged_tool_manifests.push((name, manifest_bytes));
    }

    /// Records a read-only `/man/<pkg>` manual mount so namespace reconstruction preserves it.
    pub(crate) fn add_package_manual_mount(&mut self, path: String, handle: InProcessTransport) {
        self.package_manual_mounts
            .retain(|(existing, _)| existing != &path);
        self.package_manual_mounts.push((path, handle));
    }

    pub(crate) fn add_package_script_projections(
        &mut self,
        projections: Vec<crate::PackageScriptProjection>,
    ) {
        for projection in projections {
            if !self
                .package_script_projections
                .iter()
                .any(|existing| existing.namespace_path == projection.namespace_path)
            {
                self.package_script_projections.push(projection);
            }
        }
    }

    pub fn set_tool_secret_resolver(&mut self, resolver: Arc<dyn ToolSecretResolver>) {
        self.tool_secret_resolver = Some(resolver);
    }

    pub fn retain_authority<T>(&mut self, authority: Arc<T>)
    where
        T: Any + Send + Sync,
    {
        self.retained_authorities.push(authority);
    }

    pub fn child(&self) -> Self {
        self.rebound(self.namespace_snapshot(), self.credentials.clone())
    }

    pub fn namespace_snapshot(&self) -> Namespace {
        self.live_namespace
            .as_ref()
            .map(LiveNamespace::snapshot)
            .unwrap_or_else(|| self.namespace.child())
    }

    pub fn rebound(&self, namespace: Namespace, credentials: Credentials) -> Self {
        Self {
            namespace,
            credentials,
            live_namespace: None,
            ..self.clone()
        }
    }

    pub fn rebound_live(&self, namespace: LiveNamespace, credentials: Credentials) -> Self {
        Self {
            namespace: namespace.snapshot(),
            credentials,
            live_namespace: Some(namespace),
            ..self.clone()
        }
    }
}

fn normalize_namespace_path(path: &str) -> Result<String> {
    let components = path
        .strip_prefix('/')
        .ok_or_else(|| anyhow::anyhow!("Alan OS path must be absolute: {path}"))?
        .split('/')
        .filter(|component| !component.is_empty())
        .map(|component| {
            anyhow::ensure!(
                component != "." && component != "..",
                "invalid Alan OS path: {path}"
            );
            Ok(component)
        })
        .collect::<Result<Vec<_>>>()?;
    if components.is_empty() {
        Ok("/".to_string())
    } else {
        Ok(format!("/{}", components.join("/")))
    }
}
