//! The per-process namespace engine: a mount table assembled by mount/bind/
//! union over file servers, resolved by longest-prefix walk.
//!
//! The namespace is the **sole capability boundary** (ADR-0024 D6): a resource
//! is reachable iff it is present in this namespace. There is no global ambient
//! addressing — an unmounted path simply does not resolve. Access rights
//! separate awareness ([`Access::ReadOnly`]: walk/read/watch) from authority
//! ([`Access::ReadWrite`]: mutation); a read-only mount cannot be escalated to
//! write from within the namespace (§2.5a).
//!
//! A child namespace is constructed from its spawner's ([`Namespace::child`])
//! and may only *restrict* its own view; changes never affect another
//! namespace. Mount state is ephemeral kernel runtime state (D7).

use std::sync::Arc;

use alan_ap::{ErrorCode, InProcessTransport, OpenMode, Request, Response};

use crate::lease::ExclusiveLeaseTable;

/// Whether a mount grants only awareness or also authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Awareness: walk, read, and watch — but no mutation.
    ReadOnly,
    /// Authority: read and mutate.
    ReadWrite,
}

impl Access {
    /// Whether this access permits opening with `mode`. A read-only mount denies
    /// any write intent, so it can never be escalated to write.
    pub fn allows(self, mode: OpenMode) -> bool {
        match (self, mode) {
            (Access::ReadWrite, _) => true,
            (Access::ReadOnly, OpenMode::Read) => true,
            (
                Access::ReadOnly,
                OpenMode::Write | OpenMode::WriteExclusive | OpenMode::ReadWrite,
            ) => false,
        }
    }
}

/// A successful path resolution: the path components to walk within the backing
/// tree and the access the mount grants. The backing transport is intentionally
/// **private** — callers operate through [`Resolved::call`], which enforces the
/// mount's access, so the boundary cannot be bypassed by reaching the raw tree.
#[derive(Clone)]
pub struct Resolved {
    tree: InProcessTransport,
    canonical_prefix: Vec<String>,
    pub rel: Vec<String>,
    pub access: Access,
}

impl Resolved {
    /// Compare a mounted endpoint with an independently held handle.
    /// The caller cannot obtain the underlying transport or raise access.
    pub fn is_backed_by(&self, expected: &InProcessTransport) -> bool {
        self.tree.same_server(expected)
    }

    /// Canonical absolute path of this resolved target in the shared kernel
    /// lease domain, preserving the underlying mount identity across `bind` /
    /// `project_mounts` aliases and normalizing empty/`.`/`..` segments.
    pub(crate) fn canonical_target_path(&self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        for segment in self
            .canonical_prefix
            .iter()
            .chain(self.rel.iter())
            .flat_map(|segment| segment.split('/'))
        {
            match segment {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                other => parts.push(other),
            }
        }
        if parts.is_empty() {
            "/".to_string()
        } else {
            format!("/{}", parts.join("/"))
        }
    }

    /// Derive the resolved target for a direct child created beneath this
    /// directory entry so subsequent `open` calls target the child's canonical
    /// path rather than the parent directory.
    pub(crate) fn with_child(&self, name: &str) -> Self {
        let mut child = self.clone();
        child.rel.extend(split_path(name));
        child
    }

    /// Carry one operation to the resolved tree, enforcing the mount's access
    /// rights: a read-only mount rejects any mutating request (open-for-write,
    /// write, create, remove) with [`ErrorCode::NoAccess`], so awareness never
    /// implies authority (D6). Read/walk/stat/clunk and read-opens pass through.
    /// This is the only way to reach the backing tree, so the access boundary is
    /// enforced, not advisory.
    pub async fn call(&self, request: Request) -> Result<Response, ErrorCode> {
        if self.access == Access::ReadOnly && is_mutating(&request) {
            return Err(ErrorCode::NoAccess);
        }
        let response = self.tree.call(request).await?;
        // `stat.writable` reports mount-granted authority: a read-only mount masks
        // it to false even if the backing node is writable, so a caller never sees
        // a capability this mount would reject.
        if self.access == Access::ReadOnly
            && let Response::Stat { mut stat } = response
        {
            stat.writable = false;
            return Ok(Response::Stat { stat });
        }
        Ok(response)
    }
}

