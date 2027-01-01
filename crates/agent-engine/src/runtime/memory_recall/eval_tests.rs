//! Offline Stage 1 + BM25 baseline evaluation benchmark for System 1 memory routing.
//!
//! Run with:
//! `cargo test -p alan-agent-engine --lib memory_recall::eval_tests -- --ignored --nocapture`
//! Optionally set `ALAN_EVAL_EXPORT_PATH=/path/to/eval_cases.json` to export exact
//! production `DecisionRequest` payloads for live System 1 model evaluation.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use serde::Serialize;
use tempfile::TempDir;

use crate::tape::{ContentPart, Message};

use super::build_turn_recall_bundle_for_turn;
use super::candidates::{collect_hybrid_recall_candidates, relative_memory_path_bare};
use super::system1_routing::{
    build_memory_routing_request, materialize_candidates, should_short_circuit_query,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum EvalCategory {
    Lexical,
    SemanticGap,
    MultiTurn,
    TrueNegative,
}

struct EvalCase {
    id: &'static str,
    category: EvalCategory,
    query: &'static str,
    recent_turns: &'static [(&'static str, &'static str)],
    expected_paths: &'static [&'static str],
}

#[derive(Serialize)]
struct ExportedEvalCase {
    id: String,
    category: EvalCategory,
    query: String,
    expected_paths: Vec<String>,
    bm25_selected_paths: Vec<String>,
    bm25_bundle_chars: usize,
    short_circuited: bool,
    runs_by_cap: Vec<ExportedCapRun>,
}

#[derive(Serialize)]
struct ExportedCapRun {
    max_candidates: usize,
    candidate_paths: Vec<String>,
    candidate_ids_to_paths: Vec<(String, String)>,
    request_bytes: usize,
    decision_request: alan_llm::DecisionRequest,
}

