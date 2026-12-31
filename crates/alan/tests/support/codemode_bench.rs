//! Deterministic 10-scenario A/B benchmark harness comparing discrete read-only
//! tools (`list_dir`/`read_file`/`glob`/`grep`) against single-turn `codemode`
//! running through the real OS-confined `alan __codemode-worker` binary.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use alan_agent_engine::Config;
use alan_agent_engine::tools::{
    Tool, ToolContext, ToolExecutionBinding, ToolExecutionObservations,
};
use alan_tools::codemode::{CodemodeTool, WORKER_SUBCOMMAND_ARG};
use alan_tools::{GlobTool, GrepTool, ListDirTool, ReadFileTool};
use serde_json::{Value, json};

use super::codemode_bench_fixtures::build_benchmark_namespace;
use super::codemode_bench_part2::{
    s06_import_graph_hub_service_map, s07_branch_merge_readiness_gates,
    s08_security_todo_incident_join, s09_fileserver_mount_coverage_audit,
    s10_release_readiness_scorecard,
};

/// Measured A/B outcome for one benchmark scenario.
#[derive(Debug, Clone)]
pub struct BenchmarkRow {
    pub id: &'static str,
    pub baseline_turns: usize,
    pub baseline_calls: usize,
    pub baseline_tape_bytes: usize,
    pub codemode_turns: usize,
    pub codemode_tape_bytes: usize,
    pub codemode_ap_calls: u64,
    pub codemode_bytes_read: u64,
    pub codemode_elapsed_ms: u64,
    pub parity_ok: bool,
}

/// Aggregate report across all 10 scenarios.
#[derive(Debug, Clone)]
pub struct BenchmarkReport {
    pub rows: Vec<BenchmarkRow>,
    pub total_baseline_turns: usize,
    pub total_codemode_turns: usize,
    pub total_baseline_bytes: usize,
    pub total_codemode_bytes: usize,
    pub turn_reduction_pct: f64,
    pub byte_reduction_pct: f64,
    pub exact_parity_count: usize,
}

pub(super) struct BaselineRunner<'a> {
    ctx: &'a ToolContext,
    turns: usize,
    calls: usize,
    tape_bytes: usize,
}

impl<'a> BaselineRunner<'a> {
    pub(super) fn new(ctx: &'a ToolContext) -> Self {
        Self {
            ctx,
            turns: 0,
            calls: 0,
            tape_bytes: 0,
        }
    }

    pub(super) fn next_wave(&mut self) {
        self.turns += 1;
    }

    async fn call(&mut self, tool: &dyn Tool, args: Value) -> Value {
        let request_bytes = serde_json::to_vec(&json!({
            "name": tool.name(),
            "arguments": &args,
        }))
        .expect("serialize request")
        .len();
        let result = tool
            .execute(args, self.ctx)
            .await
            .expect("baseline tool call succeeded");
        self.calls += 1;
        let response_bytes = serde_json::to_vec(&result).expect("serialize result").len();
        self.tape_bytes += request_bytes + response_bytes;
        result
    }

    pub(super) async fn list_names(&mut self, path: &str) -> Vec<String> {
        let res = self
            .call(&ListDirTool::new(), json!({ "path": path }))
            .await;
        res["entries"]
            .as_array()
            .expect("list_dir entries")
            .iter()
            .map(|e| e["name"].as_str().expect("entry name").to_string())
            .collect()
    }

    pub(super) async fn read_text(&mut self, path: &str) -> String {
        let res = self
            .call(&ReadFileTool::new(), json!({ "path": path }))
            .await;
        strip_line_numbers(res["content"].as_str().expect("read_file content"))
    }

    pub(super) async fn read_slice(&mut self, path: &str, offset: usize, limit: usize) -> String {
        let res = self
            .call(
                &ReadFileTool::new(),
                json!({ "path": path, "offset": offset, "limit": limit }),
            )
            .await;
        strip_line_numbers(res["content"].as_str().expect("read_file content"))
    }