/// Whether a request would mutate the tree (and so requires write authority).
fn is_mutating(request: &Request) -> bool {
    matches!(
        request,
        Request::Write { .. }
            | Request::Create { .. }
            | Request::Remove { .. }
            | Request::Open {
                mode: OpenMode::Write | OpenMode::WriteExclusive | OpenMode::ReadWrite,
                ..
            }
    )
}

/// A resolution failure. The kernel keeps a single, namespace-scoped failure
/// reason: the path is not present in this namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unreachable;

#[derive(Clone)]
struct Mount {
    /// Absolute path components this tree is mounted at (`/mnt/llm` → `["mnt",
    /// "llm"]`; `/` → `[]`).
    prefix: Vec<String>,
    /// Canonical mount prefix shared across `bind`, `project_mounts`, and
    /// stacked interposing mounts so exclusive leases share one lock domain.
    canonical_prefix: Vec<String>,
    tree: InProcessTransport,
    access: Access,
}

/// A per-process namespace: an ordered mount table resolved by longest-prefix.
#[derive(Clone)]
pub struct Namespace {
    mounts: Vec<Mount>,
    leases: Arc<ExclusiveLeaseTable>,
}

impl Default for Namespace {
    fn default() -> Self {
        Self::new()
    }
}

impl Namespace {
    pub fn new() -> Self {
        Self {
            mounts: Vec::new(),
            leases: ExclusiveLeaseTable::new(),
        }
    }

    pub(crate) fn leases(&self) -> Arc<ExclusiveLeaseTable> {
        Arc::clone(&self.leases)
    }

    /// Mount `tree` at absolute path `at` with the given access. A later mount at
    /// the same prefix shadows an earlier one (last wins), which is how a
    /// namespace is re-assembled.
    #[tracing::instrument(level = "debug", skip(self, tree))]
    pub fn mount(&mut self, at: &str, tree: InProcessTransport, access: Access) {
        let prefix = split_path(at);
        debug_assert!(
            prefix.iter().all(|c| !c.is_empty() && !c.contains('/')),
            "split_path must yield non-empty, slash-free components"
        );
        let canonical_prefix = self
            .mounts
            .iter()
            .rev()
            .find(|mount| mount.prefix == prefix)
            .map(|mount| mount.canonical_prefix.clone())
            .unwrap_or_else(|| prefix.clone());
        self.mounts.push(Mount {
            prefix,
            canonical_prefix,
            tree,
            access,
        });
    }

    /// Bind the tree(s) mounted at `existing` under the new path `new` (an
    /// alias). This is how a union root such as `/bin` is assembled from posted
    /// handles like `/srv/bin` and `/srv/agent-bin`. v1 aliases whole mount
    /// points (the bound prefix must name a mount), preserving each tree's
    /// access.
    #[tracing::instrument(level = "debug", skip(self))]
    pub fn bind(&mut self, new: &str, existing: &str) {
        let existing_prefix = split_path(existing);
        let new_prefix = split_path(new);
        let aliases: Vec<Mount> = self
            .mounts
            .iter()
            .filter(|m| m.prefix == existing_prefix)
            .map(|m| Mount {
                prefix: new_prefix.clone(),
                canonical_prefix: m.canonical_prefix.clone(),
                tree: m.tree.clone(),
                access: m.access,
            })
            .collect();
        self.mounts.extend(aliases);
    }

    /// Remove every mount at exactly `at`. Restricting one's own view never
    /// affects another namespace.
    #[tracing::instrument(level = "debug", skip(self))]
    pub fn unmount(&mut self, at: &str) {
        let prefix = split_path(at);
        self.mounts.retain(|m| m.prefix != prefix);
    }

    /// Every tree mounted at exactly `path`, in mount order. A union directory
    /// has more than one; a lister merges their entries while the contributors
    /// stay independent (§ "A standard root is assembled").
    pub fn union_at(&self, path: &str) -> Vec<Resolved> {
        let prefix = split_path(path);
        self.mounts
            .iter()
            .filter(|m| m.prefix == prefix)
            .map(|m| Resolved {
                tree: m.tree.clone(),
                canonical_prefix: m.canonical_prefix.clone(),
                rel: Vec::new(),
                access: m.access,
            })
            .collect()
    }

