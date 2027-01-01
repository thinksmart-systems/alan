//! Host-private Tool output paths use namespace names or an explicit unavailable marker.
use super::NativeToolMount;
use std::path::Path;

pub(super) fn project_text(text: &str, mounts: &[NativeToolMount]) -> String {
    project_mount_paths(
        text,
        mounts.iter().map(|m| {
            (
                m.host_path.as_path(),
                m.namespace_path.as_path(),
                m.workstation_read_root,
            )
        }),
    )
}

pub(crate) fn project_mount_paths<'a>(
    text: &str,
    mounts: impl Iterator<Item = (&'a Path, &'a Path, bool)>,
) -> String {
    let mut mounted = Vec::new();
    let mut parents = Vec::new();
    for (root, namespace, workstation) in mounts {
        let mut add = |source: &Path| {
            mounted.push((
                source.to_string_lossy().into_owned(),
                workstation,
                namespace.to_string_lossy().into_owned(),
            ));
            // Normalized siblings outside a delegated tree must stay private.
            for parent in source
                .ancestors()
                .skip(1)
                .take_while(|path| path.components().count() > 2)
            {
                parents.push((
                    parent.to_string_lossy().into_owned(),
                    "<unmapped-host-path>".to_owned(),
                ));
            }
        };
        add(root);
        #[cfg(target_os = "macos")]
        if let Ok(rest) = root.strip_prefix("/private/var") {
            add(&Path::new("/var").join(rest));
        } else if let Ok(rest) = root.strip_prefix("/var") {
            add(&Path::new("/private/var").join(rest));
        }
    }
    mounted.sort_by(|left, right| {
        right
            .0
            .len()
            .cmp(&left.0.len())
            .then_with(|| left.0.cmp(&right.0))
            .then_with(|| left.1.cmp(&right.1))
            .then_with(|| left.2.cmp(&right.2))
    });
    mounted.dedup_by(|left, right| left.0 == right.0);
    parents.sort_by(|left, right| {
        right
            .0
            .len()
            .cmp(&left.0.len())
            .then_with(|| left.0.cmp(&right.0))
    });
    parents.dedup_by(|left, right| left.0 == right.0);
    let mut mounted: Vec<(String, String)> = mounted
        .into_iter()
        .map(|(source, _, target)| (source, target))
        .collect();
    mounted.extend(parents);
    let mut projected = String::with_capacity(text.len());
    let mut offset = 0;
    while offset < text.len() {
        let suffix = &text[offset..];
        if let Some((source, target)) = mounted.iter().find(|(source, _)| {
            suffix
                .get(..source.len())
                .is_some_and(|prefix| alan_hostfs::component_matches(source, prefix))
                && has_leading_path_boundary(&text[..offset])
                && if source.ends_with(std::path::MAIN_SEPARATOR) {
                    !suffix.starts_with("//")
                } else {
                    suffix[source.len()..].chars().next().is_none_or(|next| {
                        next == std::path::MAIN_SEPARATOR
                            || next.is_whitespace()
                            || next.is_control()
                            || matches!(next, '\'' | '"' | '`' | ')' | ']' | '}' | ',' | ';' | ':')
                    })
                }
        }) {
            projected.push_str(target);
            if source.ends_with(std::path::MAIN_SEPARATOR)
                && !target.ends_with(std::path::MAIN_SEPARATOR)
                && suffix.len() > source.len()
            {
                projected.push(std::path::MAIN_SEPARATOR);
            }
            offset += source.len();
        } else if let Some(next) = suffix.chars().next() {
            projected.push(next);
            offset += next.len_utf8();
        } else {
            break;
        }
    }
    projected
}