    pub(super) async fn read_json(&mut self, path: &str) -> Value {
        let text = self.read_text(path).await;
        serde_json::from_str(&text).expect("parse json file")
    }

    pub(super) async fn glob_paths(&mut self, pattern: &str, path: &str) -> Vec<String> {
        let res = self
            .call(
                &GlobTool::new(),
                json!({ "pattern": pattern, "path": path }),
            )
            .await;
        res["matches"]
            .as_array()
            .expect("glob matches")
            .iter()
            .map(|v| v.as_str().expect("glob path").to_string())
            .collect()
    }

    pub(super) async fn grep_matches(&mut self, pattern: &str, path: &str) -> Vec<Value> {
        let res = self
            .call(
                &GrepTool::new(),
                json!({ "pattern": pattern, "path": path, "case_sensitive": true }),
            )
            .await;
        res["matches"].as_array().expect("grep matches").clone()
    }

    pub(super) fn finish(self, answer: Value) -> (Value, usize, usize, usize) {
        (answer, self.turns, self.calls, self.tape_bytes)
    }
}

fn strip_line_numbers(numbered: &str) -> String {
    numbered
        .lines()
        .map(|line| line.split_once("| ").map_or(line, |(_, rest)| rest))
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn extract_toml_str(text: &str, key: &str) -> Option<String> {
    let prefix = format!("{key} = \"");
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix(&prefix)
            && let Some(val) = rest.strip_suffix('"')
        {
            return Some(val.to_string());
        }
    }
    None
}

pub(super) async fn eval_scenario(
    id: &'static str,
    ctx: &ToolContext,
    codemode: &CodemodeTool,
    js_code: &str,
    baseline: (Value, usize, usize, usize),
) -> BenchmarkRow {
    let (baseline_answer, baseline_turns, baseline_calls, baseline_tape_bytes) = baseline;

    let started = Instant::now();
    let codemode_args = json!({ "code": js_code });
    let codemode_request_bytes = serde_json::to_vec(&json!({
        "name": codemode.name(),
        "arguments": &codemode_args,
    }))
    .expect("encode codemode request")
    .len();
    let envelope = codemode
        .execute(codemode_args, ctx)
        .await
        .expect("codemode tool execute");
    let elapsed_ms = started.elapsed().as_millis() as u64;

    assert_eq!(
        envelope["success"], true,
        "scenario `{id}` codemode failed: {envelope}"
    );
    let codemode_response_bytes = serde_json::to_vec(&envelope)
        .expect("encode envelope")
        .len();
    let codemode_tape_bytes = codemode_request_bytes + codemode_response_bytes;
    let treatment_answer = envelope["value"].clone();
    let parity_ok = treatment_answer == baseline_answer;
    assert_eq!(
        treatment_answer, baseline_answer,
        "scenario `{id}` answer mismatch:\n  codemode: {treatment_answer}\n  baseline: {baseline_answer}"
    );

    BenchmarkRow {
        id,
        baseline_turns,
        baseline_calls,
        baseline_tape_bytes,
        codemode_turns: 1,
        codemode_tape_bytes,
        codemode_ap_calls: envelope["stats"]["ap_calls"].as_u64().unwrap_or(0),
        codemode_bytes_read: envelope["stats"]["bytes_read"].as_u64().unwrap_or(0),
        codemode_elapsed_ms: elapsed_ms,
        parity_ok,
    }
}

