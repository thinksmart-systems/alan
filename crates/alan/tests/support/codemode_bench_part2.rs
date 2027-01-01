//! Scenarios S06–S10 for the deterministic Phase 1 `codemode` A/B benchmark.

use std::collections::{BTreeMap, BTreeSet};

use alan_agent_engine::tools::ToolContext;
use alan_tools::codemode::CodemodeTool;
use serde_json::{Value, json};

use super::codemode_bench::{BaselineRunner, BenchmarkRow, eval_scenario, extract_toml_str};

pub async fn s06_import_graph_hub_service_map(
    ctx: &ToolContext,
    cm: &CodemodeTool,
) -> BenchmarkRow {
    let js = r#"
        const files = await alan.ns.glob("**/*.rs", { path: "/mnt/project/src" });
        const fanIn: Record<string, number> = {};
        const modSvc: Record<string, string> = {};
        await Promise.all(files.map(async (p) => {
            const name = p.split("/").pop()!.replace(/\.rs$/, "");
            const text = await alan.ns.read(p);
            const svc = (text.match(/\/\/ @service:\s*(\S+)/) || [])[1] || "";
            modSvc[name] = svc;
            for (const m of text.matchAll(/^use crate::([a-z_]+);/gm)) {
                fanIn[m[1]] = (fanIn[m[1]] || 0) + 1;
            }
        }));
        const top3 = Object.entries(fanIn)
            .sort((a, b) => (b[1] - a[1]) || a[0].localeCompare(b[0]))
            .slice(0, 3);
        const cat = await alan.ns.list("/mnt/catalog");
        if (!cat.some(e => e.name === "services.json")) throw new Error("no services");
        const { services } = await alan.ns.readJson("/mnt/catalog/services.json");
        const svcMap = Object.fromEntries(services.map(s => [s.name, s.status]));
        return top3.map(([module, fan_in]) => ({
            module,
            fan_in,
            service: modSvc[module],
            status: svcMap[modSvc[module]],
        }));
    "#;
    let mut b = BaselineRunner::new(ctx);
    // Wave 1: independent discovery across /mnt/project/src and /mnt/catalog.
    b.next_wave();
    let files = b.glob_paths("**/*.rs", "/mnt/project/src").await;
    let cat = b.list_names("/mnt/catalog").await;
    assert!(cat.iter().any(|n| n == "services.json"));
    // Wave 2: read all discovered Rust sources and services.json in parallel.
    b.next_wave();
    let mut fan_in: BTreeMap<String, usize> = BTreeMap::new();
    let mut mod_svc: BTreeMap<String, String> = BTreeMap::new();
    for p in files {
        let name = p
            .rsplit('/')
            .next()
            .expect("file")
            .trim_end_matches(".rs")
            .to_string();
        let text = b.read_text(&p).await;
        for line in text.lines() {
            if let Some(svc) = line.strip_prefix("// @service: ") {
                mod_svc.insert(name.clone(), svc.trim().to_string());
            }
            if let Some(rest) = line.strip_prefix("use crate::")
                && let Some(dep) = rest.strip_suffix(';')
            {
                *fan_in.entry(dep.to_string()).or_insert(0) += 1;
            }
        }
    }
    let mut hubs: Vec<(String, usize)> = fan_in.into_iter().collect();
    hubs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    hubs.truncate(3);
    let svc_doc = b.read_json("/mnt/catalog/services.json").await;
    let svc_map: BTreeMap<&str, &str> = svc_doc["services"]
        .as_array()
        .expect("services")
        .iter()
        .map(|s| {
            (
                s["name"].as_str().expect("name"),
                s["status"].as_str().expect("status"),
            )
        })
        .collect();
    let out: Vec<Value> = hubs
        .into_iter()
        .map(|(module, count)| {
            let svc = &mod_svc[&module];
            json!({
                "module": module,
                "fan_in": count,
                "service": svc,
                "status": svc_map[svc.as_str()],
            })
        })
        .collect();
    eval_scenario(
        "S06_import_graph_hub_service_map",
        ctx,
        cm,
        js,
        b.finish(Value::Array(out)),
    )
    .await
}