fn has_leading_path_boundary(mut prefix: &str) -> bool {
    // SGR color controls do not change the preceding visible character.
    while let Some(before_m) = prefix.strip_suffix('m') {
        let before_params =
            before_m.trim_end_matches(|ch: char| ch.is_ascii_digit() || matches!(ch, ';' | ':'));
        let Some(before_code) = before_params.strip_suffix("\x1b[") else {
            break;
        };
        prefix = before_code;
    }
    if let Some(flag) = prefix.strip_suffix("-I") {
        prefix = flag;
    }
    prefix.is_empty()
        || prefix.ends_with("file://")
        || prefix.chars().next_back().is_some_and(|previous| {
            previous.is_whitespace()
                || previous.is_control()
                || matches!(
                    previous,
                    '\'' | '"' | '`' | '(' | '[' | '{' | '=' | ':' | ',' | ';'
                )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alan_service_manager::HostMountAccess;

    fn mount(host: &str, namespace: &str) -> NativeToolMount {
        NativeToolMount {
            commands: Default::default(),
            host_path: host.into(),
            namespace_path: namespace.into(),
            access: HostMountAccess::ReadWrite,
            staged_workspace: false,
            workstation_read_root: false,
            extra_read_denylist: Vec::new(),
        }
    }

    #[test]
    fn projects_separated_paths_and_include_arguments() {
        let roots = [mount("/src/project", "/mnt/project")];
        assert_eq!(
            project_text("a,/src/project/x;/src/project/y -I/src/project/z", &roots),
            "a,/mnt/project/x;/mnt/project/y -I/mnt/project/z"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn projects_case_and_private_var_aliases_at_component_boundaries() {
        let roots = [mount("/private/var/test/Project", "/mnt/project")];
        assert_eq!(
            project_text("/var/test/PROJECT/x /private/var/Test/Project/y", &roots),
            "/mnt/project/x /mnt/project/y"
        );
    }

    #[test]
    fn maps_known_roots_and_hides_normalized_siblings_and_ancestors() {
        let mounts = [mount("/native/user/project", "/mnt/project")];
        assert_eq!(
            project_text(
                "(/native/user/project) `/native/user/project/src/lib.rs`",
                &mounts
            ),
            "(/mnt/project) `/mnt/project/src/lib.rs`"
        );
        assert_eq!(
            project_text(
                "failed `/native/user/outside/Cargo.toml` /native/user/project-copy",
                &mounts
            ),
            "failed `<unmapped-host-path>/outside/Cargo.toml` <unmapped-host-path>/project-copy"
        );
        assert_eq!(
            project_text("/native/user", &mounts),
            "<unmapped-host-path>"
        );
        assert_eq!(project_text("/native/other", &mounts), "/native/other");
    }

    #[test]
    fn known_authority_precedes_ancestor_fallback_and_uses_the_longest_root() {
        let mounts = [
            mount("/native/user", "/mnt/all"),
            mount("/native/user/project", "/mnt/project"),
            mount("/native/user/project/sub", "/mnt/sub"),
        ];
        assert_eq!(
            project_text("/native/user/project/sub/中.rs /native/user/other", &mounts),
            "/mnt/sub/中.rs /mnt/all/other"
        );
    }

    #[test]
    fn never_rewrites_already_projected_names_and_preserves_literal_output() {
        let mounts = [mount("/mnt/private/project", "/mnt/private/visible")];
        assert_eq!(
            project_text(
                "/mnt/private/project/file\nserver> ready\na > b\n> quote",
                &mounts
            ),
            "/mnt/private/visible/file\nserver> ready\na > b\n> quote"
        );
    }

    #[test]
    fn filesystem_root_projection_preserves_relative_text_and_url_schemes() {
        let mounts = [mount("/", "/mnt/system")];
        assert_eq!(
            project_text("/etc/x a/b https://example/x file:///etc/x", &mounts),
            "/mnt/system/etc/x a/b https://example/x file:///mnt/system/etc/x"
        );
    }

    #[test]
    fn literal_prefixes_and_network_urls_are_not_host_paths() {
        for mounts in [
            vec![mount("/native/user/project", "/mnt/project")],
            vec![mount("/", "/mnt/system")],
        ] {
            for text in [
                "https://example/native/user/project/file",
                "prefix/native/user/project/file",
                "https://example/native/user/outside/file",
                "prefix/native/user/outside/file",
                "中/native/user/project/file",
                "prefix\x1b[32m/native/user/project/file\x1b[0m",
            ] {
                assert_eq!(project_text(text, &mounts), text);
            }
        }
    }

    #[test]
    fn colored_root_paths_keep_boundary_and_uri_semantics() {
        let mounts = [mount("/", "/mnt/system")];
        assert_eq!(
            project_text("\x1b[1m\x1b[32m/etc/x\x1b[0m file:///etc/y", &mounts),
            "\x1b[1m\x1b[32m/mnt/system/etc/x\x1b[0m file:///mnt/system/etc/y"
        );
    }

    #[test]
    fn projects_colored_and_uri_paths_without_partial_component_matches() {
        let mounts = [mount("/native/user/project", "/mnt/project")];
        assert_eq!(
            project_text(
                "\x1b[32m/native/user/project\x1b[0m file:///native/user/project/a",
                &mounts
            ),
            "\x1b[32m/mnt/project\x1b[0m file:///mnt/project/a"
        );
    }

    #[test]
    fn prefers_explicit_mount_over_workstation_root_on_equal_host_path() {
        let explicit = mount("/native/user/Projects/my-repo", "/mnt/project");
        let workstation = NativeToolMount {
            commands: Default::default(),
            host_path: "/native/user/Projects/my-repo".into(),
            namespace_path: "/mnt/workstation/Projects/my-repo".into(),
            access: HostMountAccess::ReadOnly,
            staged_workspace: false,
            workstation_read_root: true,
            extra_read_denylist: Vec::new(),
        };
        for mounts in [
            [workstation.clone(), explicit.clone()],
            [explicit, workstation],
        ] {
            assert_eq!(
                project_text("at /native/user/Projects/my-repo/lib.rs", &mounts),
                "at /mnt/project/lib.rs"
            );
        }
    }
}
