//! Recursive `aP` namespace directory walking and scoped `.gitignore` loading.

use std::path::{Path, PathBuf};
#[cfg(feature = "codemode")]
use std::sync::atomic::Ordering;

use alan_agent_engine::tools::alan_ap::{ErrorCode, FileKind};
use anyhow::{Result, anyhow};

use crate::exploration_gitignore::GitignoreMatcher;

use super::{
    MAX_GITIGNORE_BYTES, MAX_NAMESPACE_DIR_ENTRIES, NamespaceFs, NamespaceWalkFile, join_child,
    join_components, split_path,
};
#[cfg(feature = "codemode")]
use super::{NamespaceReadBudgetExceeded, NamespaceReadSliceError};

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
        max_depth: usize,
        max_entries: usize,
    ) -> Result<(Vec<NamespaceWalkFile>, bool)> {
        self.walk_files_with_dir_limit(
            root,
            include_hidden,
            respect_gitignore,
            skip_prefixes,
            max_depth,
            max_entries,
            MAX_NAMESPACE_DIR_ENTRIES,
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
    ) -> Result<(Vec<NamespaceWalkFile>, bool)> {
        let root_ignore = self
            .build_gitignore_matcher(root, respect_gitignore)
            .await?;
        let mut files = Vec::new();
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

                let stat = match self.stat_raw(&child_path).await {
                    Ok(stat) => {
                        self.observe_read(&child_path);
                        stat
                    }
                    Err(ErrorCode::NotFound | ErrorCode::NoAccess | ErrorCode::Unsupported) => {
                        continue;
                    }
                    Err(_) if dir_path != root => continue,
                    Err(err) => return Err(anyhow!("Failed to stat '{child_path}': {err}")),
                };

                match stat.qid.kind {
                    FileKind::Dir => {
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
                            continue;
                        }
                        files.push(NamespaceWalkFile {
                            path: child_path,
                            size: stat.length,
                        });
                    }
                    FileKind::Stream | FileKind::Clone => {
                        // Never open or traverse streams or clone control files.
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

        Ok((files, truncated))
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
        if let Some((counter, limit)) = &self.read_budget {
            let remaining = limit.saturating_sub(counter.load(Ordering::SeqCst));
            let cap = MAX_GITIGNORE_BYTES.min(remaining);
            return match self.read_file_slice(path, 0, cap, true).await {
                Ok(bytes) => {
                    if counter
                        .try_update(Ordering::SeqCst, Ordering::SeqCst, |cur| {
                            cur.checked_add(bytes.len()).filter(|&next| next <= *limit)
                        })
                        .is_err()
                    {
                        return Err(NamespaceReadBudgetExceeded { limit: *limit }.into());
                    }
                    Ok(String::from_utf8(bytes).ok())
                }
                Err(NamespaceReadSliceError::TooLarge { .. })
                    if remaining < MAX_GITIGNORE_BYTES =>
                {
                    Err(NamespaceReadBudgetExceeded { limit: *limit }.into())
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
