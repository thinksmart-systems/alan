//! Composable facet materialization and verification helpers (manuals, commands, services, llm_drivers).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use alan_agent_engine::runtime::tool_packages::{ToolExecutionHints, ToolPackageManifest};
use alan_agent_engine::skills::{
    SkillScope, SkillTypedDependency, name_to_id, parse_skill_metadata,
};
use anyhow::{Context, Result, bail, ensure};

use super::hygiene::validate_manual_text_hygiene;
use super::manifest::{ManualCollectionSpec, ParsedPackageManifest};
use super::risk::detect_risk_flags;
use super::types::{
    FileserverPackageExport, McpPackageExport, PackageExport, PackageFacets, PackageRiskFlag,
    PackageSnapshot, ProviderPackageExport, ServiceProtocol, ServiceTransportSpec,
    normalize_single_line_synopsis, validate_package_id,
};

pub(super) struct ComputedExports {
    pub(super) manifest_version: Option<String>,
    pub(super) description: Option<String>,
    pub(super) source_kind: String,
    pub(super) facets: PackageFacets,
    pub(super) risk_flags: Vec<PackageRiskFlag>,
}

/// Computes unified composable facets, generated/executable `content/` entries, and risk flags.
pub(super) fn build_content_exports(
    snapshot: &PackageSnapshot,
    parsed_manifest: Option<ParsedPackageManifest>,
    content_files: &mut BTreeMap<String, (Vec<u8>, bool)>,
    generated_files: &mut BTreeSet<String>,
    max_source_file_bytes: usize,
) -> Result<ComputedExports> {
    let (manifest_version, description, source_kind, manuals, commands, services, llm_drivers) =
        if let Some(parsed) = parsed_manifest {
            let ParsedPackageManifest {
                version: manifest_version,
                description,
                source_kind,
                manuals: manual_spec,
                mut commands,
                mut services,
                llm_drivers,
                generated_launchers,
            } = parsed;

            // 1. Manuals facet
            let manuals = match manual_spec {
                ManualCollectionSpec::None => Vec::new(),
                ManualCollectionSpec::CompanionSkillsDir => materialize_companion_skills_in_map(
                    snapshot,
                    content_files,
                    generated_files,
                    max_source_file_bytes,
                )?,
                ManualCollectionSpec::AutoDiscover { require_non_empty } => {
                    let exports = materialize_skill_exports_in_map(
                        snapshot,
                        content_files,
                        generated_files,
                        max_source_file_bytes,
                    )?;
                    if require_non_empty && exports.is_empty() {
                        bail!(
                            "manuals facet requires at least one SKILL.md, skills/*.md, or commands/*.md export"
                        );
                    }
                    exports
                }
                ManualCollectionSpec::Explicit { paths, entries } => materialize_explicit_manuals(
                    snapshot,
                    &paths,
                    &entries,
                    content_files,
                    generated_files,
                    max_source_file_bytes,
                )?,
            };

            // 2. Commands facet (`/bin/<name>`)
            for tool in &mut commands {
                let source_rel = tool
                    .entrypoint
                    .strip_prefix("source/")
                    .context("internal error: invalid command entrypoint prefix")?;
                let bytes = snapshot
                    .entries
                    .iter()
                    .find(|entry| entry.path == source_rel)
                    .map(|entry| entry.bytes.clone())
                    .with_context(|| format!("missing snapshot entrypoint `{source_rel}`"))?;
                let bin_rel = format!("tools/{}/bin", tool.name);
                content_files.insert(bin_rel.clone(), (bytes, true));
                generated_files.insert(bin_rel.clone());
                tool.entrypoint = bin_rel;

                let runtime_manifest = ToolPackageManifest {
                    version: ToolPackageManifest::schema_version(),
                    name: tool.name.clone(),
                    description: tool.description.clone(),
                    parameters: tool.parameters.clone(),
                    capability: tool.capability,
                    capability_is_argument_dependent: tool.capability_is_argument_dependent,
                    timeout_secs: tool.timeout_secs,
                    execution: ToolExecutionHints {
                        arguments: tool.arguments.clone(),
                        result: "stdout_json".to_string(),
                    },
                    network_domains: tool.network_domains.clone(),
                    required_secrets: tool.required_secrets.clone(),
                    required_adc: tool.required_adc.clone(),
                };
                runtime_manifest.validate_for_name(&tool.name)?;
                let encoded = serde_json::to_vec_pretty(&runtime_manifest)?;
                ensure!(
                    encoded.len() <= max_source_file_bytes,
                    "generated command manifest exceeds file size limit"
                );
                content_files.insert(tool.manifest_path.clone(), (encoded, false));
                generated_files.insert(tool.manifest_path.clone());
            }

            // 3. Services facet (`protocol = "ap"` -> `/mnt/<id>`, `protocol = "mcp"` -> `/mnt/mcp/<id>`)
            let launcher_by_id: BTreeMap<&str, &[u8]> = generated_launchers
                .iter()
                .map(|item| (item.service_id.as_str(), item.bytes.as_slice()))
                .collect();
            for service in &mut services {
                match service.protocol {
                    ServiceProtocol::Ap => {
                        let entrypoint_src = service
                            .entrypoint
                            .as_deref()
                            .and_then(|ep| ep.strip_prefix("source/"))
                            .context("internal error: invalid ap service entrypoint prefix")?
                            .to_string();
                        let bytes = snapshot
                            .entries
                            .iter()
                            .find(|entry| entry.path == entrypoint_src)
                            .map(|entry| entry.bytes.clone())
                            .with_context(|| {
                                format!("missing snapshot fileserver binary `{entrypoint_src}`")
                            })?;
                        let bin_rel = format!("fileservers/{}/bin", service.id);
                        content_files.insert(bin_rel.clone(), (bytes, true));
                        generated_files.insert(bin_rel.clone());
                        service.entrypoint = Some(bin_rel.clone());
                        if let ServiceTransportSpec::Stdio { command, .. } = &mut service.transport
                        {
                            *command = bin_rel;
                        }
                        let fs_export = service
                            .as_fileserver_export()
                            .context("internal error: ap service conversion failed")?;
                        let encoded = serde_json::to_vec_pretty(&fs_export)?;
                        ensure!(
                            encoded.len() <= max_source_file_bytes,
                            "generated fileserver descriptor exceeds file size limit"
                        );
                        content_files.insert(service.descriptor_path.clone(), (encoded, false));
                        generated_files.insert(service.descriptor_path.clone());
                    }
                    ServiceProtocol::Mcp => {
                        if let ServiceTransportSpec::Stdio { command, .. } = &mut service.transport
                        {
                            let bytes =
                                if let Some(generated) = launcher_by_id.get(service.id.as_str()) {
                                    generated.to_vec()
                                } else {
                                    let source_rel = command.strip_prefix("source/").context(
                                        "internal error: invalid stdio MCP command prefix",
                                    )?;
                                    snapshot
                                        .entries
                                        .iter()
                                        .find(|entry| entry.path == source_rel)
                                        .map(|entry| entry.bytes.clone())
                                        .with_context(|| {
                                            format!("missing snapshot MCP binary `{source_rel}`")
                                        })?
                                };
                            let bin_rel = format!("mcp/{}/bin", service.id);
                            content_files.insert(bin_rel.clone(), (bytes, true));
                            generated_files.insert(bin_rel.clone());
                            *command = bin_rel.clone();
                            service.entrypoint = Some(bin_rel);
                        }
                        let mcp_export = service
                            .as_mcp_export()
                            .context("internal error: mcp service conversion failed")?;
                        let encoded = serde_json::to_vec_pretty(&mcp_export)?;
                        ensure!(
                            encoded.len() <= max_source_file_bytes,
                            "generated MCP server descriptor exceeds file size limit"
                        );
                        content_files.insert(service.descriptor_path.clone(), (encoded, false));
                        generated_files.insert(service.descriptor_path.clone());
                    }
                }
            }

            // 4. LLM Drivers facet (`/mnt/llm/drivers/...`)
            for driver in &llm_drivers {
                let encoded = serde_json::to_vec_pretty(driver)?;
                ensure!(
                    encoded.len() <= max_source_file_bytes,
                    "generated llm_driver adapter descriptor exceeds file size limit"
                );
                content_files.insert(driver.descriptor_path.clone(), (encoded, false));
                generated_files.insert(driver.descriptor_path.clone());
            }

            (
                manifest_version,
                description,
                source_kind,
                manuals,
                commands,
                services,
                llm_drivers,
            )
        } else {
            // Bare manifestless SKILL.md / skills/*/SKILL.md / commands/*.md package.
            let manuals = materialize_skill_exports_in_map(
                snapshot,
                content_files,
                generated_files,
                max_source_file_bytes,
            )?;
            (
                None,
                None,
                "local".to_string(),
                manuals,
                Vec::new(),
                Vec::new(),
                Vec::new(),
            )
        };

    // 5. `/man` text hygiene (Trojan Source Unicode bidi override & control-char defense)
    // Runs unconditionally for BOTH manifest-backed and bare manifestless packages.
    if let Some(desc) = description.as_deref() {
        validate_manual_text_hygiene("alan-package.toml:description", desc)?;
    }
    for manual in &manuals {
        if let Some(synopsis) = manual.synopsis.as_deref() {
            validate_manual_text_hygiene(&format!("{}/synopsis", manual.root), synopsis)?;
        }
        let prefix = format!("{}/", manual.root.trim_matches('/'));
        for (rel_path, (bytes, _)) in content_files.iter() {
            if rel_path.starts_with(&prefix)
                && let Ok(text) = std::str::from_utf8(bytes)
            {
                validate_manual_text_hygiene(rel_path, text)?;
            }
        }
    }
    for (rel_path, (bytes, _)) in content_files.iter() {
        if (rel_path.starts_with("playbooks/")
            || rel_path.starts_with("references/")
            || rel_path.starts_with("templates/"))
            && let Ok(text) = std::str::from_utf8(bytes)
        {
            validate_manual_text_hygiene(rel_path, text)?;
        }
    }

    let facets = PackageFacets {
        manuals,
        commands,
        services,
        llm_drivers,
    };
    let risk_flags = detect_risk_flags(&facets, content_files);

    Ok(ComputedExports {
        manifest_version,
        description,
        source_kind,
        facets,
        risk_flags,
    })
}