/// Execute all 10 deterministic A/B benchmark scenarios against the shared
/// 6-tree `aP` namespace using real `alan __codemode-worker` under OS confinement.
pub async fn run_all_benchmark_scenarios(alan_bin: PathBuf) -> BenchmarkReport {
    let transport = build_benchmark_namespace();
    let binding = ToolExecutionBinding::awaiting_host_projection(
        PathBuf::from("/mnt/project"),
        PathBuf::from("/tmp/alan-codemode-bench"),
    );
    let ctx = ToolContext::from_binding(binding, Arc::new(Config::default()))
        .with_namespace(7, transport)
        .with_observations(Arc::new(Mutex::new(ToolExecutionObservations::default())));

    let codemode = CodemodeTool::with_worker_command(alan_bin, vec![WORKER_SUBCOMMAND_ARG.into()]);

    let rows = vec![
        s01_catalog_repo_manifest_audit(&ctx, &codemode).await,
        s02_incident_to_source_blame(&ctx, &codemode).await,
        s03_package_capability_lock_audit(&ctx, &codemode).await,
        s04_metrics_rollout_error_correlation(&ctx, &codemode).await,
        s05_project_25_file_census(&ctx, &codemode).await,
        s06_import_graph_hub_service_map(&ctx, &codemode).await,
        s07_branch_merge_readiness_gates(&ctx, &codemode).await,
        s08_security_todo_incident_join(&ctx, &codemode).await,
        s09_fileserver_mount_coverage_audit(&ctx, &codemode).await,
        s10_release_readiness_scorecard(&ctx, &codemode).await,
    ];

    let total_baseline_turns: usize = rows.iter().map(|r| r.baseline_turns).sum();
    let total_codemode_turns: usize = rows.iter().map(|r| r.codemode_turns).sum();
    let total_baseline_bytes: usize = rows.iter().map(|r| r.baseline_tape_bytes).sum();
    let total_codemode_bytes: usize = rows.iter().map(|r| r.codemode_tape_bytes).sum();
    let exact_parity_count = rows.iter().filter(|r| r.parity_ok).count();

    let turn_reduction_pct =
        (1.0 - (total_codemode_turns as f64 / total_baseline_turns as f64)) * 100.0;
    let byte_reduction_pct =
        (1.0 - (total_codemode_bytes as f64 / total_baseline_bytes as f64)) * 100.0;

    BenchmarkReport {
        rows,
        total_baseline_turns,
        total_codemode_turns,
        total_baseline_bytes,
        total_codemode_bytes,
        turn_reduction_pct,
        byte_reduction_pct,
        exact_parity_count,
    }
}

/// Render a concise markdown benchmark summary table.
pub fn format_benchmark_table(report: &BenchmarkReport) -> String {
    let mut out = String::new();
    out.push_str("\n### Phase 1 Read-Only `aP` Codemode A/B Benchmark (Real OS-Confined `alan __codemode-worker`)\n\n");
    out.push_str("| Scenario | Base Turns | Base Calls | Base Tape (B) | CM Turns | CM Tape (B) | Turn Red. | Byte Red. | aP Calls | Read (B) | Wall (ms) | Parity |\n");
    out.push_str(
        "| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: |\n",
    );
    for r in &report.rows {
        let t_red = (1.0 - (r.codemode_turns as f64 / r.baseline_turns as f64)) * 100.0;
        let b_red = (1.0 - (r.codemode_tape_bytes as f64 / r.baseline_tape_bytes as f64)) * 100.0;
        out.push_str(&format!(
            "| `{}` | {} | {} | {} | {} | {} | {:.1}% | {:.1}% | {} | {} | {} | {} |\n",
            r.id,
            r.baseline_turns,
            r.baseline_calls,
            r.baseline_tape_bytes,
            r.codemode_turns,
            r.codemode_tape_bytes,
            t_red,
            b_red,
            r.codemode_ap_calls,
            r.codemode_bytes_read,
            r.codemode_elapsed_ms,
            if r.parity_ok { "PASS" } else { "FAIL" }
        ));
    }
    out.push_str(&format!(
        "| **TOTAL (10 scenarios)** | **{}** | **{}** | **{}** | **{}** | **{}** | **{:.1}%** | **{:.1}%** | **{}** | **{}** | **{}** | **{}/10** |\n",
        report.total_baseline_turns,
        report.rows.iter().map(|r| r.baseline_calls).sum::<usize>(),
        report.total_baseline_bytes,
        report.total_codemode_turns,
        report.total_codemode_bytes,
        report.turn_reduction_pct,
        report.byte_reduction_pct,
        report.rows.iter().map(|r| r.codemode_ap_calls).sum::<u64>(),
        report.rows.iter().map(|r| r.codemode_bytes_read).sum::<u64>(),
        report.rows.iter().map(|r| r.codemode_elapsed_ms).sum::<u64>(),
        report.exact_parity_count
    ));
    out
}