fn seed_realistic_memory_store(root: &Path) {
    // Bootstrap files (pinned in static prefix, excluded from dynamic recall when bootstrapped)
    write_file(
        root,
        "USER.md",
        "# User Memory\n- Prefers concise Chinese replies and Rust 2024.\n",
    );
    write_file(
        root,
        "MEMORY.md",
        "# Memory\n- Workspace root uses ThinkSmart Systems multi-repo layout.\n",
    );
    write_file(
        root,
        "handoffs/LATEST.md",
        "# Latest Handoff\n- Finished OpenSpec alignment for System 1 memory routing.\n",
    );

    // 24 realistic topic files (representing months of daily development)
    let topics: &[(&str, &str)] = &[
        (
            "topics/vertex-oauth-timeout.md",
            "# Vertex AI OAuth Token Refresh\nWhen Google Cloud Vertex AI returns 401 or hangs after 55 minutes, force refresh via `gcloud auth application-default login` and clear stale token cache in Host Store.\n",
        ),
        (
            "topics/cargo-target-lock-contention.md",
            "# Shared Cargo Target Lock Workaround\nMultiple Alan worktrees share `~/.cache/cargo-target/alan`. When another worktree runs `just quality`, set `CARGO_TARGET_DIR=~/.cache/cargo-target/alan-<branch>` to avoid blocking on the build lock.\n",
        ),
        (
            "topics/kv-cache-prompt-prefix.md",
            "# Prompt KV-Cache Prefix Invariant\nNever inject per-turn volatile memory into the system prompt prefix. Keep `USER.md`/`MEMORY.md` static in `prompt_cache.rs` and append dynamic recall at `trailing_context_parts`.\n",
        ),
        (
            "topics/async-select-mutex-starvation.md",
            "# Tokio select! Mutex Starvation Rule\nA future pinned across `tokio::select!` loop iterations must never stay queued on a shared `tokio::sync::Mutex` while another arm awaits, or it starves later waiters. Always run `just lock-discipline`.\n",
        ),
        (
            "topics/macos-notarization-staple.md",
            "# macOS Release Signing & Notarization\nStable and beta release pipelines must serialize notarization jobs so macOS runners do not starve. Use `scripts/sign-notarize-macos.sh` with Developer ID Application cert.\n",
        ),
        (
            "topics/nsh-wgpu-surface-resize.md",
            "# NSH + wgpu Metal Surface Resize\nIn `apps/alan-gui` and Cadio NSH, guard `wgpu::Surface::configure` against zero-sized framebuffers during window minimization to prevent Metal validation crashes.\n",
        ),
        (
            "topics/pr-review-merge-convention.md",
            "# PR & Merge Gate Discipline\nKeep PRs under 400 LOC, run `@codex review` until zero major issues and all threads resolved, and always include an explicit `Operated runtime:` line before squash merging.\n",
        ),
        (
            "topics/typesafe-system1-calibration.md",
            "# TypeSafe /v1/systemone Batch Decisions\nTypeSafe evaluates up to 64 `Predicate`/`Score` questions over shared `state` with zero output tokens (`CalibrationKind::Calibrated`). Generation-only providers fall back to `Uncalibrated` JSON.\n",
        ),
        (
            "topics/openspec-strict-validation.md",
            "# OpenSpec Strict Validation Rules\nRequirement paragraphs in active `openspec/changes/` must stay under 500 characters or `openspec validate --changes --strict` fails. Put edge cases into `#### Scenario:` blocks.\n",
        ),
        (
            "topics/cloudflare-workers-manual-deploy.md",
            "# Website Cloudflare Workers Deploy Trap\nNever run manual `wrangler deploy` on `realmorrisliu.com` unless necessary; pushing to `main` triggers Cloudflare Workers Builds automatically. Manual deploys once masked broken builds for a month.\n",
        ),
        (
            "topics/sec-edgar-fair-access.md",
            "# M3 SEC EDGAR Fair Access Policy\nAlways send a compliant `User-Agent` header and throttle SEC EDGAR XBRL requests. On 403/429 responses preserve cached snapshots and never overwrite history with empty values.\n",
        ),
        (
            "topics/rust-source-size-ratchet.md",
            "# Rust 1000-Line Source File Cap\nAlan enforces a 1,000-line cap on Rust files via `scripts/check-rust-source-size.sh`. Extract cohesive submodules before approaching 950 lines instead of moving duplication.\n",
        ),
        (
            "topics/slowpage-taffy-calc-conflict.md",
            "# Slowpage Workspace Isolation\nNever unify `spike-shell` and `spike-measure` in a single Cargo invocation because of a `taffy` `calc` feature conflict. Invoke macOS UI verification only via `just verify`.\n",
        ),
        (
            "topics/dreaming-conflict-markers.md",
            "# Offline Dreaming Conflict Policy\nOffline consolidation never silently overwrites `USER.md` or user-edited summaries. Contradictions are preserved with explicit `CONFLICT:` markers citing both rollout dates.\n",
        ),
        (
            "topics/mcp2fs-mount-scoping.md",
            "# Scoped mcp2fs Discovery\nEach workstream specifies `allowed_mounts` so `mcp2fs` only exposes authorized tool servers. Installing a Quartermaster `q` package grants zero runtime authority.\n",
        ),
        (
            "topics/microvm-execution-arena.md",
            "# Container & Apple microVM Arena\nOffline workstream checks verify Apple microVM, Linux KVM, or rootless OCI isolation before launch. Promotion of guest edits requires separate Host review.\n",
        ),
        (
            "topics/chatgpt-oauth-refresh-grants.md",
            "# ChatGPT Refresh Token Rejection\nDistinguish revoked/rejected OAuth grants from transient network errors in `crates/auth/src/chatgpt/refresh.rs` so the UI prompts re-login instead of looping retries.\n",
        ),
        (
            "topics/compaction-dual-thresholds.md",
            "# Dual-Threshold Compaction Config\nUse `compaction_soft_trigger_ratio` and `compaction_hard_trigger_ratio`. The legacy single `compaction_trigger_ratio` field is retired and fails unknown-field validation.\n",
        ),
        (
            "topics/guardian-smart-approval-fail-closed.md",
            "# Smart Approval Fail-Closed Invariant\nUnder `ConfinedSmart`, System 1 rubric timeout or malformed response must fail closed to human approval. Uncalibrated evaluators cannot auto-allow high-risk actions.\n",
        ),
        (
            "topics/host-source-boundary-guard.md",
            "# Host Project Directory Hygiene\nGenerated runtime evidence, rollouts, and Memory Store files live under `~/Library/Application Support/Alan/System Store/`, never inside `<host-dir>/.alan`.\n",
        ),
        (
            "topics/typst-wasm-resume-font.md",
            "# Resume Typst WASM & CJK Font\n`pnpm build` downloads prebuilt Typst wasm and subsets the CJK font automatically. Only bump `WASM_VERSION` and run `pnpm upload:typst-wasm` if `crates/resume-typst-wasm/` changed.\n",
        ),
        (
            "topics/cadio-brep-determinism.md",
            "# Cadio Deterministic Collections\nCore CAD kernel crates forbid `HashMap`/`HashSet` iteration nondeterminism; use `BTreeMap`/`IndexMap` and run `just deterministic-collections` before PR.\n",
        ),
        (
            "topics/tui-vt100-pty-testing.md",
            "# Terminal UI PTY Testing\nBare `alan` runs in any POSIX/VT terminal without host-specific detection. Verify TUI layout and keybindings using real Unix PTY + `vt100` integration tests.\n",
        ),
        (
            "topics/iroh-remote-ap-access.md",
            "# Iroh Remote aP Attachment\nRemote attachment tunnels aP file operations over Iroh QUIC endpoints without adding a new RPC protocol; every remote client still obeys per-Process namespace mounts.\n",
        ),
    ];
    for (path, content) in topics {
        write_file(root, path, content);
    }

    // 18 episodic files
    let episodics: &[(&str, &str)] = &[
        (
            "episodic/2026/12/21/process-rpc-settled.md",
            "# Process Episode: RPC agent_settled ordering\nFixed `crates/alan/src/cli/rpc/handler.rs` to emit `agent_settled` before deferred memory dreaming runs so external clients do not hang waiting for turn completion.\n",
        ),
        (
            "episodic/2026/12/20/process-composer-mentions.md",
            "# Process Episode: GUI composer @-mentions\nImproved `@` file mention fuzzy ranking in `apps/alan-gui/src/canvas/composer.rs` and added keyboard navigation tests.\n",
        ),
        (
            "episodic/2026/12/19/process-compaction-ordinal.md",
            "# Process Episode: Preserve compaction ordinal\nFixed compaction recovery losing anchor ordinal across host restarts in `agent_machine/recovery.rs`.\n",
        ),
        (
            "episodic/2026/12/18/process-delegation-handoff.md",
            "# Process Episode: Scoped delegation handoff\nVerified guidance, takeover, explicit queue decisions, and hand-back against live Host evidence in Alan Dev.\n",
        ),
        (
            "episodic/2026/12/17/process-first-run-oauth.md",
            "# Process Episode: Signed installer first run\nVerified signed macOS installation, upgrade, and project consent. Fresh OAuth onboarding still needs a clean-machine test.\n",
        ),
        (
            "episodic/2026/12/16/process-arena-microvm.md",
            "# Process Episode: Arena microVM offline check\nLanded offline workstream checks refusing launch when Apple microVM / KVM / rootless OCI cannot be verified.\n",
        ),
        (
            "episodic/2026/12/15/process-mcp2fs-metrics.md",
            "# Process Episode: mcp2fs and /mnt/metrics\nShipped read-only `/mnt/metrics` and scoped `mcp2fs` across PRs #1350-#1357.\n",
        ),
        (
            "episodic/2026/12/14/process-gui-consolidation.md",
            "# Process Episode: Alan GUI consolidation\nRemoved legacy sidebar and Inspector Files; Dock, Quick Open, and Namespace own desktop navigation.\n",
        ),
        (
            "episodic/2026/12/13/process-adr0068-alignment.md",
            "# Process Episode: ADR-0068 delivery map\nAligned personal computing phases and parked Phase 5 work-routing shadow evaluation.\n",
        ),
        (
            "episodic/2026/12/12/process-vertex-retry-bug.md",
            "# Process Episode: Vertex 429 exponential backoff\nDiagnosed transient 429 rate-limit bursts on Vertex AI Gemini endpoints; tuned retry jitter in `crates/agent-engine/src/retry.rs`.\n",
        ),
        (
            "episodic/2026/12/11/process-clippy-unwrap-audit.md",
            "# Process Episode: Zero unwrap audit\nAudited `crates/agent-engine` for production `.unwrap()` calls and replaced two remaining instances with contextual `anyhow::Result`.\n",
        ),
        (
            "episodic/2026/12/10/process-m3-xbrl-decimal.md",
            "# Process Episode: M3 XBRL ROIC precision\nVerified `rust_decimal` ROIC and owner earnings calculations against Python `Decimal` reference script on AAPL 10-K.\n",
        ),
        (
            "episodic/2026/12/09/process-cadio-step-export.md",
            "# Process Episode: Cadio STEP B-Rep export\nFixed manifold shell orientation mismatch when exporting revolved solids to AP214 STEP.\n",
        ),
        (
            "episodic/2026/12/08/process-slowpage-epub-cache.md",
            "# Process Episode: Slowpage EPUB pagination cache\nReduced chapter reflow latency by caching HarfBuzz glyph runs per font-size key.\n",
        ),
        (
            "episodic/2026/12/07/process-blog-now-page.md",
            "# Process Episode: December Now page draft\nDrafted monthly Now update for `realmorrisliu.com` summarizing Alan, Cadio, and M3 milestones.\n",
        ),
        (
            "episodic/2026/12/06/process-shell-syntax-sandbox.md",
            "# Process Episode: Tree-sitter shell parser\nFixed false-positive command rejection for heredocs and subshell pipes in `sandbox/shell_syntax.rs`.\n",
        ),
        (
            "episodic/2026/12/05/process-rollout-secret-scrub.md",
            "# Process Episode: Rollout secret redaction\nAdded regex coverage in `redact_secret_tokens` for `sk-`, `ghp_`, and bearer JWT tokens before persisting rollouts.\n",
        ),
        (
            "episodic/2026/12/04/process-smart-approval-rubric.md",
            "# Process Episode: ConfinedSmart rubric tuning\nTightened `RUBRIC_Q_SECRET_OR_EXFIL_RISK` prompt wording to eliminate false escalations on `git diff`.\n",
        ),
    ];
    for (path, content) in episodics {
        write_file(root, path, content);
    }

    // 8 daily notes (including distractors containing generic words like config/test/error/build)
    let dailies: &[(&str, &str)] = &[
        (
            "daily/2026-12-21.md",
            "# 2026-12-21\n- Tested config parsing and error reporting in RPC handler.\n- Reviewed open PRs and checked CI build logs.\n",
        ),
        (
            "daily/2026-12-20.md",
            "# 2026-12-20\n- Ran unit test suite after fixing a small config typo in local dev.\n- Investigated a transient network error during cargo build.\n",
        ),
        (
            "daily/2026-12-19.md",
            "# 2026-12-19\n- Cleaned up old worktrees and verified build cache disk usage.\n",
        ),
        (
            "daily/2026-12-18.md",
            "# 2026-12-18\n- Synced with team on Q1 roadmap and release test checklist.\n",
        ),
        (
            "daily/2026-12-17.md",
            "# 2026-12-17\n- Benchmarked startup latency on macOS arm64.\n",
        ),
        (
            "daily/2026-12-16.md",
            "# 2026-12-16\n- Fixed flaky test timeout in integration pipeline.\n",
        ),
        (
            "daily/2026-12-15.md",
            "# 2026-12-15\n- Updated Rust toolchain and verified config defaults.\n",
        ),
        (
            "daily/2026-12-14.md",
            "# 2026-12-14\n- Triaged GitHub issues and labeled bugs.\n",
        ),
    ];
    for (path, content) in dailies {
        write_file(root, path, content);
    }
}

