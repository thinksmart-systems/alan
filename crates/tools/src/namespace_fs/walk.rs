//! Recursive `aP` namespace directory walking and scoped `.gitignore` loading.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;

use alan_agent_engine::tools::alan_ap::{ErrorCode, Fid, FileKind, Stat};
use anyhow::{Result, anyhow};

use crate::exploration_gitignore::GitignoreMatcher;

use super::{
    MAX_GITIGNORE_BYTES, MAX_NAMESPACE_DIR_ENTRIES, MAX_NAMESPACE_WALK_DEPTH,
    MAX_NAMESPACE_WALK_ENTRIES, NamespaceFs, NamespaceWalkFile, join_child, join_components,
    split_path,
};
#[cfg(feature = "codemode")]
use super::{NamespaceReadBudgetExceeded, NamespaceReadSliceError};

/// Control returned by a streaming namespace walk visitor.
pub(crate) enum WalkControl {
    Continue,
    Stop,
}

/// Boxed future returned by a streaming namespace walk visitor.
pub(crate) type WalkFuture<'a> = Pin<Box<dyn Future<Output = Result<WalkControl>> + Send + 'a>>;

/// One regular file yielded by a streaming namespace walk.
pub(crate) struct NamespaceWalkEntry {
    pub path: String,
    pub stat: Stat,
    fid: Option<Fid>,
}

impl NamespaceWalkEntry {
    /// Take ownership of the open fid so the visitor can read and clunk it.
    pub(crate) fn take_fid(&mut self) -> Option<Fid> {
        self.fid.take()
    }
}

/// Visitor invoked for each regular file during a streaming namespace walk.
pub(crate) trait NamespaceWalkVisitor: Send {
    /// Called only for a regular file, before requesting metadata.
    fn accepts(&self, path: &Path) -> bool;

    fn visit<'a>(&'a mut self, entry: &'a mut NamespaceWalkEntry) -> WalkFuture<'a>;
}

type FileFilter<'a> = &'a (dyn Fn(&Path) -> bool + Send + Sync);

struct CollectWalkFiles<'a> {
    accepts: FileFilter<'a>,
    files: Vec<NamespaceWalkFile>,
}

impl NamespaceWalkVisitor for CollectWalkFiles<'_> {
    fn accepts(&self, path: &Path) -> bool {
        (self.accepts)(path)
    }

    fn visit<'a>(&'a mut self, entry: &'a mut NamespaceWalkEntry) -> WalkFuture<'a> {
        Box::pin(async move {
            self.files.push(NamespaceWalkFile {
                path: std::mem::take(&mut entry.path),
                size: entry.stat.length,
            });
            Ok(WalkControl::Continue)
        })
    }
}