async fn s01_catalog_repo_manifest_audit(ctx: &ToolContext, cm: &CodemodeTool) -> BenchmarkRow {
    let js = r#"
        const cat = await alan.ns.list("/mnt/catalog");
        if (!cat.some(e => e.name === "repos.json")) throw new Error("missing repos.json");
        const { repos } = await alan.ns.readJson("/mnt/catalog/repos.json");
        const out = await Promise.all(repos.map(async (r) => {
            const entries = await alan.ns.list(r.mount_path);
            const hasCargo = entries.some(e => e.name === "Cargo.toml");
            const [cargo, st] = await Promise.all([
                hasCargo ? alan.ns.read(r.mount_path + "/Cargo.toml") : Promise.resolve(""),
                alan.ns.readJson(r.status_path),
            ]);
            const edition = (cargo.match(/edition\s*=\s*"([^"]+)"/) || [])[1] || "";
            const nsh = (cargo.match(/nsh-core\s*=\s*"([^"]+)"/) || [])[1] || "";
            return { repo: r.name, edition, nsh_version: nsh, health: st.health };
        }));
        return out.sort((a, b) => a.repo.localeCompare(b.repo));
    "#;
    let mut b = BaselineRunner::new(ctx);
    b.next_wave();
    let cat = b.list_names("/mnt/catalog").await;
    assert!(cat.iter().any(|n| n == "repos.json"));
    b.next_wave();
    let repos_doc = b.read_json("/mnt/catalog/repos.json").await;
    let repos = repos_doc["repos"].as_array().expect("repos").clone();
    b.next_wave();
    let mut statuses = Vec::new();
    for r in &repos {
        let _ = b
            .list_names(r["mount_path"].as_str().expect("mount_path"))
            .await;
        statuses.push(
            b.read_json(r["status_path"].as_str().expect("status_path"))
                .await,
        );
    }
    b.next_wave();
    let mut out = Vec::new();
    for (r, st) in repos.iter().zip(statuses) {
        let mount = r["mount_path"].as_str().expect("mount_path");
        let cargo = b.read_text(&format!("{mount}/Cargo.toml")).await;
        out.push(json!({
            "repo": r["name"].as_str().expect("name"),
            "edition": extract_toml_str(&cargo, "edition").unwrap_or_default(),
            "nsh_version": extract_toml_str(&cargo, "nsh-core").unwrap_or_default(),
            "health": st["health"].as_str().expect("health"),
        }));
    }
    out.sort_by(|a, b| a["repo"].as_str().cmp(&b["repo"].as_str()));
    eval_scenario(
        "S01_catalog_repo_manifest_audit",
        ctx,
        cm,
        js,
        b.finish(Value::Array(out)),
    )
    .await
}