    /// Construct a child namespace from this one. The child inherits the current
    /// mounts and may only restrict its own view thereafter.
    pub fn child(&self) -> Namespace {
        let mounts = self
            .mounts
            .iter()
            .map(|m| Mount {
                prefix: m.prefix.clone(),
                canonical_prefix: m.canonical_prefix.clone(),
                tree: m.tree.clone(),
                access: m.access,
            })
            .collect();
        Namespace {
            mounts,
            leases: Arc::clone(&self.leases),
        }
    }

    /// Build a capability-preserving namespace from explicit mount projections.
    ///
    /// Each declaration is `(target, source, access)`. `source` must name a
    /// mount already held by this namespace. Descendant overmounts are carried
    /// with the same path substitution so a bounded tree such as `/bin` keeps
    /// its installed executables, while requested read-only access narrows the
    /// whole projected tree. Repeating a source at the same target replaces
    /// its previous projection in declaration order. Union members stay distinct.
    #[tracing::instrument(level = "debug", skip(self, declarations))]
    pub fn project_mounts<'a>(
        &self,
        declarations: impl IntoIterator<Item = (&'a str, &'a str, Access)>,
    ) -> Result<Namespace, Unreachable> {
        let mut projected: Vec<(usize, Mount)> = Vec::new();
        for (target, source, requested_access) in declarations {
            let source_prefix = split_path(source);
            let target_prefix = split_path(target);
            let source_mount = self
                .mounts
                .iter()
                .rev()
                .find(|mount| mount.prefix == source_prefix)
                .ok_or(Unreachable)?;
            if !satisfies_access(source_mount.access, requested_access) {
                return Err(Unreachable);
            }

            for (index, mount) in self
                .mounts
                .iter()
                .enumerate()
                .filter(|(_, mount)| is_prefix(&source_prefix, &mount.prefix))
            {
                let mut prefix = target_prefix.clone();
                prefix.extend_from_slice(&mount.prefix[source_prefix.len()..]);
                let projected_access = match requested_access {
                    Access::ReadOnly => Access::ReadOnly,
                    Access::ReadWrite => mount.access,
                };
                debug_assert!(
                    satisfies_access(mount.access, projected_access),
                    "project_mounts must never escalate mount access"
                );
                // An ancestor such as /mnt may already have carried this service.
                projected.retain(|(source, prior)| *source != index || prior.prefix != prefix);
                projected.push((
                    index,
                    Mount {
                        prefix,
                        canonical_prefix: mount.canonical_prefix.clone(),
                        tree: mount.tree.clone(),
                        access: projected_access,
                    },
                ));
            }
        }
        Ok(Namespace {
            mounts: projected.into_iter().map(|(_, mount)| mount).collect(),
            leases: Arc::clone(&self.leases),
        })
    }

    pub(crate) fn child_with_path_substitution(&self, token: &str, replacement: &str) -> Namespace {
        let mounts = self
            .mounts
            .iter()
            .map(|m| Mount {
                prefix: m
                    .prefix
                    .iter()
                    .map(|component| component.replace(token, replacement))
                    .collect(),
                canonical_prefix: m
                    .canonical_prefix
                    .iter()
                    .map(|component| component.replace(token, replacement))
                    .collect(),
                tree: m.tree.clone(),
                access: m.access,
            })
            .collect();
        Namespace {
            mounts,
            leases: Arc::clone(&self.leases),
        }
    }

    /// Resolve an absolute path to its backing tree and the components to walk
    /// within it. The mount with the longest matching prefix wins; among equal
    /// prefixes, the most recent mount wins. An unmounted path is [`Unreachable`].
    #[tracing::instrument(level = "debug", skip(self))]
    pub fn resolve(&self, path: &str) -> Result<Resolved, Unreachable> {
        let components = split_path(path);
        let mut best: Option<&Mount> = None;
        for mount in &self.mounts {
            if is_prefix(&mount.prefix, &components) {
                let better = match best {
                    Some(b) => mount.prefix.len() >= b.prefix.len(),
                    None => true,
                };
                if better {
                    best = Some(mount);
                }
            }
        }
        let mount = best.ok_or(Unreachable)?;
        debug_assert!(
            is_prefix(&mount.prefix, &components),
            "selected mount prefix must match target components"
        );
        let rel = components[mount.prefix.len()..].to_vec();
        debug_assert_eq!(mount.prefix.len() + rel.len(), components.len());
        Ok(Resolved {
            tree: mount.tree.clone(),
            canonical_prefix: mount.canonical_prefix.clone(),
            rel,
            access: mount.access,
        })
    }

    /// A human/inspectable summary of this namespace's mounts as
    /// `(absolute path, access)` pairs, in mount order. Used to render
    /// `/proc/<pid>/namespace` so a process's capability set is visible there.
    pub fn describe(&self) -> Vec<(String, Access)> {
        self.mounts
            .iter()
            .map(|m| (mount_path(&m.prefix), m.access))
            .collect()
    }

    #[tracing::instrument(level = "debug", skip_all, fields(requested_mounts = requested.len()))]
    pub(crate) fn restrict_to_mounts(&self, requested: &[(String, Access)]) -> Option<Namespace> {
        let mut explicit_access = vec![None; self.mounts.len()];
        for (requested_path, requested_access) in requested {
            let requested_prefix = split_path(requested_path);
            let (index, _) = self.mounts.iter().enumerate().find(|(index, mount)| {
                explicit_access[*index].is_none()
                    && mount.prefix == requested_prefix
                    && satisfies_access(mount.access, *requested_access)
            })?;
            explicit_access[index] = Some(*requested_access);
        }

        if has_unsafe_omitted_descendant(&self.mounts, &explicit_access) {
            return None;
        }

        let mut mounts = Vec::new();
        for (index, mount) in self.mounts.iter().enumerate() {
            let Some(requested_access) = explicit_access[index]
                .or_else(|| preserved_overmount_access(&self.mounts, &explicit_access, index))
            else {
                continue;
            };
            let mut restricted = mount.clone();
            restricted.access = requested_access;
            mounts.push(restricted);
        }
        Some(Namespace {
            mounts,
            leases: Arc::clone(&self.leases),
        })
    }

    /// The union contributors at the **longest** matching prefix for `path`,
    /// most-recently-mounted first. Only equal-prefix contributors are returned —
    /// resolution never falls through from a more-specific overmount to a broader
    /// mount, preserving longest-prefix shadowing (a deeper mount hides what `/`
    /// would otherwise expose). A union directory (several trees at that same
    /// prefix) yields several candidates; the caller walks each in order until one
    /// resolves, so a file present only in an earlier contributor stays reachable.
    pub fn resolve_candidates(&self, path: &str) -> Vec<Resolved> {
        let components = split_path(path);
        let max_len = self
            .mounts
            .iter()
            .filter(|m| is_prefix(&m.prefix, &components))
            .map(|m| m.prefix.len())
            .max();
        let Some(max_len) = max_len else {
            return Vec::new();
        };
        // Only the longest-prefix contributors; most-recently-mounted first.
        self.mounts
            .iter()
            .enumerate()
            .filter(|(_, m)| is_prefix(&m.prefix, &components) && m.prefix.len() == max_len)
            .rev()
            .map(|(_, m)| Resolved {
                tree: m.tree.clone(),
                canonical_prefix: m.canonical_prefix.clone(),
                rel: components[m.prefix.len()..].to_vec(),
                access: m.access,
            })
            .collect()
    }
}