fn write_file(root: &Path, rel: &str, content: &str) {
    let full = root.join(rel);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(full, content).expect("write memory fixture");
}

fn eval_cases() -> Vec<EvalCase> {
    vec![
        // --- 1. Lexical exact match (6 cases) ---
        EvalCase {
            id: "lex-1",
            category: EvalCategory::Lexical,
            query: "How do I fix the taffy calc feature conflict in Slowpage?",
            recent_turns: &[],
            expected_paths: &["topics/slowpage-taffy-calc-conflict.md"],
        },
        EvalCase {
            id: "lex-2",
            category: EvalCategory::Lexical,
            query: "Why did compaction_trigger_ratio fail config validation?",
            recent_turns: &[],
            expected_paths: &["topics/compaction-dual-thresholds.md"],
        },
        EvalCase {
            id: "lex-3",
            category: EvalCategory::Lexical,
            query: "What caused agent_settled to hang external RPC clients?",
            recent_turns: &[],
            expected_paths: &["episodic/2026/12/21/process-rpc-settled.md"],
        },
        EvalCase {
            id: "lex-4",
            category: EvalCategory::Lexical,
            query: "Check our SEC EDGAR Fair Access throttling rules for M3.",
            recent_turns: &[],
            expected_paths: &["topics/sec-edgar-fair-access.md"],
        },
        EvalCase {
            id: "lex-5",
            category: EvalCategory::Lexical,
            query: "How does redact_secret_tokens handle sk- and ghp_ tokens in rollouts?",
            recent_turns: &[],
            expected_paths: &["episodic/2026/12/05/process-rollout-secret-scrub.md"],
        },
        EvalCase {
            id: "lex-6",
            category: EvalCategory::Lexical,
            query: "What is the wgpu::Surface::configure crash when minimizing the window?",
            recent_turns: &[],
            expected_paths: &["topics/nsh-wgpu-surface-resize.md"],
        },
        // --- 2. Semantic gap / zero or weak lexical overlap (6 cases) ---
        EvalCase {
            id: "sem-1",
            category: EvalCategory::SemanticGap,
            query: "按我们之前定的合入规矩，发 PR 之前必须做哪几步？",
            recent_turns: &[],
            expected_paths: &["topics/pr-review-merge-convention.md"],
        },
        EvalCase {
            id: "sem-2",
            category: EvalCategory::SemanticGap,
            query: "另一个分支在跑检查，我这边编译一直卡住不动怎么办？",
            recent_turns: &[],
            expected_paths: &["topics/cargo-target-lock-contention.md"],
        },
        EvalCase {
            id: "sem-3",
            category: EvalCategory::SemanticGap,
            query: "我想把每轮动态查到的资料放到提示词最前面，这样会不会让缓存失效？",
            recent_turns: &[],
            expected_paths: &["topics/kv-cache-prompt-prefix.md"],
        },
        EvalCase {
            id: "sem-4",
            category: EvalCategory::SemanticGap,
            query: "个人网站改完代码后要不要手动发布上去？我记得之前踩过一个坑。",
            recent_turns: &[],
            expected_paths: &["topics/cloudflare-workers-manual-deploy.md"],
        },
        EvalCase {
            id: "sem-5",
            category: EvalCategory::SemanticGap,
            query: "为什么异步循环里拿锁之后后面的任务全饿死了？",
            recent_turns: &[],
            expected_paths: &["topics/async-select-mutex-starvation.md"],
        },
        EvalCase {
            id: "sem-6",
            category: EvalCategory::SemanticGap,
            query: "这个 Rust 源文件快写到 1000 行了，仓库有硬限制吗？",
            recent_turns: &[],
            expected_paths: &["topics/rust-source-size-ratchet.md"],
        },
        // --- 3. Multi-turn follow-up (6 cases) ---
        EvalCase {
            id: "mt-1",
            category: EvalCategory::MultiTurn,
            query: "之前那个 55 分钟后失效的绕过办法是什么来着？",
            recent_turns: &[
                ("user", "Vertex AI 调用突然报 401 了"),
                ("assistant", "我们检查一下你的 Google Cloud 凭证状态。"),
            ],
            expected_paths: &["topics/vertex-oauth-timeout.md"],
        },
        EvalCase {
            id: "mt-2",
            category: EvalCategory::MultiTurn,
            query: "那严格校验报超长是怎么回事？",
            recent_turns: &[
                ("user", "我刚写完一个 OpenSpec change"),
                ("assistant", "可以跑一下 just openspec-check 验证。"),
            ],
            expected_paths: &["topics/openspec-strict-validation.md"],
        },
        EvalCase {
            id: "mt-3",
            category: EvalCategory::MultiTurn,
            query: "它超时的时候是放行还是拦住？",
            recent_turns: &[
                ("user", "我在看 ConfinedSmart 里的自动审批逻辑"),
                ("assistant", "它先走 System 1 rubric 评估。"),
            ],
            expected_paths: &["topics/guardian-smart-approval-fail-closed.md"],
        },
        EvalCase {
            id: "mt-4",
            category: EvalCategory::MultiTurn,
            query: "如果和用户手改的内容冲突了会直接覆盖吗？",
            recent_turns: &[
                ("user", "后台离线 dreaming 整理记忆的时候会改 USER.md 吗？"),
                ("assistant", "我查一下离线整理的冲突策略。"),
            ],
            expected_paths: &["topics/dreaming-conflict-markers.md"],
        },
        EvalCase {
            id: "mt-5",
            category: EvalCategory::MultiTurn,
            query: "那字体和 wasm 需要我本地装 Rust 重编吗？",
            recent_turns: &[
                ("user", "我想在 realmorrisliu.com 更新一下简历内容"),
                ("assistant", "简历预览是由 Typst 生成的。"),
            ],
            expected_paths: &["topics/typst-wasm-resume-font.md"],
        },
        EvalCase {
            id: "mt-6",
            category: EvalCategory::MultiTurn,
            query: "所以核心 crate 里不能用 HashMap 对吧？",
            recent_turns: &[
                ("user", "我在给 Cadio 的几何内核加一个新的拓扑映射"),
                ("assistant", "注意检查确定性约束。"),
            ],
            expected_paths: &["topics/cadio-brep-determinism.md"],
        },
        // --- 4. True negative / distractor / abstention (6 cases) ---
        EvalCase {
            id: "neg-1",
            category: EvalCategory::TrueNegative,
            query: "Write a standalone Python function to parse CSV rows and compute the median.",
            recent_turns: &[],
            expected_paths: &[],
        },
        EvalCase {
            id: "neg-2",
            category: EvalCategory::TrueNegative,
            query: "Explain the difference between TCP and UDP congestion control.",
            recent_turns: &[],
            expected_paths: &[],
        },
        EvalCase {
            id: "neg-3",
            category: EvalCategory::TrueNegative,
            query: "Help me write a small regex test for validating ISO-8601 dates.",
            recent_turns: &[],
            expected_paths: &[],
        },
        EvalCase {
            id: "neg-4",
            category: EvalCategory::TrueNegative,
            query: "What is the standard HTTP status code for an invalid JSON request config error?",
            recent_turns: &[],
            expected_paths: &[],
        },
        EvalCase {
            id: "neg-5",
            category: EvalCategory::TrueNegative,
            query: "Translate this paragraph into natural English: 今天天气不错，适合出门散步。",
            recent_turns: &[],
            expected_paths: &[],
        },
        EvalCase {
            id: "neg-6",
            category: EvalCategory::TrueNegative,
            query: "How do I center a div vertically and horizontally in modern CSS?",
            recent_turns: &[],
            expected_paths: &[],
        },
    ]
}