impl NamespaceFs {
    /// Recursively collect regular files (`FileKind::File`) under directory `root`,
    /// skipping `FileKind::Stream`, `FileKind::Clone`, and any path in `skip_prefixes`
    /// without opening them, and applying scoped `.gitignore` rules when requested.
    pub(crate) async fn walk_files(
        &self,
        root: &str,
        include_hidden: bool,
        respect_gitignore: bool,
        skip_prefixes: &[&str],
        accepts: FileFilter<'_>,
    ) -> Result<(Vec<NamespaceWalkFile>, bool)> {
        self.walk_files_with_dir_limit(
            root,
            include_hidden,
            respect_gitignore,
            skip_prefixes,
            MAX_NAMESPACE_WALK_DEPTH,
            MAX_NAMESPACE_WALK_ENTRIES,
            MAX_NAMESPACE_DIR_ENTRIES,
            accepts,
        )
        .await
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Internal walk helper threads explicit traversal caps cleanly for unit tests"
    )]
    pub(super) async fn walk_files_with_dir_limit(
        &self,
        root: &str,
        include_hidden: bool,
        respect_gitignore: bool,
        skip_prefixes: &[&str],
        max_depth: usize,
        max_entries: usize,
        max_dir_entries: usize,
        accepts: FileFilter<'_>,
    ) -> Result<(Vec<NamespaceWalkFile>, bool)> {
        let mut collector = CollectWalkFiles {
            accepts,
            files: Vec::new(),
        };
        let truncated = self
            .walk_files_visit_with_dir_limit(
                root,
                include_hidden,
                respect_gitignore,
                skip_prefixes,
                max_depth,
                max_entries,
                max_dir_entries,
                &mut collector,
            )
            .await?;
        Ok((collector.files, truncated))
    }

    /// Stream regular files under `root` to `visitor` in the same order as `walk_files`.
    /// Returns `true` when traversal was truncated by a cap or the visitor stopped early.
    #[allow(
        clippy::too_many_arguments,
        reason = "Streaming walk mirrors the existing traversal caps and visitor"
    )]
    pub(crate) async fn walk_files_visit(
        &self,
        root: &str,
        include_hidden: bool,
        respect_gitignore: bool,
        skip_prefixes: &[&str],
        max_depth: usize,
        max_entries: usize,
        visitor: &mut dyn NamespaceWalkVisitor,
    ) -> Result<bool> {
        self.walk_files_visit_with_dir_limit(
            root,
            include_hidden,
            respect_gitignore,
            skip_prefixes,
            max_depth,
            max_entries,
            MAX_NAMESPACE_DIR_ENTRIES,
            visitor,
        )
        .await
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Internal walk helper threads explicit traversal caps cleanly for unit tests"
    )]
    async fn walk_files_visit_with_dir_limit(
        &self,
        root: &str,
        include_hidden: bool,
        respect_gitignore: bool,
        skip_prefixes: &[&str],
        max_depth: usize,
        max_entries: usize,
        max_dir_entries: usize,
        visitor: &mut dyn NamespaceWalkVisitor,
    ) -> Result<bool> {
        let root_ignore = self
            .build_gitignore_matcher(root, respect_gitignore)
            .await?;
        let mut truncated = false;
        let mut visited = 0usize;
        let mut stack = vec![(root.to_string(), 0usize, root_ignore)];

        while let Some((dir_path, depth, ignore)) = stack.pop() {
            let (names, dir_truncated) = match self
                .read_dir_names_limited(&dir_path, max_dir_entries)
                .await
            {
                Ok(res) => res,
                Err(ErrorCode::NotFound | ErrorCode::NoAccess | ErrorCode::NotDirectory)
                    if dir_path != root =>
                {
                    continue;
                }
                Err(_) if dir_path != root => {
                    truncated = true;
                    continue;
                }
                Err(err) => return Err(anyhow!("Failed to list directory '{dir_path}': {err}")),
            };
            if dir_truncated {
                truncated = true;
            }
            let dir_ignore = if respect_gitignore
                && dir_path != root
                && names.iter().any(|name| name == ".gitignore")
            {
                match self
                    .read_gitignore_text(&join_child(&dir_path, ".gitignore"))
                    .await?
                {
                    Some(content) => ignore.with_rules_for_dir(Path::new(&dir_path), &content),
                    None => ignore,
                }
            } else {
                ignore
            };

            let mut subdirs = Vec::new();
            for name in names {
                let child_path = join_child(&dir_path, &name);
                if skip_prefixes.contains(&child_path.as_str()) {
                    continue;
                }
                if visited >= max_entries {
                    truncated = true;
                    break;
                }
                visited += 1;

                let (fid, qid) = match self.walk_to(&child_path).await {
                    Ok(res) => res,
                    Err(ErrorCode::NotFound | ErrorCode::NoAccess | ErrorCode::Unsupported) => {
                        continue;
                    }
                    Err(_) if dir_path != root => continue,
                    Err(err) => return Err(anyhow!("Failed to stat '{child_path}': {err}")),
                };
                // A directory named like a rejected file still needs traversal.
                // Walking a skipped file is an observation and consumes budget.
                if qid.kind == FileKind::File && !visitor.accepts(Path::new(&child_path)) {
                    self.observe_read(&child_path);
                    self.clunk_quietly(fid).await;
                    continue;
                }
                let stat = match self.stat_fid(fid).await {
                    Ok(stat) => stat,
                    Err(err) => {
                        self.clunk_quietly(fid).await;
                        match err {
                            ErrorCode::NotFound | ErrorCode::NoAccess | ErrorCode::Unsupported => {
                                continue;
                            }
                            _ if dir_path != root => continue,
                            _ => {
                                return Err(anyhow!("Failed to stat '{child_path}': {err}"));
                            }
                        }
                    }
                };
                self.observe_read(&child_path);

                match stat.qid.kind {
                    FileKind::Dir => {
                        self.clunk_quietly(fid).await;
                        if !include_hidden && name.starts_with('.') {
                            continue;
                        }
                        if dir_ignore.is_ignored(Path::new(&child_path), true) {
                            continue;
                        }
                        if depth < max_depth {
                            subdirs.push(child_path);
                        } else {
                            truncated = true;
                        }
                    }
                    FileKind::File => {
                        if dir_ignore.is_ignored(Path::new(&child_path), false) {
                            self.clunk_quietly(fid).await;
                            continue;
                        }
                        let mut entry = NamespaceWalkEntry {
                            path: child_path,
                            stat,
                            fid: Some(fid),
                        };
                        let control = match visitor.visit(&mut entry).await {
                            Ok(control) => control,
                            Err(err) => {
                                if let Some(fid) = entry.fid {
                                    self.clunk_quietly(fid).await;
                                }
                                return Err(err);
                            }
                        };
                        if let Some(fid) = entry.fid {
                            self.clunk_quietly(fid).await;
                        }
                        if matches!(control, WalkControl::Stop) {
                            return Ok(true);
                        }
                    }
                    FileKind::Stream | FileKind::Clone => {
                        // Never open or traverse streams or clone control files.
                        self.clunk_quietly(fid).await;
                    }
                }
            }
            if truncated && visited >= max_entries {
                break;
            }
            for subdir in subdirs.into_iter().rev() {
                stack.push((subdir, depth + 1, dir_ignore.clone()));
            }
        }

        Ok(truncated)
    }

    async fn build_gitignore_matcher(
        &self,
        root: &str,
        respect_gitignore: bool,
    ) -> Result<GitignoreMatcher> {
        if !respect_gitignore {
            return Ok(GitignoreMatcher::empty(false));
        }

        let mut ancestors = Vec::new();
        let mut cursor = root.to_string();
        loop {
            let git_path = join_child(&cursor, ".git");
            let git_stat = self.stat_raw(&git_path).await.ok();
            let has_git_dir = git_stat
                .as_ref()
                .is_some_and(|stat| stat.qid.kind == FileKind::Dir);
            let stop = git_stat.is_some();
            ancestors.push((cursor.clone(), has_git_dir));
            if stop || cursor == "/" {
                break;
            }
            let components = split_path(&cursor);
            cursor = join_components(&components[..components.len().saturating_sub(1)]);
        }
        ancestors.reverse();

        let mut matcher = GitignoreMatcher::empty(true);
        for (dir, has_git_dir) in ancestors {
            if has_git_dir
                && let Some(content) = self
                    .read_gitignore_text(&join_child(&dir, ".git/info/exclude"))
                    .await?
            {
                matcher.push_rules(PathBuf::from(&dir), &content);
            }
            if let Some(content) = self
                .read_gitignore_text(&join_child(&dir, ".gitignore"))
                .await?
            {
                matcher.push_rules(PathBuf::from(&dir), &content);
            }
        }
        Ok(matcher)
    }

    async fn read_gitignore_text(&self, path: &str) -> Result<Option<String>> {
        #[cfg(feature = "codemode")]
        if self.read_budget.is_some() {
            return match self
                .read_file_slice(path, 0, MAX_GITIGNORE_BYTES, true)
                .await
            {
                Ok(bytes) => Ok(String::from_utf8(bytes).ok()),
                Err(NamespaceReadSliceError::BudgetExceeded { limit }) => {
                    Err(NamespaceReadBudgetExceeded { limit }.into())
                }
                Err(_) => Ok(None),
            };
        }
        let Ok(bytes) = self.read_file_bytes(path, MAX_GITIGNORE_BYTES).await else {
            return Ok(None);
        };
        Ok(String::from_utf8(bytes).ok())
    }
}