pub async fn s07_branch_merge_readiness_gates(
    ctx: &ToolContext,
    cm: &CodemodeTool,
) -> BenchmarkRow {
    let js = r#"
        const dirs = await alan.ns.list("/mnt/branch");
        const metas = await Promise.all(
            dirs.map(d => alan.ns.readJson("/mnt/branch/" + d.name + "/meta.json"))
        );
        const open = metas.filter(m => m.status === "open").sort((a, b) => a.branch.localeCompare(b.branch));
        const diffs = await Promise.all(
            open.map(m => alan.ns.readJson("/mnt/branch/" + m.branch + "/diff.json"))
        );
        const ready = [];
        const blocked = [];
        for (let i = 0; i < open.length; i++) {
            const m = open[i];
            const contents = await Promise.all(diffs[i].files.map(f => alan.ns.read(f)));
            const blockers = contents.filter(c => c.includes("TODO(blocker)")).length;
            if (blockers > 0) {
                blocked.push({ branch: m.branch, reason: "blocker_todo" });
            } else {
                const rollout = await alan.ns.readJson(m.rollout_ref);
                if (rollout.tests_passed) ready.push(m.branch);
                else blocked.push({ branch: m.branch, reason: "tests_failed" });
            }
        }
        return { ready_branches: ready, blocked_branches: blocked };
    "#;
    let mut b = BaselineRunner::new(ctx);
    b.next_wave();
    let dirs = b.list_names("/mnt/branch").await;
    b.next_wave();
    let mut open = Vec::new();
    for d in dirs {
        let m = b.read_json(&format!("/mnt/branch/{d}/meta.json")).await;
        if m["status"] == "open" {
            open.push(m);
        }
    }
    open.sort_by(|a, b| a["branch"].as_str().cmp(&b["branch"].as_str()));
    // Wave 3: fetch each open branch's diff.json and rollout_ref in parallel (both known from meta.json).
    b.next_wave();
    let mut diffs = Vec::new();
    let mut rollouts = Vec::new();
    for m in &open {
        let br = m["branch"].as_str().expect("br");
        diffs.push(b.read_json(&format!("/mnt/branch/{br}/diff.json")).await);
        rollouts.push(b.read_json(m["rollout_ref"].as_str().expect("ref")).await);
    }
    // Wave 4: inspect all diff-touched source files in parallel and evaluate merge gates.
    b.next_wave();
    let mut ready = Vec::new();
    let mut blocked = Vec::new();
    for ((m, d), r) in open.iter().zip(&diffs).zip(&rollouts) {
        let mut has_blocker = false;
        for f in d["files"].as_array().expect("files") {
            let text = b.read_text(f.as_str().expect("f")).await;
            if text.contains("TODO(blocker)") {
                has_blocker = true;
            }
        }
        if has_blocker {
            blocked.push(json!({ "branch": m["branch"], "reason": "blocker_todo" }));
        } else if r["tests_passed"].as_bool() == Some(true) {
            ready.push(Value::String(m["branch"].as_str().expect("br").to_string()));
        } else {
            blocked.push(json!({ "branch": m["branch"], "reason": "tests_failed" }));
        }
    }
    blocked.sort_by(|a, b| a["branch"].as_str().cmp(&b["branch"].as_str()));
    eval_scenario(
        "S07_branch_merge_readiness_gates",
        ctx,
        cm,
        js,
        b.finish(json!({ "ready_branches": ready, "blocked_branches": blocked })),
    )
    .await
}

