//! Path normalization, directory listing parsing, and node kind formatting for `NamespaceFs`.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

use alan_agent_engine::tools::alan_ap::FileKind;
use anyhow::{Context, Result, anyhow, bail};

/// Normalize a raw path (or default cwd when `raw` is `None`) against `namespace_cwd`
/// into a canonical absolute alan9 namespace path, rejecting `..` escapes past root.
pub(crate) fn resolve_namespace_path(namespace_cwd: &Path, raw: Option<&str>) -> Result<String> {
    let joined = match raw {
        Some("") => bail!("Path must not be empty"),
        Some(raw) => {
            if raw.contains(['\0', '\n', '\r']) {
                bail!("Namespace path contains invalid control characters");
            }
            let path = Path::new(raw);
            if path.is_absolute() {
                PathBuf::from(path)
            } else {
                namespace_cwd.join(path)
            }
        }
        None => namespace_cwd.to_path_buf(),
    };

    if !joined.is_absolute() {
        bail!(
            "Process working directory '{}' is not an absolute namespace path",
            namespace_cwd.display()
        );
    }

    let mut components = Vec::new();
    for component in joined.components() {
        match component {
            Component::RootDir | Component::CurDir => {}
            Component::Prefix(_) => bail!("Namespace path must not contain a host prefix"),
            Component::ParentDir => {
                if components.pop().is_none() {
                    bail!("Namespace path escapes root");
                }
            }
            Component::Normal(part) => {
                let segment = part
                    .to_str()
                    .context("Namespace path must be valid UTF-8")?;
                components.push(segment.to_string());
            }
        }
    }

    Ok(join_components(&components))
}

/// Whether the Process cwd is inside an open project grant.
#[cfg(feature = "codemode")]
pub(crate) fn is_project_grant(cwd: &Path) -> bool {
    cwd.starts_with("/mnt/grants") && cwd.components().count() >= 4
}

/// Resolve a project-relative source path and require it to stay inside the grant.
#[cfg(feature = "codemode")]
pub(crate) fn project_source_path(cwd: &Path, file: &str) -> Result<String> {
    let path = resolve_namespace_path(cwd, Some(file))?;
    anyhow::ensure!(
        Path::new(&path).starts_with(cwd),
        "Source outside the current project"
    );
    Ok(path)
}

pub(super) fn split_path(path: &str) -> Vec<String> {
    path.split('/')
        .filter(|segment| !segment.is_empty())
        .map(str::to_string)
        .collect()
}

pub(super) fn join_components(components: &[String]) -> String {
    if components.is_empty() {
        "/".to_string()
    } else {
        format!("/{}", components.join("/"))
    }
}

pub(super) fn join_child(parent: &str, child: &str) -> String {
    if parent == "/" {
        format!("/{child}")
    } else {
        format!("{parent}/{child}")
    }
}

pub(super) fn special_file_error(path: &str, kind: FileKind) -> anyhow::Error {
    match kind {
        FileKind::File => anyhow!("Path '{path}' is not accessible as a regular file"),
        FileKind::Dir => anyhow!("Path '{path}' is a directory, not a regular file"),
        FileKind::Stream => {
            anyhow!("Path '{path}' is a live stream and cannot be accessed as a regular file")
        }
        FileKind::Clone => {
            anyhow!(
                "Path '{path}' is a clone control file and cannot be accessed as a regular file"
            )
        }
    }
}

pub(super) fn ensure_regular_file(path: &str, kind: FileKind) -> Result<()> {
    match kind {
        FileKind::File => Ok(()),
        other => Err(special_file_error(path, other)),
    }
}

pub(super) fn parse_dir_names(text: &str, max_entries: usize) -> (Vec<String>, bool) {
    let mut unique = BTreeSet::new();
    let mut truncated = false;
    for line in text.lines() {
        if line.is_empty() || line == "." || line == ".." || line.contains('/') {
            continue;
        }
        if unique.len() >= max_entries {
            if !unique.contains(line) {
                truncated = true;
                break;
            }
            continue;
        }
        unique.insert(line.to_string());
    }
    (unique.into_iter().collect(), truncated)
}

pub(crate) fn file_kind_label(kind: FileKind) -> &'static str {
    match kind {
        FileKind::Dir => "directory",
        FileKind::File => "file",
        FileKind::Stream => "stream",
        FileKind::Clone => "clone",
    }
}