fn build_recent_messages(turns: &[(&str, &str)]) -> Vec<Message> {
    turns
        .iter()
        .map(|(role, text)| match *role {
            "user" => Message::user(*text),
            _ => Message::assistant(*text),
        })
        .collect()
}

fn extract_bundle_paths(bundle: Option<&str>) -> Vec<String> {
    let Some(text) = bundle else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| line.strip_prefix("### "))
        .map(|path| {
            let trimmed = path.trim().trim_start_matches('/');
            trimmed
                .strip_prefix("memory/")
                .unwrap_or(trimmed)
                .to_string()
        })
        .collect()
}

#[test]
#[ignore = "offline memory routing eval benchmark"]
fn eval_stage1_and_bm25_baseline() {
    let temp = TempDir::new().expect("tempdir");
    seed_realistic_memory_store(temp.path());
    let bootstrap = "## Memory Store Bootstrap\n### USER.md\n# User Memory\n- Prefers concise Chinese replies and Rust 2024.\n### MEMORY.md\n# Memory\n- Workspace root uses ThinkSmart Systems multi-repo layout.\n### handoffs/LATEST.md\n# Latest Handoff\n- Finished OpenSpec alignment for System 1 memory routing.\n";

    let cases = eval_cases();
    let caps = [16usize, 32, 48, 64];

    let mut bm25_hits = 0usize;
    let mut bm25_expected = 0usize;
    let mut bm25_predicted = 0usize;
    let mut bm25_neg_total = 0usize;
    let mut bm25_neg_abstained = 0usize;
    let mut bm25_neg_noise_chars = 0usize;

    let mut stage1_hits_by_cap = vec![0usize; caps.len()];
    let mut stage1_bytes_by_cap = vec![0usize; caps.len()];
    let mut exported = Vec::new();

    println!(
        "\n=== OFFLINE MEMORY ROUTING EVAL ({} cases) ===",
        cases.len()
    );
    for case in &cases {
        let input = vec![ContentPart::text(case.query)];
        let bm25_bundle = build_turn_recall_bundle_for_turn(
            Some(temp.path()),
            Some(&input),
            None,
            Some(bootstrap),
        );
        let bm25_paths = extract_bundle_paths(bm25_bundle.as_deref());
        let bm25_chars = bm25_bundle.as_ref().map_or(0, String::len);
        let expected_set: BTreeSet<&str> = case.expected_paths.iter().copied().collect();

        if expected_set.is_empty() {
            bm25_neg_total += 1;
            if bm25_paths.is_empty() {
                bm25_neg_abstained += 1;
            }
            bm25_neg_noise_chars += bm25_chars;
        } else {
            bm25_expected += expected_set.len();
            bm25_predicted += bm25_paths.len();
            for p in &bm25_paths {
                if expected_set.contains(p.as_str()) {
                    bm25_hits += 1;
                }
            }
        }

        let recent_msgs = build_recent_messages(case.recent_turns);
        let short_circuited = should_short_circuit_query(case.query);
        let mut runs_by_cap = Vec::new();

        for (idx, &cap) in caps.iter().enumerate() {
            if let Some((canonical_root, query, _, ordered_paths)) =
                collect_hybrid_recall_candidates(
                    Some(temp.path()),
                    Some(&input),
                    None,
                    Some(bootstrap),
                    cap,
                )
            {
                let candidates =
                    materialize_candidates(temp.path(), &canonical_root, &query, &ordered_paths);
                let cand_paths: Vec<String> = candidates
                    .iter()
                    .map(|c| relative_memory_path_bare(temp.path(), &c.full_path))
                    .collect();
                let id_map: Vec<(String, String)> = candidates
                    .iter()
                    .map(|c| {
                        (
                            c.id.clone(),
                            relative_memory_path_bare(temp.path(), &c.full_path),
                        )
                    })
                    .collect();
                if !expected_set.is_empty() {
                    for exp in &expected_set {
                        if cand_paths.iter().any(|p| p == exp) {
                            stage1_hits_by_cap[idx] += 1;
                        }
                    }
                }
                let req = build_memory_routing_request(&query, &candidates, &recent_msgs);
                let req_bytes = serde_json::to_vec(&req).map_or(0, |v| v.len());
                stage1_bytes_by_cap[idx] += req_bytes;
                runs_by_cap.push(ExportedCapRun {
                    max_candidates: cap,
                    candidate_paths: cand_paths,
                    candidate_ids_to_paths: id_map,
                    request_bytes: req_bytes,
                    decision_request: req,
                });
            }
        }

        println!(
            "[{:5}] ({:?}) bm25={:?} | expected={:?}",
            case.id, case.category, bm25_paths, case.expected_paths
        );

        exported.push(ExportedEvalCase {
            id: case.id.to_string(),
            category: case.category,
            query: case.query.to_string(),
            expected_paths: case
                .expected_paths
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            bm25_selected_paths: bm25_paths,
            bm25_bundle_chars: bm25_chars,
            short_circuited,
            runs_by_cap,
        });
    }

    let bm25_recall = bm25_hits as f64 / bm25_expected.max(1) as f64;
    let bm25_precision = bm25_hits as f64 / bm25_predicted.max(1) as f64;
    let bm25_f1 = if bm25_recall + bm25_precision > 0.0 {
        2.0 * bm25_recall * bm25_precision / (bm25_recall + bm25_precision)
    } else {
        0.0
    };

    println!("\n--- BM25 Baseline Summary (positive=18, negative=6) ---");
    println!(
        "Recall@4: {:.1}% ({}/{}) | Precision@4: {:.1}% ({}/{}) | F1: {:.1}%",
        bm25_recall * 100.0,
        bm25_hits,
        bm25_expected,
        bm25_precision * 100.0,
        bm25_hits,
        bm25_predicted,
        bm25_f1 * 100.0
    );
    println!(
        "Abstention on True Negatives: {}/{} ({:.1}%) | Avg Noise Chars/Neg Turn: {:.0}",
        bm25_neg_abstained,
        bm25_neg_total,
        (bm25_neg_abstained as f64 / bm25_neg_total.max(1) as f64) * 100.0,
        bm25_neg_noise_chars as f64 / bm25_neg_total.max(1) as f64
    );

    println!("\n--- Stage 1 Hybrid Pool Upper-Bound Recall@K ---");
    for (idx, &cap) in caps.iter().enumerate() {
        let r = stage1_hits_by_cap[idx] as f64 / bm25_expected.max(1) as f64;
        let avg_kb = (stage1_bytes_by_cap[idx] as f64 / cases.len() as f64) / 1024.0;
        println!(
            "K={:2}: Stage1 Pool Recall = {:.1}% ({}/{}) | Avg DecisionRequest = {:.1} KB (~{:.0} est. tokens)",
            cap,
            r * 100.0,
            stage1_hits_by_cap[idx],
            bm25_expected,
            avg_kb,
            (avg_kb * 1024.0) / 4.0
        );
    }

    if let Ok(export_path) = std::env::var("ALAN_EVAL_EXPORT_PATH") {
        let json = serde_json::to_string_pretty(&exported).expect("serialize exported eval");
        fs::write(&export_path, json).expect("write exported eval json");
        println!("\nExported exact DecisionRequest payloads to: {export_path}");
    }
}