async fn s02_incident_to_source_blame(ctx: &ToolContext, cm: &CodemodeTool) -> BenchmarkRow {
    let js = r#"
        const files = await alan.ns.list("/mnt/workstation/incidents");
        const incidents = await Promise.all(
            files.map(f => alan.ns.readJson("/mnt/workstation/incidents/" + f.name))
        );
        const highs = incidents.filter(i => i.severity === "high").sort((a, b) => a.id.localeCompare(b.id));
        const out = [];
        for (const inc of highs) {
            const diff = await alan.ns.readJson("/mnt/branch/" + inc.branch + "/diff.json");
            for (const f of diff.files) {
                const hits = await alan.ns.grep(inc.affected_symbol, { path: f });
                if (hits.length > 0) {
                    const hit = hits[0];
                    const lines = (await alan.ns.read(f)).split("\n");
                    out.push({
                        incident_id: inc.id,
                        branch: inc.branch,
                        file: f,
                        line: hit.line,
                        signature: lines[hit.line - 1],
                    });
                    break;
                }
            }
        }
        return out;
    "#;
    let mut b = BaselineRunner::new(ctx);
    b.next_wave();
    let files = b.list_names("/mnt/workstation/incidents").await;
    b.next_wave();
    let mut highs = Vec::new();
    for f in files {
        let inc = b
            .read_json(&format!("/mnt/workstation/incidents/{f}"))
            .await;
        if inc["severity"] == "high" {
            highs.push(inc);
        }
    }
    highs.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    b.next_wave();
    let mut branch_diffs = Vec::new();
    for inc in &highs {
        let br = inc["branch"].as_str().expect("branch");
        let diff = b.read_json(&format!("/mnt/branch/{br}/diff.json")).await;
        branch_diffs.push((inc.clone(), diff));
    }
    b.next_wave();
    let mut matched = Vec::new();
    for (inc, diff) in &branch_diffs {
        let sym = inc["affected_symbol"].as_str().expect("sym");
        for f in diff["files"].as_array().expect("files") {
            let path = f.as_str().expect("path");
            let hits = b.grep_matches(sym, path).await;
            if let Some(hit) = hits.first() {
                matched.push((
                    inc.clone(),
                    path.to_string(),
                    hit["line"].as_u64().expect("line") as usize,
                ));
                break;
            }
        }
    }
    b.next_wave();
    let mut out = Vec::new();
    for (inc, path, line) in matched {
        let sig = b.read_slice(&path, line, 1).await;
        out.push(json!({
            "incident_id": inc["id"].as_str().expect("id"),
            "branch": inc["branch"].as_str().expect("branch"),
            "file": path,
            "line": line,
            "signature": sig,
        }));
    }
    eval_scenario(
        "S02_incident_to_source_blame",
        ctx,
        cm,
        js,
        b.finish(Value::Array(out)),
    )
    .await
}

async fn s03_package_capability_lock_audit(ctx: &ToolContext, cm: &CodemodeTool) -> BenchmarkRow {
    let js = r#"
        const top = await alan.ns.list("/mnt/package");
        if (!top.some(e => e.name === "lock.json")) throw new Error("no lock");
        const [installed, lock] = await Promise.all([
            alan.ns.list("/mnt/package/installed"),
            alan.ns.readJson("/mnt/package/lock.json"),
        ]);
        const rows = await Promise.all(installed.map(async (dir) => {
            const sub = await alan.ns.list("/mnt/package/installed/" + dir.name);
            if (!sub.some(e => e.name === "manifest.json")) return null;
            const [man, st] = await Promise.all([
                alan.ns.readJson("/mnt/package/installed/" + dir.name + "/manifest.json"),
                alan.ns.readJson("/mnt/package/installed/" + dir.name + "/status.json"),
            ]);
            const hasNet = man.declared_capabilities.includes("network");
            if (!hasNet && st.state === "ready") return null;
            return {
                id: man.id,
                version: man.version,
                state: st.state,
                missing_secrets: st.missing_secrets.length,
                sha_prefix: lock.packages[man.id].tree_sha256.slice(0, 8),
            };
        }));
        return rows.filter(Boolean).sort((a, b) => a!.id.localeCompare(b!.id));
    "#;
    let mut b = BaselineRunner::new(ctx);
    b.next_wave();
    let top = b.list_names("/mnt/package").await;
    assert!(top.iter().any(|n| n == "lock.json"));
    b.next_wave();
    let installed = b.list_names("/mnt/package/installed").await;
    let lock = b.read_json("/mnt/package/lock.json").await;
    b.next_wave();
    for id in &installed {
        let _ = b.list_names(&format!("/mnt/package/installed/{id}")).await;
    }
    b.next_wave();
    let mut out = Vec::new();
    for id in &installed {
        let man = b
            .read_json(&format!("/mnt/package/installed/{id}/manifest.json"))
            .await;
        let st = b
            .read_json(&format!("/mnt/package/installed/{id}/status.json"))
            .await;
        let has_net = man["declared_capabilities"]
            .as_array()
            .expect("caps")
            .iter()
            .any(|c| c == "network");
        if !has_net && st["state"] == "ready" {
            continue;
        }
        let sha = lock["packages"][id]["tree_sha256"].as_str().expect("sha");
        out.push(json!({
            "id": id,
            "version": man["version"].as_str().expect("version"),
            "state": st["state"].as_str().expect("state"),
            "missing_secrets": st["missing_secrets"].as_array().expect("missing").len(),
            "sha_prefix": &sha[..8],
        }));
    }
    out.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    eval_scenario(
        "S03_package_capability_lock_audit",
        ctx,
        cm,
        js,
        b.finish(Value::Array(out)),
    )
    .await
}