pub async fn s08_security_todo_incident_join(ctx: &ToolContext, cm: &CodemodeTool) -> BenchmarkRow {
    let js = r#"
        const hits = await alan.ns.grep("TODO\\(security\\)", { path: "/mnt/project/src" });
        const sources = await Promise.all(hits.map(h => alan.ns.read(h.path)));
        const incFiles = await alan.ns.list("/mnt/workstation/incidents");
        const incs = await Promise.all(
            incFiles.map(f => alan.ns.readJson("/mnt/workstation/incidents/" + f.name))
        );
        const byTicket = Object.fromEntries(incs.map(i => [i.ticket, i]));
        return hits.map((h, idx) => {
            const ticket = h.text.match(/SEC-\d+/)?.[0] ?? "";
            const nextFn = (sources[idx].match(/pub (?:async )?fn ([a-z0-9_]+)/) || ["", ""])[1];
            const inc = byTicket[ticket];
            return {
                ticket,
                file: h.path,
                line: h.line,
                first_fn: nextFn,
                status: inc.status,
                mitigated: inc.mitigated,
            };
        }).sort((a, b) => a.ticket.localeCompare(b.ticket));
    "#;
    let mut b = BaselineRunner::new(ctx);
    // Wave 1: independent grep for security TODOs and directory listing of incidents.
    b.next_wave();
    let hits = b
        .grep_matches(r"TODO\(security\)", "/mnt/project/src")
        .await;
    let inc_files = b.list_names("/mnt/workstation/incidents").await;
    // Wave 2: read matched source files and all incident JSON files in parallel.
    b.next_wave();
    let mut first_fns = Vec::new();
    for h in &hits {
        let src = b.read_text(h["path"].as_str().expect("path")).await;
        let fn_name = src
            .lines()
            .find_map(|line| {
                line.strip_prefix("pub async fn ")
                    .or_else(|| line.strip_prefix("pub fn "))
                    .and_then(|rest| rest.split('(').next())
                    .map(str::to_string)
            })
            .unwrap_or_default();
        first_fns.push(fn_name);
    }
    let mut by_ticket: BTreeMap<String, Value> = BTreeMap::new();
    for f in inc_files {
        let inc = b
            .read_json(&format!("/mnt/workstation/incidents/{f}"))
            .await;
        by_ticket.insert(inc["ticket"].as_str().expect("ticket").to_string(), inc);
    }
    let mut out: Vec<Value> = hits
        .iter()
        .zip(first_fns)
        .map(|(h, first_fn)| {
            let text = h["content"].as_str().expect("content");
            let ticket = text
                .split_whitespace()
                .find(|tok| tok.starts_with("SEC-"))
                .expect("ticket");
            let inc = &by_ticket[ticket];
            json!({
                "ticket": ticket,
                "file": h["path"].as_str().expect("path"),
                "line": h["line"].as_u64().expect("line"),
                "first_fn": first_fn,
                "status": inc["status"].as_str().expect("status"),
                "mitigated": inc["mitigated"].as_bool().expect("mitigated"),
            })
        })
        .collect();
    out.sort_by(|a, b| a["ticket"].as_str().cmp(&b["ticket"].as_str()));
    eval_scenario(
        "S08_security_todo_incident_join",
        ctx,
        cm,
        js,
        b.finish(Value::Array(out)),
    )
    .await
}