fn sparse_gen_resp(content: impl Into<String>) -> alan_llm::GenerationResponse {
    alan_llm::GenerationResponse {
        content: content.into(),
        thinking: None,
        thinking_signature: None,
        redacted_thinking: Vec::new(),
        tool_calls: Vec::new(),
        usage: None,
        finish_reason: None,
        warnings: Vec::new(),
        provider_response_id: None,
        provider_response_status: None,
    }
}

#[test]
fn sparse_generation_fast_path_decodes_valid_fenced_and_abstained_and_rejects_malformed() {
    use super::system1_routing::{
        ROUTING_SCORE_THRESHOLD, SPARSE_GENERATION_DEFAULT_TIMEOUT_MS,
        build_sparse_generation_routing_request, decode_sparse_generation_routing_response,
        effective_routing_timeout_ms_for_mode,
    };
    use crate::config::MemoryConfig;
    use alan_llm::{CalibrationKind, DecisionAnswer};

    let temp = TempDir::new().unwrap();
    let memory_dir = temp.path().join("memory-store");
    crate::prompts::ensure_memory_store_layout_at(&memory_dir).unwrap();
    fs::write(
        memory_dir.join("topics/oauth.md"),
        "# Vertex OAuth\nRefresh token after 55m.\n",
    )
    .unwrap();
    fs::write(
        memory_dir.join("topics/other.md"),
        "# Unrelated\nCSS grid notes.\n",
    )
    .unwrap();

    let user_input = [ContentPart::text("Follow the rule we agreed on last time")];
    let (canonical_root, query, _, ordered_paths) =
        collect_hybrid_recall_candidates(Some(&memory_dir), Some(&user_input), None, None, 48)
            .expect("expected hybrid candidates");
    let candidates = materialize_candidates(&memory_dir, &canonical_root, &query, &ordered_paths);
    let decision_req = build_memory_routing_request(&query, &candidates, &[]);
    let gen_req = build_sparse_generation_routing_request(&decision_req).expect("sparse gen req");
    assert_eq!(gen_req.max_tokens, Some(2048));
    assert_eq!(
        gen_req.reasoning.effort,
        Some(alan_llm::ReasoningEffort::Low)
    );
    assert!(gen_req.response_schema.is_some());

    let first_id = candidates[0].id.clone();
    let second_id = candidates[1].id.clone();
    for score in [0.0_f64, 0.25, 0.49, 0.50, 0.65, 0.70, 0.75, 0.96, 1.0] {
        let gen_resp = sparse_gen_resp(format!(
            "```json\n{{\"selected\":[{{\"id\":\"{first_id}\",\"score\":{score}}}]}}\n```"
        ));
        let decoded = decode_sparse_generation_routing_response(
            "openai_chat_completions_compatible",
            "deepseek-v4.1-flash",
            &decision_req,
            gen_resp,
        )
        .expect("valid sparse response");
        assert_eq!(decoded.calibration, CalibrationKind::Uncalibrated);
        decision_req
            .validate_response(&decoded)
            .expect("valid expected_score");
        assert!(matches!(
            decoded.answers.get(&first_id),
            Some(DecisionAnswer::Score { expected_score, .. }) if (*expected_score - score).abs() < 1e-6
        ));
        assert!(matches!(
            decoded.answers.get(&second_id),
            Some(DecisionAnswer::Score { expected_score, .. }) if *expected_score == 0.0
        ));
    }

    let bad_id = sparse_gen_resp("{\"selected\":[{\"id\":\"c999\",\"score\":0.9}]}");
    assert!(decode_sparse_generation_routing_response("p", "m", &decision_req, bad_id).is_err());

    let bad_score = sparse_gen_resp(format!(
        "{{\"selected\":[{{\"id\":\"{first_id}\",\"score\":1.5}}]}}"
    ));
    assert!(decode_sparse_generation_routing_response("p", "m", &decision_req, bad_score).is_err());

    let default_cfg = MemoryConfig::default();
    assert_eq!(
        effective_routing_timeout_ms_for_mode(&default_cfg, false),
        1_200
    );
    assert_eq!(
        effective_routing_timeout_ms_for_mode(&default_cfg, true),
        SPARSE_GENERATION_DEFAULT_TIMEOUT_MS
    );
    let custom_cfg = MemoryConfig {
        routing_timeout_ms: 2_500,
        ..MemoryConfig::default()
    };
    assert_eq!(
        effective_routing_timeout_ms_for_mode(&custom_cfg, false),
        2_500
    );
    assert_eq!(
        effective_routing_timeout_ms_for_mode(&custom_cfg, true),
        2_500
    );
    assert!((ROUTING_SCORE_THRESHOLD - 0.65).abs() < 1e-9);
}
