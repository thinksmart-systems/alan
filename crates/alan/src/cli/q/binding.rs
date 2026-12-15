//! Quartermaster projection modes reported by list and inspect.
use super::{FileserverMountAccess, RootBindingMode, RootPackageBinding};

pub(super) fn format_root_binding_label(binding: Option<&RootPackageBinding>) -> String {
    match binding {
        None => "catalog".to_string(),
        Some(b) if b.mode == RootBindingMode::Mcp2fsCalls => "mcp2fs(calls)".into(),
        Some(b) if b.mode == RootBindingMode::Mcp2fs => "mcp2fs".into(),
        Some(b) if b.mode == RootBindingMode::SkillsOnly => "skills".to_string(),
        Some(b) => match b.fileserver.as_ref() {
            Some(fs) => {
                let access = match fs.access {
                    FileserverMountAccess::ReadOnly => "ro",
                    FileserverMountAccess::ReadWrite => "rw",
                };
                if fs.allow_network {
                    format!("active({access},net)")
                } else {
                    format!("active({access})")
                }
            }
            None => "active".to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::super::{QAction, QArgs};
    use super::*;
    use alan_service_manager::PackageService;
    use clap::Parser;

    #[derive(Parser)]
    struct Cli {
        #[command(flatten)]
        q: QArgs,
    }

    #[tokio::test]
    async fn file_projection_is_opt_in_and_specific_to_mcp() {
        let args = ["q", "enable", "example", "--mcp2fs"];
        for option in ["--skills-only", "--allow-network", "--access=ro"] {
            assert!(Cli::try_parse_from(args.into_iter().chain([option])).is_err());
        }
        assert!(Cli::try_parse_from(["q", "enable", "example", "--allow-calls"]).is_err());
        assert!(matches!(
            Cli::try_parse_from(args.into_iter().chain(["--allow-calls"]))
                .unwrap()
                .q
                .action,
            QAction::Enable {
                mcp2fs: true,
                allow_calls: true,
                ..
            }
        ));
        let action = Cli::try_parse_from(args).unwrap().q.action;
        assert!(matches!(action, QAction::Enable { mcp2fs: true, .. }));
        let packages = PackageService::ephemeral().unwrap();
        let src = tempfile::tempdir().unwrap();
        std::fs::write(
            src.path().join("alan-package.toml"),
            r#"kind = "mcp"
description = "Test file projection"
[[mcps]]
id = "demo"
[mcps.transport]
type = "streamable_http"
url = "http://127.0.0.1:1/mcp"
"#,
        )
        .unwrap();
        super::super::run_with_service(
            &packages,
            QArgs {
                action: QAction::Install {
                    name: Some("example".into()),
                    catalog_only: true,
                    path: src.path().into(),
                },
            },
        )
        .await
        .unwrap();
        assert!(packages.root_binding("example").unwrap().is_none());
        super::super::run_with_service(&packages, QArgs { action })
            .await
            .unwrap();
        let binding = packages.root_binding("example").unwrap().unwrap();
        assert_eq!(binding.mode, RootBindingMode::Mcp2fs);
        assert_eq!(format_root_binding_label(Some(&binding)), "mcp2fs");
    }
}