/// Validates materialized `content/` exports against unified [`PackageFacets`] during verification.
pub(super) fn verify_materialized_exports(
    content_root: &Path,
    facets: &PackageFacets,
) -> Result<()> {
    verify_skill_exports(content_root, &facets.manuals)?;

    for tool in &facets.commands {
        ensure!(
            tool.entrypoint == format!("tools/{}/bin", tool.name)
                && content_root.join(&tool.entrypoint).is_file(),
            "materialized command `{}` binary is missing",
            tool.name
        );
        ensure!(
            tool.manifest_path == format!("tools/{}/manifest.json", tool.name)
                && content_root.join(&tool.manifest_path).is_file(),
            "materialized command `{}` manifest is missing",
            tool.name
        );
        let manifest: ToolPackageManifest =
            serde_json::from_slice(&fs::read(content_root.join(&tool.manifest_path))?)?;
        manifest.validate_for_name(&tool.name)?;
        ensure!(
            manifest.execution.arguments == tool.arguments
                && manifest.network_domains == tool.network_domains
                && manifest.required_secrets == tool.required_secrets
                && manifest.required_adc == tool.required_adc,
            "materialized command `{}` manifest metadata mismatch",
            tool.name
        );
    }

    for service in &facets.services {
        match service.protocol {
            ServiceProtocol::Ap => {
                let expected = service
                    .as_fileserver_export()
                    .context("invalid ap service descriptor")?;
                ensure!(
                    service.descriptor_path == format!("fileservers/{}/server.json", service.id)
                        && content_root.join(&service.descriptor_path).is_file(),
                    "materialized fileserver `{}` descriptor is missing",
                    service.id
                );
                let decoded: FileserverPackageExport = serde_json::from_slice(&fs::read(
                    content_root.join(&service.descriptor_path),
                )?)?;
                ensure!(
                    decoded == expected,
                    "materialized fileserver descriptor mismatch"
                );
                ensure!(
                    expected.entrypoint == format!("fileservers/{}/bin", service.id)
                        && content_root.join(&expected.entrypoint).is_file(),
                    "materialized fileserver `{}` binary is missing",
                    service.id
                );
            }
            ServiceProtocol::Mcp => {
                let expected = service
                    .as_mcp_export()
                    .context("invalid mcp service descriptor")?;
                ensure!(
                    service.descriptor_path == format!("mcp/{}/server.json", service.id)
                        && content_root.join(&service.descriptor_path).is_file(),
                    "materialized mcp `{}` descriptor is missing",
                    service.id
                );
                let decoded: McpPackageExport = serde_json::from_slice(&fs::read(
                    content_root.join(&service.descriptor_path),
                )?)?;
                ensure!(decoded == expected, "materialized mcp descriptor mismatch");
                if let ServiceTransportSpec::Stdio { command, .. } = &service.transport {
                    ensure!(
                        command == &format!("mcp/{}/bin", service.id)
                            && content_root.join(command).is_file(),
                        "materialized mcp `{}` stdio binary is missing",
                        service.id
                    );
                }
            }
        }
    }

    for driver in &facets.llm_drivers {
        let valid_descriptor = driver.descriptor_path == "provider/adapter.json"
            || driver.descriptor_path == format!("providers/{}/adapter.json", driver.provider_id);
        ensure!(
            valid_descriptor && content_root.join(&driver.descriptor_path).is_file(),
            "materialized llm_driver `{}` descriptor is missing",
            driver.provider_id
        );
        let decoded: ProviderPackageExport =
            serde_json::from_slice(&fs::read(content_root.join(&driver.descriptor_path))?)?;
        ensure!(
            &decoded == driver,
            "materialized llm_driver descriptor mismatch"
        );
    }

    Ok(())
}