pub async fn s09_fileserver_mount_coverage_audit(
    ctx: &ToolContext,
    cm: &CodemodeTool,
) -> BenchmarkRow {
    let js = r#"
        const summary = await alan.ns.readJson("/mnt/catalog/summary.json");
        const [fsDoc, pkgDoc] = await Promise.all([
            alan.ns.readJson(summary.fileservers_doc),
            alan.ns.readJson(summary.packages_doc),
        ]);
        const registered = new Set(fsDoc.fileservers.map(f => f.id));
        const installed = (await alan.ns.list("/mnt/package/installed")).map(e => e.name);
        const fsPkgIds = pkgDoc.packages
            .filter(p => p.kind === "fileserver" && installed.includes(p.id))
            .map(p => p.id)
            .sort();
        const manifests = await Promise.all(
            fsPkgIds.map(id => alan.ns.readJson("/mnt/package/installed/" + id + "/manifest.json"))
        );
        const liveMounts = new Set((await alan.ns.list("/mnt")).map(e => "/mnt/" + e.name));
        return manifests.map(m => ({
            id: m.id,
            mount_path: m.mount_path,
            mounted_live: liveMounts.has(m.mount_path),
            catalog_registered: registered.has(m.id),
        }));
    "#;
    let mut b = BaselineRunner::new(ctx);
    // Wave 1: independent reads/listings across catalog summary, installed packages, and /mnt.
    b.next_wave();
    let summary = b.read_json("/mnt/catalog/summary.json").await;
    let installed: BTreeSet<String> = b
        .list_names("/mnt/package/installed")
        .await
        .into_iter()
        .collect();
    let live_mounts: BTreeSet<String> = b
        .list_names("/mnt")
        .await
        .into_iter()
        .map(|n| format!("/mnt/{n}"))
        .collect();
    // Wave 2: read catalog fileservers_doc and packages_doc in parallel.
    b.next_wave();
    let fs_doc = b
        .read_json(summary["fileservers_doc"].as_str().expect("fs"))
        .await;
    let pkg_doc = b
        .read_json(summary["packages_doc"].as_str().expect("pkg"))
        .await;
    let registered: BTreeSet<String> = fs_doc["fileservers"]
        .as_array()
        .expect("fs")
        .iter()
        .map(|f| f["id"].as_str().expect("id").to_string())
        .collect();
    let mut fs_ids: Vec<String> = pkg_doc["packages"]
        .as_array()
        .expect("pkgs")
        .iter()
        .filter(|p| p["kind"] == "fileserver")
        .map(|p| p["id"].as_str().expect("id").to_string())
        .filter(|id| installed.contains(id))
        .collect();
    fs_ids.sort();
    // Wave 3: read manifests for matched installed fileserver packages in parallel.
    b.next_wave();
    let mut manifests = Vec::new();
    for id in &fs_ids {
        manifests.push(
            b.read_json(&format!("/mnt/package/installed/{id}/manifest.json"))
                .await,
        );
    }
    let out: Vec<Value> = manifests
        .into_iter()
        .map(|m| {
            let id = m["id"].as_str().expect("id");
            let mp = m["mount_path"].as_str().expect("mp");
            json!({
                "id": id,
                "mount_path": mp,
                "mounted_live": live_mounts.contains(mp),
                "catalog_registered": registered.contains(id),
            })
        })
        .collect();
    eval_scenario(
        "S09_fileserver_mount_coverage_audit",
        ctx,
        cm,
        js,
        b.finish(Value::Array(out)),
    )
    .await
}