/// Split an absolute path into its non-empty components. `/` → `[]`.
fn split_path(path: &str) -> Vec<String> {
    path.split('/')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn mount_path(prefix: &[String]) -> String {
    if prefix.is_empty() {
        "/".to_string()
    } else {
        format!("/{}", prefix.join("/"))
    }
}

fn satisfies_access(granted: Access, requested: Access) -> bool {
    matches!(
        (granted, requested),
        (Access::ReadWrite, Access::ReadWrite | Access::ReadOnly)
            | (Access::ReadOnly, Access::ReadOnly)
    )
}

fn preserved_overmount_access(
    mounts: &[Mount],
    explicit_access: &[Option<Access>],
    index: usize,
) -> Option<Access> {
    let access_ceiling = nearest_explicit_ancestor_access(mounts, explicit_access, index)?;
    omitted_descendant_is_restrictive(mounts, index, access_ceiling)
        .then_some(restrict_access(mounts[index].access, access_ceiling))
}

fn has_unsafe_omitted_descendant(mounts: &[Mount], explicit_access: &[Option<Access>]) -> bool {
    mounts.iter().enumerate().any(|(index, _)| {
        if explicit_access[index].is_some() {
            return false;
        }
        nearest_explicit_ancestor_access(mounts, explicit_access, index).is_some_and(
            |access_ceiling| !omitted_descendant_is_restrictive(mounts, index, access_ceiling),
        )
    })
}

fn nearest_explicit_ancestor_access(
    mounts: &[Mount],
    explicit_access: &[Option<Access>],
    index: usize,
) -> Option<Access> {
    let descendant = &mounts[index];
    let mut best: Option<(usize, Access)> = None;
    for (ancestor_index, access) in explicit_access.iter().enumerate() {
        let Some(access) = access else {
            continue;
        };
        let ancestor = &mounts[ancestor_index];
        if ancestor.prefix.len() < descendant.prefix.len()
            && is_prefix(&ancestor.prefix, &descendant.prefix)
        {
            match best {
                Some((best_len, _)) if best_len >= ancestor.prefix.len() => {}
                _ => best = Some((ancestor.prefix.len(), *access)),
            }
        }
    }
    best.map(|(_, access)| access)
}

fn omitted_descendant_is_restrictive(
    mounts: &[Mount],
    index: usize,
    access_ceiling: Access,
) -> bool {
    let restricted = restrict_access(mounts[index].access, access_ceiling);
    is_stricter_access(restricted, access_ceiling)
}

fn restrict_access(granted: Access, ceiling: Access) -> Access {
    match (granted, ceiling) {
        (Access::ReadOnly, _) | (_, Access::ReadOnly) => Access::ReadOnly,
        (Access::ReadWrite, Access::ReadWrite) => Access::ReadWrite,
    }
}

fn is_stricter_access(access: Access, ceiling: Access) -> bool {
    matches!((access, ceiling), (Access::ReadOnly, Access::ReadWrite))
}

/// Whether `prefix` is a path-prefix of `components`.
fn is_prefix(prefix: &[String], components: &[String]) -> bool {
    components.len() >= prefix.len() && prefix.iter().zip(components).all(|(a, b)| a == b)
}

#[cfg(test)]
mod mutant_tests {
    use super::*;
    use alan_ap::reference::MemFs;

    #[tokio::test]
    async fn restricted_child_cannot_walk_unselected_services_or_widen_access() {
        use alan_ap::{ErrorCode, Fid, FileServer, OpenMode};
        let mut parent = Namespace::new();
        let endpoints = [
            "/mnt/github",
            "/mnt/gdrive",
            "/mnt/mcp/payments",
            "/mnt/mcp/calendar",
        ];
        for path in endpoints {
            parent.mount(
                path,
                InProcessTransport::new(Arc::new(MemFs::with_read_only_file("status", b"ready"))),
                Access::ReadWrite,
            );
        }
        for selected in [None, Some("/mnt/github"), Some("/mnt/mcp/payments")] {
            let paths = selected
                .into_iter()
                .map(|p| (p.to_owned(), Access::ReadOnly))
                .collect::<Vec<_>>();
            let child = parent.restrict_to_mounts(&paths).unwrap();
            assert_eq!(child.describe(), paths);
            let fs = crate::MountFs::new(child);
            for path in endpoints {
                for target in [path.to_string(), format!("{path}/status")] {
                    let names = target[1..].split('/').map(String::from).collect::<Vec<_>>();
                    let fid = Fid::fresh();
                    let walk = fs.walk(Fid::ROOT, fid, &names).await;
                    if selected != Some(path) {
                        assert_eq!(walk, Err(ErrorCode::NotFound), "{target}");
                    } else {
                        walk.unwrap();
                        assert_eq!(
                            fs.open(fid, OpenMode::Write).await,
                            Err(ErrorCode::NoAccess)
                        );
                        fs.clunk(fid).await.unwrap();
                    }
                }
            }
        }
        assert_eq!(parent.describe().len(), endpoints.len());
    }

    #[test]
    fn reprojecting_a_subtree_keeps_each_source_once_and_preserves_unions() {
        let mut parent = Namespace::new();
        let tree = || InProcessTransport::new(Arc::new(MemFs::new()));
        parent.mount("/mnt", tree(), Access::ReadWrite);
        parent.mount("/mnt/mail", tree(), Access::ReadWrite);
        parent.mount("/mnt/mail", tree(), Access::ReadWrite);
        parent.mount("/mnt/mail/index", tree(), Access::ReadOnly);
        for (outer, inner) in [
            (Access::ReadOnly, Access::ReadWrite),
            (Access::ReadWrite, Access::ReadOnly),
        ] {
            let child = parent
                .project_mounts([
                    ("/mnt", "/mnt", outer),
                    ("/alias", "/mnt/mail", inner),
                    ("/mnt/mail", "/mnt/mail", inner),
                ])
                .unwrap();
            for path in ["/mnt/mail", "/alias"] {
                let roots = child.union_at(path);
                assert_eq!(roots.len(), 2);
                assert!(roots.iter().all(|m| m.access == inner));
                let nested = child.union_at(&format!("{path}/index"));
                assert_eq!(nested.len(), 1);
                assert_eq!(nested[0].access, Access::ReadOnly);
            }
        }
    }

    fn dummy_mount(path: &str, access: Access) -> Mount {
        let prefix = split_path(path);
        Mount {
            canonical_prefix: prefix.clone(),
            prefix,
            tree: InProcessTransport::new(Arc::new(MemFs::new())),
            access,
        }
    }

    #[test]
    fn resolved_canonical_target_path_normalizes_and_preserves_bind_identity() {
        let mut ns = Namespace::new();
        ns.mount(
            "/mnt/work",
            InProcessTransport::new(Arc::new(MemFs::new())),
            Access::ReadWrite,
        );
        ns.bind("/alias/proj", "/mnt/work");

        let resolved = ns.resolve("/alias/proj/sub/../file.txt").unwrap();
        assert_eq!(resolved.canonical_target_path(), "/mnt/work/file.txt");
    }

    #[test]
    fn nearest_explicit_ancestor_access_picks_deepest_strict_prefix_only() {
        // Ascending ancestor order: /a (RW) then /a/b (RO) -> /a/b/c picks /a/b (RO).
        let asc = vec![
            dummy_mount("/a", Access::ReadWrite),
            dummy_mount("/a/b", Access::ReadOnly),
            dummy_mount("/a/b/c", Access::ReadWrite),
        ];
        assert_eq!(
            nearest_explicit_ancestor_access(
                &asc,
                &[Some(Access::ReadWrite), Some(Access::ReadOnly), None],
                2
            ),
            Some(Access::ReadOnly)
        );

        // Descending ancestor order: /a/b (RO) then /a (RW) -> /a/b/c still picks /a/b (RO).
        let desc = vec![
            dummy_mount("/a/b", Access::ReadOnly),
            dummy_mount("/a", Access::ReadWrite),
            dummy_mount("/a/b/c", Access::ReadWrite),
        ];
        assert_eq!(
            nearest_explicit_ancestor_access(
                &desc,
                &[Some(Access::ReadOnly), Some(Access::ReadWrite), None],
                2
            ),
            Some(Access::ReadOnly)
        );

        // Descendant's own explicit access must never count as its own ancestor.
        let self_explicit = vec![
            dummy_mount("/a", Access::ReadOnly),
            dummy_mount("/a/b", Access::ReadWrite),
        ];
        assert_eq!(
            nearest_explicit_ancestor_access(
                &self_explicit,
                &[Some(Access::ReadOnly), Some(Access::ReadWrite)],
                1
            ),
            Some(Access::ReadOnly)
        );

        // Shorter non-prefix sibling must never match as an ancestor.
        let unrelated = vec![
            dummy_mount("/x", Access::ReadOnly),
            dummy_mount("/a/b", Access::ReadWrite),
        ];
        assert_eq!(
            nearest_explicit_ancestor_access(&unrelated, &[Some(Access::ReadOnly), None], 1),
            None
        );
    }
}