async fn s04_metrics_rollout_error_correlation(
    ctx: &ToolContext,
    cm: &CodemodeTool,
) -> BenchmarkRow {
    let js = r#"
        const summary = await alan.ns.readJson("/mnt/metrics/summary.json");
        const entries = await alan.ns.list(summary.rollouts_dir);
        const rollouts = await Promise.all(
            entries.map(e => alan.ns.readJson(summary.rollouts_dir + "/" + e.name))
        );
        const byModel: Record<string, { count: number; total_tokens: number; max_latency_ms: number }> = {};
        const failed = [];
        for (const r of rollouts) {
            const m = byModel[r.model] || { count: 0, total_tokens: 0, max_latency_ms: 0 };
            m.count += 1;
            m.total_tokens += r.prompt_tokens;
            if (r.latency_ms > m.max_latency_ms) m.max_latency_ms = r.latency_ms;
            byModel[r.model] = m;
            if (r.status === "failed" && r.incident_ref) failed.push(r);
        }
        const incidents = await Promise.all(failed.map(r => alan.ns.readJson(r.incident_ref)));
        const { workstreams } = await alan.ns.readJson("/mnt/catalog/workstreams.json");
        const wsMap = Object.fromEntries(workstreams.map(w => [w.id, w.owner]));
        const failures = failed.map((r, i) => ({
            rollout_id: r.id,
            incident_id: incidents[i].id,
            owner: wsMap[incidents[i].workstream_id],
        })).sort((a, b) => a.rollout_id.localeCompare(b.rollout_id));
        const models = Object.keys(byModel).sort().map(k => ({ model: k, ...byModel[k] }));
        return { models, failures };
    "#;
    let mut b = BaselineRunner::new(ctx);
    b.next_wave();
    let summary = b.read_json("/mnt/metrics/summary.json").await;
    let ws_doc = b.read_json("/mnt/catalog/workstreams.json").await;
    let dir = summary["rollouts_dir"].as_str().expect("rollouts_dir");
    b.next_wave();
    let names = b.list_names(dir).await;
    b.next_wave();
    let mut by_model: BTreeMap<String, (u64, u64, u64)> = BTreeMap::new();
    let mut failed = Vec::new();
    for name in names {
        let r = b.read_json(&format!("{dir}/{name}")).await;
        let entry = by_model
            .entry(r["model"].as_str().expect("model").to_string())
            .or_insert((0, 0, 0));
        entry.0 += 1;
        entry.1 += r["prompt_tokens"].as_u64().expect("tokens");
        entry.2 = entry.2.max(r["latency_ms"].as_u64().expect("lat"));
        if r["status"] == "failed" && r["incident_ref"].is_string() {
            failed.push(r);
        }
    }
    b.next_wave();
    let mut incs = Vec::new();
    for r in &failed {
        incs.push(b.read_json(r["incident_ref"].as_str().expect("ref")).await);
    }
    let ws_map: BTreeMap<&str, &str> = ws_doc["workstreams"]
        .as_array()
        .expect("ws")
        .iter()
        .map(|w| {
            (
                w["id"].as_str().expect("id"),
                w["owner"].as_str().expect("owner"),
            )
        })
        .collect();
    let mut failures: Vec<Value> = failed
        .iter()
        .zip(&incs)
        .map(|(r, inc)| {
            json!({
                "rollout_id": r["id"].as_str().expect("id"),
                "incident_id": inc["id"].as_str().expect("inc"),
                "owner": ws_map[inc["workstream_id"].as_str().expect("ws")],
            })
        })
        .collect();
    failures.sort_by(|a, b| a["rollout_id"].as_str().cmp(&b["rollout_id"].as_str()));
    let models: Vec<Value> = by_model
        .into_iter()
        .map(|(model, (count, total_tokens, max_latency_ms))| {
            json!({ "model": model, "count": count, "total_tokens": total_tokens, "max_latency_ms": max_latency_ms })
        })
        .collect();
    eval_scenario(
        "S04_metrics_rollout_error_correlation",
        ctx,
        cm,
        js,
        b.finish(json!({ "models": models, "failures": failures })),
    )
    .await
}