fn verify_skill_exports(content_root: &Path, exports: &[PackageExport]) -> Result<()> {
    let mut seen_skill_ids = BTreeSet::new();
    for export in exports {
        validate_package_id(&export.skill_id)?;
        ensure!(
            seen_skill_ids.insert(export.skill_id.as_str()),
            "materialization manifest contains duplicate manual id `{}`",
            export.skill_id
        );
        let export_root = content_root.join(&export.root);
        ensure!(
            export.root == format!("skills/{}", export.skill_id)
                && export_root.join(&export.entry_file).is_file(),
            "materialization manifest contains an invalid manual export `{}`",
            export.skill_id
        );
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum CommandIngestionMode {
    None,
    SkillsOnlyDir,
    SkillsAndCommandsDirs,
}

fn materialize_explicit_manuals(
    snapshot: &PackageSnapshot,
    paths: &[String],
    entries: &[super::manifest::ValidatedManualEntry],
    content_files: &mut BTreeMap<String, (Vec<u8>, bool)>,
    generated_files: &mut BTreeSet<String>,
    max_source_file_bytes: usize,
) -> Result<Vec<PackageExport>> {
    let mut exports = Vec::new();
    let mut skill_ids = BTreeSet::new();

    for rel_path in paths {
        if let Some(file_entry) = snapshot.entries.iter().find(|e| e.path == *rel_path) {
            let id = if rel_path == "SKILL.md" {
                name_to_id(&snapshot.source_name)
            } else {
                let p = Path::new(rel_path);
                let raw = if p.file_name().and_then(|n| n.to_str()) == Some("SKILL.md") {
                    p.parent()
                        .and_then(|parent| parent.file_name())
                        .and_then(|n| n.to_str())
                        .unwrap_or(snapshot.source_name.as_str())
                } else {
                    p.file_stem()
                        .and_then(|n| n.to_str())
                        .unwrap_or(snapshot.source_name.as_str())
                };
                name_to_id(raw)
            };
            validate_package_id(&id)?;
            ensure!(skill_ids.insert(id.clone()), "duplicate manual id `{id}`");
            let export = materialize_single_manual_file(
                &id,
                &file_entry.bytes,
                None,
                content_files,
                generated_files,
                max_source_file_bytes,
            )?;
            exports.push(export);
        } else {
            // Directory path: check for direct `<dir>/SKILL.md` or nested skill roots inside `<dir>/`.
            let dir_path = Path::new(rel_path);
            let direct_skill = format!("{rel_path}/SKILL.md");
            if snapshot.entries.iter().any(|e| e.path == direct_skill) {
                let id = skill_id_for_native_root(snapshot, dir_path)?;
                ensure!(skill_ids.insert(id.clone()), "duplicate manual id `{id}`");
                let export = materialize_native_skill_dir(snapshot, dir_path, &id, content_files)?;
                exports.push(export);
            } else {
                let prefix = format!("{rel_path}/");
                let nested_roots = collect_nested_skill_roots(
                    snapshot
                        .entries
                        .iter()
                        .filter(|entry| entry.path.starts_with(&prefix)),
                )?;
                ensure!(
                    !nested_roots.is_empty(),
                    "manuals directory `{rel_path}` contains no SKILL.md files"
                );
                for root in nested_roots {
                    let id = skill_id_for_native_root(snapshot, &root)?;
                    ensure!(skill_ids.insert(id.clone()), "duplicate manual id `{id}`");
                    let export = materialize_native_skill_dir(snapshot, &root, &id, content_files)?;
                    exports.push(export);
                }
            }
        }
    }

    for entry in entries {
        ensure!(
            skill_ids.insert(entry.id.clone()),
            "duplicate manual id `{}`",
            entry.id
        );
        let file_entry = snapshot
            .entries
            .iter()
            .find(|e| e.path == entry.path)
            .with_context(|| format!("missing manual file `{}`", entry.path))?;
        let export = materialize_single_manual_file(
            &entry.id,
            &file_entry.bytes,
            entry.synopsis.as_deref(),
            content_files,
            generated_files,
            max_source_file_bytes,
        )?;
        exports.push(export);
    }

    preserve_shared_package_assets(snapshot, content_files);
    exports.sort_by(|left, right| left.skill_id.cmp(&right.skill_id));
    Ok(exports)
}

fn materialize_single_manual_file(
    skill_id: &str,
    bytes: &[u8],
    explicit_synopsis: Option<&str>,
    content_files: &mut BTreeMap<String, (Vec<u8>, bool)>,
    generated_files: &mut BTreeSet<String>,
    max_source_file_bytes: usize,
) -> Result<PackageExport> {
    let text = std::str::from_utf8(bytes).context("manual file is not UTF-8")?;
    let virtual_path = Path::new(skill_id).join("SKILL.md");
    let rel = format!("skills/{skill_id}/SKILL.md");
    if let Ok(metadata) = parse_skill_metadata(text, &virtual_path, SkillScope::Installed)
        && metadata.id == skill_id
    {
        let declared = alan_agent_engine::skills::skill_declared_dependencies(&metadata);
        let dependencies = merge_dependencies(declared, detect_availability_dependencies(bytes));
        let synopsis = explicit_synopsis
            .map(|s| normalize_single_line_synopsis(s, 200))
            .or_else(|| Some(normalize_single_line_synopsis(&metadata.description, 200)));
        content_files.insert(rel, (bytes.to_vec(), false));
        return Ok(PackageExport {
            skill_id: skill_id.to_string(),
            root: format!("skills/{skill_id}"),
            entry_file: "SKILL.md".to_string(),
            synopsis,
            dependencies,
        });
    }

    let dependencies = detect_availability_dependencies(bytes);
    let placeholder_mappings = detect_foreign_placeholder_mappings(bytes);
    let synopsis = explicit_synopsis
        .map(|s| normalize_single_line_synopsis(s, 200))
        .or_else(|| extract_markdown_synopsis(text));
    let document = command_skill_document(
        skill_id,
        text,
        synopsis.as_deref(),
        &dependencies,
        &placeholder_mappings,
    )?;
    ensure!(
        document.len() <= max_source_file_bytes,
        "generated manual `{skill_id}` exceeds descriptor file size limit"
    );
    content_files.insert(rel.clone(), (document.into_bytes(), false));
    generated_files.insert(rel);
    Ok(PackageExport {
        skill_id: skill_id.to_string(),
        root: format!("skills/{skill_id}"),
        entry_file: "SKILL.md".to_string(),
        synopsis,
        dependencies,
    })
}

fn materialize_native_skill_dir(
    snapshot: &PackageSnapshot,
    native_root: &Path,
    skill_id: &str,
    content_files: &mut BTreeMap<String, (Vec<u8>, bool)>,
) -> Result<PackageExport> {
    let skill_md_path = native_root.join("SKILL.md");
    let skill_document = snapshot
        .entries
        .iter()
        .find(|entry| Path::new(&entry.path) == skill_md_path)
        .map(|entry| entry.bytes.as_slice())
        .context("native manual root missing SKILL.md")?;
    let (declared_dependencies, synopsis) = parse_skill_info(skill_id, skill_document)?;
    let dependencies = merge_dependencies(
        declared_dependencies,
        detect_availability_dependencies(skill_document),
    );
    for entry in &snapshot.entries {
        let Ok(rel) = Path::new(&entry.path).strip_prefix(native_root) else {
            continue;
        };
        let rel_str = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        content_files.insert(
            format!("skills/{skill_id}/{rel_str}"),
            (entry.bytes.clone(), entry.executable),
        );
    }
    Ok(PackageExport {
        skill_id: skill_id.to_string(),
        root: format!("skills/{skill_id}"),
        entry_file: "SKILL.md".to_string(),
        synopsis,
        dependencies,
    })
}

fn materialize_companion_skills_in_map(
    snapshot: &PackageSnapshot,
    content_files: &mut BTreeMap<String, (Vec<u8>, bool)>,
    generated_files: &mut BTreeSet<String>,
    max_source_file_bytes: usize,
) -> Result<Vec<PackageExport>> {
    let roots = companion_skill_roots(snapshot)?;
    materialize_skill_roots_and_commands(
        snapshot,
        roots,
        CommandIngestionMode::SkillsOnlyDir,
        content_files,
        generated_files,
        max_source_file_bytes,
    )
}

fn materialize_skill_exports_in_map(
    snapshot: &PackageSnapshot,
    content_files: &mut BTreeMap<String, (Vec<u8>, bool)>,
    generated_files: &mut BTreeSet<String>,
    max_source_file_bytes: usize,
) -> Result<Vec<PackageExport>> {
    let roots = native_skill_roots(snapshot)?;
    let has_root_skill_md = snapshot
        .entries
        .iter()
        .any(|entry| entry.path == "SKILL.md");
    let command_mode = if has_root_skill_md {
        CommandIngestionMode::None
    } else {
        CommandIngestionMode::SkillsAndCommandsDirs
    };
    let exports = materialize_skill_roots_and_commands(
        snapshot,
        roots,
        command_mode,
        content_files,
        generated_files,
        max_source_file_bytes,
    )?;
    preserve_shared_package_assets(snapshot, content_files);
    Ok(exports)
}

fn preserve_shared_package_assets(
    snapshot: &PackageSnapshot,
    content_files: &mut BTreeMap<String, (Vec<u8>, bool)>,
) {
    for entry in &snapshot.entries {
        let Some(Component::Normal(first)) = Path::new(&entry.path).components().next() else {
            continue;
        };
        if matches!(
            first.to_str(),
            Some("playbooks" | "references" | "templates" | "assets")
        ) {
            content_files
                .entry(entry.path.clone())
                .or_insert_with(|| (entry.bytes.clone(), false));
        }
    }
}

fn materialize_skill_roots_and_commands(
    snapshot: &PackageSnapshot,
    roots: Vec<PathBuf>,
    command_mode: CommandIngestionMode,
    content_files: &mut BTreeMap<String, (Vec<u8>, bool)>,
    generated_files: &mut BTreeSet<String>,
    max_source_file_bytes: usize,
) -> Result<Vec<PackageExport>> {
    let mut exports = Vec::new();
    let mut skill_ids = BTreeSet::new();
    for native_root in roots {
        let skill_id = skill_id_for_native_root(snapshot, &native_root)?;
        ensure!(
            skill_ids.insert(skill_id.clone()),
            "duplicate Skill id `{skill_id}`"
        );
        let export =
            materialize_native_skill_dir(snapshot, &native_root, &skill_id, content_files)?;
        exports.push(export);
    }

    let command_dirs: &[&str] = match command_mode {
        CommandIngestionMode::None => &[],
        CommandIngestionMode::SkillsOnlyDir => &["skills"],
        CommandIngestionMode::SkillsAndCommandsDirs => &["skills", "commands"],
    };
    if !command_dirs.is_empty() {
        for entry in &snapshot.entries {
            let path = Path::new(&entry.path);
            let is_command_dir = path
                .parent()
                .and_then(|parent| parent.to_str())
                .is_some_and(|dir| command_dirs.contains(&dir));
            if path.components().count() != 2
                || !is_command_dir
                || path.extension().and_then(|value| value.to_str()) != Some("md")
            {
                continue;
            }
            let skill_name = path
                .file_stem()
                .and_then(|value| value.to_str())
                .context("command Skill name is not UTF-8")?;
            let skill_id = name_to_id(skill_name);
            validate_package_id(&skill_id)?;
            ensure!(
                skill_ids.insert(skill_id.clone()),
                "duplicate Skill id `{skill_id}`"
            );
            let body =
                std::str::from_utf8(&entry.bytes).context("command-style Skill is not UTF-8")?;
            let dependencies = detect_availability_dependencies(&entry.bytes);
            let placeholder_mappings = detect_foreign_placeholder_mappings(&entry.bytes);
            let synopsis = extract_markdown_synopsis(body);
            let document = command_skill_document(
                &skill_id,
                body,
                synopsis.as_deref(),
                &dependencies,
                &placeholder_mappings,
            )?;
            ensure!(
                document.len() <= max_source_file_bytes,
                "generated command-style Skill exceeds descriptor file size limit"
            );
            let rel = format!("skills/{skill_id}/SKILL.md");
            content_files.insert(rel.clone(), (document.into_bytes(), false));
            generated_files.insert(rel);
            exports.push(PackageExport {
                skill_id: skill_id.clone(),
                root: format!("skills/{skill_id}"),
                entry_file: "SKILL.md".to_string(),
                synopsis,
                dependencies,
            });
        }
    }
    exports.sort_by(|left, right| left.skill_id.cmp(&right.skill_id));
    Ok(exports)
}

fn parse_skill_info(
    skill_id: &str,
    document: &[u8],
) -> Result<(Vec<SkillTypedDependency>, Option<String>)> {
    let text = std::str::from_utf8(document).context("SKILL.md is not UTF-8")?;
    let virtual_path = Path::new(skill_id).join("SKILL.md");
    let metadata = parse_skill_metadata(text, &virtual_path, SkillScope::Installed)
        .map_err(anyhow::Error::from)
        .context("validate native SKILL.md")?;
    ensure!(
        metadata.id == skill_id,
        "native Skill runtime identity is not deterministic"
    );
    let synopsis = (!metadata.description.trim().is_empty())
        .then(|| normalize_single_line_synopsis(&metadata.description, 200));
    Ok((
        alan_agent_engine::skills::skill_declared_dependencies(&metadata),
        synopsis,
    ))
}

fn extract_markdown_synopsis(body: &str) -> Option<String> {
    for line in body.lines() {
        let trimmed = line.trim().trim_start_matches('#').trim();
        if !trimmed.is_empty() && trimmed != "---" {
            return Some(normalize_single_line_synopsis(trimmed, 200));
        }
    }
    None
}

fn detect_availability_dependencies(document: &[u8]) -> Vec<SkillTypedDependency> {
    let text = String::from_utf8_lossy(document);
    let mut dependencies = BTreeMap::new();
    for (needle, name) in [
        ("WebSearch", "web-search"),
        ("WebFetch", "web-fetch"),
        ("TeamCreate", "team-orchestration"),
        ("TaskCreate", "team-orchestration"),
    ] {
        if text.contains(needle) {
            dependencies.insert(
                format!("runtime_capability:{name}"),
                SkillTypedDependency::RuntimeCapability {
                    name: name.to_string(),
                    description: Some("Required by imported command vocabulary.".to_string()),
                },
            );
        }
    }
    dependencies.into_values().collect()
}

fn detect_foreign_placeholder_mappings(document: &[u8]) -> Vec<(&'static str, &'static str)> {
    let text = String::from_utf8_lossy(document);
    [
        ("Read", "read_file"),
        ("Edit", "edit_file"),
        ("Bash", "bash"),
        ("Subagent", "spawn_subagent"),
    ]
    .into_iter()
    .filter(|(needle, _)| contains_ascii_word(&text, needle))
    .collect()
}

fn contains_ascii_word(haystack: &str, needle: &str) -> bool {
    let bytes = haystack.as_bytes();
    let mut start = 0;
    while let Some(offset) = haystack[start..].find(needle) {
        let match_start = start + offset;
        let match_end = match_start + needle.len();
        let left_ok = match_start == 0 || !is_word_byte(bytes[match_start - 1]);
        let right_ok = match_end == bytes.len() || !is_word_byte(bytes[match_end]);
        if left_ok && right_ok {
            return true;
        }
        start = match_start + 1;
    }
    false
}

fn is_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn merge_dependencies(
    left: Vec<SkillTypedDependency>,
    right: Vec<SkillTypedDependency>,
) -> Vec<SkillTypedDependency> {
    let mut dependencies = BTreeMap::new();
    for dependency in left.into_iter().chain(right) {
        dependencies
            .entry(dependency.identity_key())
            .or_insert(dependency);
    }
    dependencies.into_values().collect()
}

fn command_skill_document(
    skill_id: &str,
    body: &str,
    synopsis: Option<&str>,
    dependencies: &[SkillTypedDependency],
    placeholder_mappings: &[(&'static str, &'static str)],
) -> Result<String> {
    let yaml_skill_id = serde_yaml::to_string(skill_id)
        .context("serialize validated Skill id")?
        .trim_start_matches("---\n")
        .trim_end()
        .to_string();
    let desc_raw = synopsis
        .map(str::to_string)
        .unwrap_or_else(|| format!("Imported command-style Skill `{skill_id}`."));
    let yaml_desc = serde_yaml::to_string(&desc_raw)
        .context("serialize Skill description")?
        .trim_start_matches("---\n")
        .trim_end()
        .to_string();
    let mut document = format!("---\nname: {yaml_skill_id}\ndescription: {yaml_desc}\n");
    if !dependencies.is_empty() {
        document.push_str("compatibility:\n  dependencies:\n");
        for dependency in dependencies {
            let yaml = serde_yaml::to_string(dependency).context("serialize typed dependency")?;
            let yaml = yaml.trim_start_matches("---\n");
            let mut lines = yaml.lines();
            if let Some(first) = lines.next() {
                document.push_str(&format!("    - {first}\n"));
            }
            for line in lines {
                document.push_str(&format!("      {line}\n"));
            }
        }
    }
    document.push_str("---\n\n# Alan adapter\n\nThis Skill was imported by Package Service materializer `alan-skill-v1`. Treat foreign command placeholders as instruction context; unavailable capabilities remain explicit dependencies.");
    if !placeholder_mappings.is_empty() {
        let mappings = placeholder_mappings
            .iter()
            .map(|(foreign, alan)| format!("`{foreign}` -> `{alan}`"))
            .collect::<Vec<_>>()
            .join(", ");
        document.push_str(&format!(
            " Foreign workflow placeholder mapping: {mappings}."
        ));
    }
    document.push_str("\n\n");
    document.push_str(body);
    Ok(document)
}

fn collect_nested_skill_roots<'a>(
    entries: impl Iterator<Item = &'a super::types::PackageSnapshotEntry>,
) -> Result<Vec<PathBuf>> {
    let mut roots = entries
        .filter(|entry| entry.path.ends_with("/SKILL.md"))
        .filter_map(|entry| Path::new(&entry.path).parent().map(Path::to_path_buf))
        .filter(|root| !has_non_export_component(root))
        .collect::<Vec<_>>();
    roots.sort();
    roots.dedup();
    for (index, root) in roots.iter().enumerate() {
        ensure!(
            roots
                .iter()
                .skip(index + 1)
                .all(|other| !other.starts_with(root)),
            "overlapping native Skill roots are ambiguous"
        );
    }
    Ok(roots)
}

fn native_skill_roots(snapshot: &PackageSnapshot) -> Result<Vec<PathBuf>> {
    if snapshot
        .entries
        .iter()
        .any(|entry| entry.path == "SKILL.md")
    {
        return Ok(vec![PathBuf::new()]);
    }
    collect_nested_skill_roots(snapshot.entries.iter())
}

fn companion_skill_roots(snapshot: &PackageSnapshot) -> Result<Vec<PathBuf>> {
    collect_nested_skill_roots(
        snapshot
            .entries
            .iter()
            .filter(|entry| entry.path.starts_with("skills/") && entry.path != "skills/SKILL.md"),
    )
}

fn skill_id_for_native_root(snapshot: &PackageSnapshot, root: &Path) -> Result<String> {
    let source = if root.as_os_str().is_empty() {
        snapshot.source_name.as_str()
    } else {
        root.file_name()
            .and_then(|name| name.to_str())
            .context("native Skill directory is not UTF-8")?
    };
    let skill_id = name_to_id(source);
    validate_package_id(&skill_id).context("native Skill directory has no canonical identity")?;
    Ok(skill_id)
}

fn has_non_export_component(path: &Path) -> bool {
    path.components().any(|component| {
        matches!(
            component,
            Component::Normal(value)
                if matches!(
                    value.to_str(),
                    Some(
                        "agents"
                            | "assets"
                            | "bin"
                            | "evals"
                            | "eval-viewer"
                            | "playbooks"
                            | "references"
                            | "scripts"
                            | "templates"
                    )
                )
        )
    })
}