pub async fn s10_release_readiness_scorecard(ctx: &ToolContext, cm: &CodemodeTool) -> BenchmarkRow {
    let js = r#"
        const wsStatus = await alan.ns.readJson("/mnt/workstation/status.json");
        const [brMeta, cargo, metSum, catSum] = await Promise.all([
            alan.ns.readJson("/mnt/branch/" + wsStatus.release_branch + "/meta.json"),
            alan.ns.read(wsStatus.active_project + "/Cargo.toml"),
            alan.ns.readJson(wsStatus.metrics_index),
            alan.ns.readJson(wsStatus.catalog_index),
        ]);
        const [diff, rolloutList, wsDoc] = await Promise.all([
            alan.ns.readJson("/mnt/branch/" + brMeta.branch + "/diff.json"),
            alan.ns.list(metSum.rollouts_dir),
            alan.ns.readJson(catSum.workstreams_doc),
        ]);
        const [rollouts, touchedSources] = await Promise.all([
            Promise.all(rolloutList.map(e => alan.ns.readJson(metSum.rollouts_dir + "/" + e.name))),
            Promise.all(diff.files.map(f => alan.ns.read(f))),
        ]);
        const [roadmap, lock] = await Promise.all([
            alan.ns.read("/mnt/workstation/notes/roadmap.md"),
            alan.ns.readJson("/mnt/package/lock.json"),
        ]);
        const crateVersion = (cargo.match(/version\s*=\s*"([^"]+)"/) || ["", ""])[1];
        const passed = rollouts.filter(r => r.tests_passed).length;
        const checkedItems = roadmap.split("\n").filter(l => l.startsWith("- [x]")).length;
        const touchedClean = touchedSources.every(s => !s.includes("TODO(blocker)"));
        const openWs = wsDoc.workstreams.filter(w => w.state === "open").length;
        return {
            release_branch: brMeta.branch,
            crate_version: crateVersion,
            touched_files_clean: touchedClean,
            rollouts_passed: passed,
            rollouts_total: rollouts.length,
            locked_packages: Object.keys(lock.packages).length,
            open_workstreams: openWs,
            roadmap_checked: checkedItems,
        };
    "#;
    let mut b = BaselineRunner::new(ctx);
    // Wave 1: independent root status, roadmap, and package lock reads.
    b.next_wave();
    let ws_status = b.read_json("/mnt/workstation/status.json").await;
    let roadmap = b.read_text("/mnt/workstation/notes/roadmap.md").await;
    let lock = b.read_json("/mnt/package/lock.json").await;
    let rel_branch = ws_status["release_branch"].as_str().expect("rel");
    let active_proj = ws_status["active_project"].as_str().expect("proj");
    let met_idx = ws_status["metrics_index"].as_str().expect("met");
    let cat_idx = ws_status["catalog_index"].as_str().expect("cat");
    // Wave 2: branch metadata, project Cargo.toml, metrics index, and catalog index.
    b.next_wave();
    let br_meta = b
        .read_json(&format!("/mnt/branch/{rel_branch}/meta.json"))
        .await;
    let cargo = b.read_text(&format!("{active_proj}/Cargo.toml")).await;
    let met_sum = b.read_json(met_idx).await;
    let cat_sum = b.read_json(cat_idx).await;
    // Wave 3: branch diff, rollouts directory listing, and workstreams document.
    b.next_wave();
    let diff = b
        .read_json(&format!(
            "/mnt/branch/{}/diff.json",
            br_meta["branch"].as_str().expect("br")
        ))
        .await;
    let rollouts_dir = met_sum["rollouts_dir"].as_str().expect("rdir");
    let rollout_names = b.list_names(rollouts_dir).await;
    let ws_doc = b
        .read_json(cat_sum["workstreams_doc"].as_str().expect("wsdoc"))
        .await;
    // Wave 4: rollout JSONs and diff-touched source files in parallel.
    b.next_wave();
    let mut passed = 0usize;
    for name in &rollout_names {
        let r = b.read_json(&format!("{rollouts_dir}/{name}")).await;
        if r["tests_passed"].as_bool() == Some(true) {
            passed += 1;
        }
    }
    let mut touched_clean = true;
    for f in diff["files"].as_array().expect("files") {
        let s = b.read_text(f.as_str().expect("f")).await;
        if s.contains("TODO(blocker)") {
            touched_clean = false;
        }
    }
    let checked = roadmap.lines().filter(|l| l.starts_with("- [x]")).count();
    let open_ws = ws_doc["workstreams"]
        .as_array()
        .expect("ws")
        .iter()
        .filter(|w| w["state"] == "open")
        .count();
    eval_scenario(
        "S10_release_readiness_scorecard",
        ctx,
        cm,
        js,
        b.finish(json!({
            "release_branch": br_meta["branch"].as_str().expect("br"),
            "crate_version": extract_toml_str(&cargo, "version").unwrap_or_default(),
            "touched_files_clean": touched_clean,
            "rollouts_passed": passed,
            "rollouts_total": rollout_names.len(),
            "locked_packages": lock["packages"].as_object().expect("pkgs").len(),
            "open_workstreams": open_ws,
            "roadmap_checked": checked,
        })),
    )
    .await
}