async fn s05_project_25_file_census(ctx: &ToolContext, cm: &CodemodeTool) -> BenchmarkRow {
    let js = r#"
        const root = await alan.ns.list("/mnt/project");
        if (!root.some(e => e.name === "src")) throw new Error("missing src");
        const files = await alan.ns.glob("**/*.rs", { path: "/mnt/project/src" });
        const stats = await Promise.all(files.map(async (p) => {
            const text = await alan.ns.read(p);
            const lines = text.trimEnd().split("\n");
            let pubFns = 0, asyncFns = 0, todos = 0;
            for (const line of lines) {
                if (line.startsWith("pub fn ") || line.startsWith("pub async fn ")) pubFns++;
                if (line.startsWith("pub async fn ")) asyncFns++;
                if (line.includes("TODO(")) todos++;
            }
            return { path: p, lines: lines.length, pubFns, asyncFns, todos };
        }));
        const top3 = [...stats]
            .sort((a, b) => (b.lines - a.lines) || a.path.localeCompare(b.path))
            .slice(0, 3)
            .map(s => ({ path: s.path, lines: s.lines }));
        return {
            total_files: stats.length,
            total_lines: stats.reduce((a, s) => a + s.lines, 0),
            total_pub_fns: stats.reduce((a, s) => a + s.pubFns, 0),
            total_async_fns: stats.reduce((a, s) => a + s.asyncFns, 0),
            todo_count: stats.reduce((a, s) => a + s.todos, 0),
            top_3_largest: top3,
        };
    "#;
    let mut b = BaselineRunner::new(ctx);
    b.next_wave();
    let root = b.list_names("/mnt/project").await;
    assert!(root.iter().any(|n| n == "src"));
    b.next_wave();
    let files = b.glob_paths("**/*.rs", "/mnt/project/src").await;
    b.next_wave();
    let mut stats = Vec::new();
    for p in files {
        let text = b.read_text(&p).await;
        let lines: Vec<&str> = text.lines().collect();
        let pub_fns = lines
            .iter()
            .filter(|l| l.starts_with("pub fn ") || l.starts_with("pub async fn "))
            .count();
        let async_fns = lines
            .iter()
            .filter(|l| l.starts_with("pub async fn "))
            .count();
        let todos = lines.iter().filter(|l| l.contains("TODO(")).count();
        stats.push((p, lines.len(), pub_fns, async_fns, todos));
    }
    let total_files = stats.len();
    let total_lines: usize = stats.iter().map(|s| s.1).sum();
    let total_pub_fns: usize = stats.iter().map(|s| s.2).sum();
    let total_async_fns: usize = stats.iter().map(|s| s.3).sum();
    let todo_count: usize = stats.iter().map(|s| s.4).sum();
    stats.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let top_3: Vec<Value> = stats
        .into_iter()
        .take(3)
        .map(|(path, lines, _, _, _)| json!({ "path": path, "lines": lines }))
        .collect();
    eval_scenario(
        "S05_project_25_file_census",
        ctx,
        cm,
        js,
        b.finish(json!({
            "total_files": total_files,
            "total_lines": total_lines,
            "total_pub_fns": total_pub_fns,
            "total_async_fns": total_async_fns,
            "todo_count": todo_count,
            "top_3_largest": top_3,
        })),
    )
    .await
}
