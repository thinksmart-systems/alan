//! Replay approved historical sources in the production turn loop. No host FS or shell tools.
use super::*;
use serde_json::Value;
use std::time::Instant;

const OUTPUT_CAP: i32 = 16_384;
const MODEL: &str = "deepseek/deepseek-v4.1-flash";

#[derive(Default)]
struct Workspace {
    source: String,
    files: std::collections::BTreeMap<String, String>,
    actions: Vec<Value>,
}

struct SnapshotTool(&'static str, Arc<Mutex<Workspace>>, bool);

impl Tool for SnapshotTool {
    fn name(&self) -> &str {
        self.0
    }
    fn description(&self) -> &str {
        if self.2 {
            return if self.0 == "read_snapshot" {
                "Read a workspace file by alias. Lines start at 1, up to 200 lines per read."
            } else {
                "Replace one unique literal old substring with new in the named file. Include enough surrounding text."
            };
        }
        if self.0 == "read_snapshot" {
            "Read the sole writable file in the isolated repository snapshot. Lines start at 1."
        } else {
            "Replace exactly one unique literal old substring with new in the sole editable file. Include surrounding text for uniqueness."
        }
    }
    fn parameters_schema(&self) -> Value {
        let mut schema = if self.0 == "read_snapshot" {
            json!({"type":"object","properties":{"start":{"type":"integer"},"end":{"type":"integer"}},"additionalProperties":false})
        } else {
            json!({"type":"object","properties":{"old":{"type":"string"},"new":{"type":"string"}},"required":["old","new"],"additionalProperties":false})
        };
        if self.2 {
            schema["properties"]["file"] =
                json!({"type":"string","enum":["rpc","checkout","release","delivery"]});
            if schema["required"].is_null() {
                schema["required"] = json!([]);
            }
            schema["required"]
                .as_array_mut()
                .unwrap()
                .push(json!("file"));
        }
        schema
    }
    fn execute(&self, args: Value, _: &ToolContext) -> ToolResult {
        let mut file = self.1.lock().unwrap();
        let alias = args["file"].as_str().unwrap_or("");
        let source = if self.2 {
            let Some(source) = file.files.get_mut(alias) else {
                file.actions
                    .push(json!({"tool":self.0,"file":alias,"changed":false,"invalid":true}));
                return Box::pin(async { Ok(json!("Unknown file alias")) });
            };
            source
        } else {
            &mut file.source
        };
        let mut changed = false;
        let text = if self.0 == "read_snapshot" {
            let start = args["start"].as_u64().unwrap_or(1).max(1);
            let end = args["end"].as_u64().unwrap_or(start.saturating_add(159));
            source
                .lines()
                .skip((start - 1) as usize)
                .take((end.saturating_sub(start - 1)).min(200) as usize)
                .collect::<Vec<_>>()
                .join("\n")
        } else if let (Some(old), Some(new)) = (args["old"].as_str(), args["new"].as_str())
            && !old.is_empty()
            && old != new
            && source.matches(old).count() == 1
        {
            *source = source.replacen(old, new, 1);
            changed = true;
            "Applied one replacement.".to_string()
        } else {
            "Rejected. Read the current source and provide a unique nonempty old string and a different new string.".to_string()
        };
        file.actions
            .push(json!({"tool":self.0,"changed":changed,"file":alias}));
        Box::pin(async move { Ok(serde_json::to_value(ContentPart::text(text))?) })
    }
}

struct Meter {
    started: Instant,
    live: Option<Box<dyn LlmProvider>>,
    calls: Arc<Mutex<Vec<Value>>>,
    limits: [u64; 3],
    rejected: Arc<Mutex<Option<&'static str>>>,
}

fn safe_fixture(payload: &str) -> bool {
    !["/Users/", "/private/", "-----BEGIN PRIVATE KEY"]
        .iter()
        .any(|s| payload.contains(s))
}

fn host_path(payload: &str, home: &str) -> bool {
    (!home.is_empty() && home != "/" && payload.contains(home))
        || payload.contains("/private/var/folders/")
}

impl Meter {
    fn reject(&self, tag: &'static str) -> anyhow::Result<usize> {
        *self.rejected.lock().unwrap() = Some(tag);
        anyhow::bail!(tag)
    }

    fn begin(&self, req: &GenerationRequest, stream: bool) -> anyhow::Result<usize> {
        let summary = req.system_prompt.as_deref() == Some(crate::prompts::COMPACT_PROMPT)
            || req
                .messages
                .last()
                .is_some_and(|m| m.content.starts_with(crate::prompts::COMPACT_PROMPT.trim()));
        let payload = serde_json::to_string(&json!([req.system_prompt, req.tools, req.messages]))?;
        // All external input has passed the fixture guard. A synthetic path in
        // assistant-generated examples must not invalidate an isolated run.
        let home = std::env::var("HOME").unwrap_or_default();
        if host_path(&payload, &home) {
            return self.reject("host_path");
        }
        let limit = req.max_tokens.unwrap_or_default();
        if limit <= 0 || limit > if summary { 8192 } else { OUTPUT_CAP } {
            return self.reject("output_cap");
        }
        let mut calls = self.calls.lock().unwrap();
        let index = calls.len();
        // Reserve before dispatch, including failures without usage. No change to the request.
        let input = payload.len() as u64 + 4096;
        let mut used = [index as u64 + 1, input, limit as u64];
        for c in calls.iter() {
            used[1] += c["usage"]["prompt_tokens"]
                .as_u64()
                .filter(|n| *n > 0)
                .unwrap_or(c["reserve"].as_u64().unwrap());
            used[2] += c["usage"]["completion_tokens"]
                .as_u64()
                .filter(|n| *n > 0)
                .unwrap_or(c["limit"].as_u64().unwrap());
        }
        if used.iter().zip(self.limits).any(|(u, l)| *u > l) {
            return self.reject("budget");
        }
        let read = calls
            .iter()
            .rev()
            .find(|c| c["summary"] == true)
            .and_then(|c| c["checkpoint"].as_str())
            .is_some_and(|s| {
                !s.trim().is_empty() && req.messages.iter().any(|m| m.content.contains(s.trim()))
            });
        let unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs();
        calls.push(json!({"unix":unix,"start_ms":self.started.elapsed().as_millis(),"summary":summary,"read":read,"stream":stream,"limit":limit,"reserve":input,"usage":null,"effort":req.reasoning.effort}));
        eprintln!(
            "ENGINEERING call={} summary={summary} limit={limit} stream={stream}",
            index + 1
        );
        Ok(index)
    }
}

#[async_trait]
impl LlmProvider for Meter {
    fn provider_name(&self) -> &'static str {
        "openai_chat_completions_compatible"
    }
    async fn generate(&mut self, req: GenerationRequest) -> anyhow::Result<GenerationResponse> {
        let i = self.begin(&req, false)?;
        let result = if let Some(provider) = &mut self.live {
            provider.generate(req).await?
        } else {
            super::super::evidence_roundtrip::reply(
                "Offline checkpoint for the pending edit.",
                vec![],
            )
        };
        let c = &mut self.calls.lock().unwrap()[i];
        c["usage"] = json!(result.usage);
        c["finish"] = json!(result.finish_reason);
        if c["summary"] == true {
            c["checkpoint"] = json!(result.content);
        }
        Ok(result)
    }
    async fn generate_stream(
        &mut self,
        req: GenerationRequest,
    ) -> anyhow::Result<tokio::sync::mpsc::Receiver<StreamChunk>> {
        if self.live.is_none() {
            return Ok(response_stream(self.generate(req).await?));
        };
        let i = self.begin(&req, true)?;
        let mut source = self
            .live
            .as_mut()
            .unwrap()
            .generate_stream(req)
            .await
            .inspect_err(|error| {
                let mut calls = self.calls.lock().unwrap();
                calls[i]["error"] = json!(alan_llm::safe_failure_reason(error));
                if let Some(failure) = error.downcast_ref::<alan_llm::ProviderFailure>() {
                    calls[i]["http_status"] = json!(failure.http_status);
                }
            })?;
        let calls = self.calls.clone();
        let (tx, rx) = tokio::sync::mpsc::channel(16);
        tokio::spawn(async move {
            while let Some(part) = source.recv().await {
                {
                    let c = &mut calls.lock().unwrap()[i];
                    if let Some(u) = &part.usage {
                        c["usage"] = json!(u);
                    }
                    if let Some(f) = &part.finish_reason {
                        c["finish"] = json!(f);
                    }
                    if c["summary"] == true
                        && let Some(t) = &part.text
                    {
                        c["checkpoint"] = json!(format!(
                            "{}{t}",
                            c["checkpoint"].as_str().unwrap_or_default()
                        ));
                    }
                }
                if tx.send(part).await.is_err() {
                    break;
                }
            }
        });
        Ok(rx)
    }
}

// Frozen file-read exchanges are task inputs. They cannot invoke tools or force compaction.
fn append_history<'a>(
    state: &mut RuntimeLoopState,
    refs: &mut impl Iterator<Item = (usize, &'a Value)>,
    batch: Option<usize>,
) -> usize {
    let target = state.context_window_tokens() as usize * 73 / 100;
    let mut count = 0;
    while batch.map_or_else(
        || state.machine.estimated_prompt_tokens() < target,
        |n| count < n,
    ) {
        let Some((idx, item)) = refs.next() else {
            break;
        };
        let id = format!("history_{idx}");
        state
            .machine
            .add_assistant_message_with_tool_calls_and_reasoning(
                "",
                vec![ToolRequest {
                    id: id.clone(),
                    name: "read_reference".into(),
                    arguments: json!({"file":item["file"],"offset":item["offset"]}),
                }],
                None,
                None,
                &[],
            );
        // Paired arms replay identical structured chunks. Native file reads
        // use the same text payload as the live read_snapshot tool.
        let payload = if batch.is_some() {
            item["text"].clone()
        } else {
            serde_json::to_value(ContentPart::text(item["text"].as_str().unwrap())).unwrap()
        };
        state
            .machine
            .add_tool_message(&id, "read_reference", payload);
        count += 1;
    }
    count
}

#[tokio::test]
#[ignore = "scripts/harness/engineering.mjs supplies a pinned scenario"]
async fn engineering_history() {
    let case: Value = serde_json::from_slice(
        &std::fs::read(std::env::var("ALAN_ENGINEERING_CASE").unwrap()).unwrap(),
    )
    .unwrap();
    let live = std::env::var("ALAN_ENGINEERING_LIVE").as_deref() == Ok("commandcode");
    assert!(
        safe_fixture(&case.to_string()),
        "unapproved fixture material"
    );
    let mut key = String::new();
    if live {
        std::io::stdin().read_line(&mut key).unwrap();
        assert!(!key.trim().is_empty());
    }
    let mut config = Config::for_openai_chat_completions_compatible(
        key.trim(),
        Some("https://api.commandcode.ai/provider/v1"),
        Some(MODEL),
    );
    // Keep the replay budget stable when the interactive default changes.
    config.max_tokens = Some(OUTPUT_CAP);
    config.llm_provider_preset = Some(alan_llm::routing::ProviderPreset::CommandCode);
    let mut limits = serde_json::from_value::<[u64; 3]>(case["limits"].clone()).unwrap();
    let calls = Arc::new(Mutex::new(Vec::new()));
    // An explicit 32K control is the only override. Ordinary runs must use
    // the positive window discovered for this exact account model.
    if !case["window"].is_null() {
        assert_eq!(case["window"], 32_768);
        config.context_window_tokens = Some(32_768);
    }
    let rejected = Arc::new(Mutex::new(None));
    let mut catalog_window = None;
    let provider = if live {
        assert!(limits[0] > 1);
        limits[0] -= 1; // include GET /models in the request ceiling
        let provider =
            alan_llm::factory::create_provider(config.to_provider_config().unwrap()).unwrap();
        let models = provider
            .model_catalog()
            .await
            .expect("catalog request")
            .expect("empty catalog");
        catalog_window = models
            .iter()
            .find(|m| m.slug == MODEL && m.context_window_tokens > 0)
            .map(|m| m.context_window_tokens);
        assert!(
            catalog_window.is_some(),
            "missing Command Code context length"
        );
        config.apply_discovered_window(&models);
        Some(provider)
    } else {
        None
    };
    let meter = Meter {
        started: Instant::now(),
        live: provider,
        calls: calls.clone(),
        limits,
        rejected: rejected.clone(),
    };
    let endurance = case["arm"].is_string();
    let batch = case["batch"].as_u64().map(|n| n as usize);
    let files = if endurance {
        serde_json::from_value(case["files"].clone()).unwrap()
    } else {
        Default::default()
    };
    let workspace = Arc::new(Mutex::new(Workspace {
        source: case["source"].as_str().unwrap_or_default().into(),
        files,
        ..Default::default()
    }));
    let mut tools = ToolRegistry::new();
    for name in ["read_snapshot", "edit_snapshot"] {
        tools.register(SnapshotTool(name, workspace.clone(), endurance));
    }
    let mut state = create_test_state_with_provider_and_tools(meter, tools).await;
    state.runtime_config = RuntimeConfig::from(&config);
    state.core_config = config;
    let store = tempfile::tempdir().unwrap();
    if endurance {
        state.machine = AgentMachine::new_with_recorder_in_dir("/proc/1", MODEL, store.path())
            .await
            .unwrap();
        state.runtime_config.compaction_preserve_kv_cache_prefix = case["arm"] == "prefix";
        // Paired short-history arms differ only in elective pre-turn pressure.
        if batch.is_some() && case["arm"] != "full" {
            state.runtime_config.compaction_soft_trigger_ratio = 0.025;
        }
    }
    let cfg = &state.runtime_config;
    let runtime = json!({"timeout_secs":cfg.llm_request_timeout_secs,"catalog_window":catalog_window,"override":case["window"],"feedback":case["feedback"]==true,"model":MODEL,"live":live,"window":state.context_window_tokens(),
        "max":cfg.max_tokens,
        "keep":cfg.compaction_keep_last,"soft":cfg.compaction_soft_trigger_ratio,"hard":cfg.compaction_hard_trigger_ratio,
        "prefix":cfg.compaction_preserve_kv_cache_prefix,"temperature":cfg.temperature,"stream":format!("{:?}",cfg.streaming_mode)});
    println!("RUNTIME {runtime}");
    let mut refs = case["history"].as_array().unwrap().iter().enumerate();
    for (phase, input) in case["turns"].as_array().unwrap().iter().enumerate() {
        let mut recovered = false;
        if case["restart"].as_u64() == Some(phase as u64) {
            state.machine.flush_recorder().await.unwrap();
            let path = state.machine.rollout_path().unwrap().clone();
            let old = state.machine.tape_summary().map(str::to_owned);
            let count = state.machine.compaction_count();
            let len = state.machine.tape_len();
            state.machine = AgentMachine::new();
            state.machine =
                AgentMachine::load_from_rollout_in_dir(&path, "/proc/2", MODEL, store.path())
                    .await
                    .unwrap();
            recovered = state.machine.tape_summary() == old.as_deref()
                && count == state.machine.compaction_count()
                && state.machine.tape_len() == len;
            eprintln!(
                "RELOAD ok={recovered} lengths={len}/{} counts={count}/{}",
                state.machine.tape_len(),
                state.machine.compaction_count()
            );
        }
        let injected = if phase > 0 {
            append_history(&mut state, &mut refs, batch)
        } else {
            0
        };
        let before = state.machine.compaction_count();
        let start = calls.lock().unwrap().len();
        let estimate = state.machine.estimated_prompt_tokens();
        let now = Instant::now();
        let mut prompt = input.as_str().unwrap().to_owned();
        let smoke = if phase == 2 && case["feedback"] == true {
            let source = workspace.lock().unwrap().source.clone();
            let ok = smoke_check(case["task"].as_str().unwrap(), &source);
            prompt.push_str(if ok {
                "\n独立环境对上次编辑的公开冒烟检查通过，完整验收仍待执行。"
            } else {
                "\n独立环境对上次编辑的公开冒烟检查失败。请检查基本接口和导入，完整验收仍待执行。"
            });
            Some(ok)
        } else {
            None
        };
        let result = run_turn_with_cancel(
            &mut state,
            TurnRunKind::NewTurn,
            Some(vec![ContentPart::text(prompt)]),
            &mut |_: Event| async {},
            &CancellationToken::new(),
            None,
        )
        .await;
        let mut fresh = calls.lock().unwrap()[start..].to_vec();
        let committed = state.machine.tape_summary().is_some_and(|s| {
            fresh.iter().any(|c| {
                c["checkpoint"]
                    .as_str()
                    .is_some_and(|t| !t.trim().is_empty() && s.contains(t.trim()))
            })
        });
        let failure = result.as_ref().err().map(alan_llm::safe_failure_reason);
        // Only the equality witnesses and digest need to leave the process.
        for call in &mut fresh {
            use sha2::{Digest, Sha256};
            if let Some(summary) = call["checkpoint"].as_str() {
                call["checkpoint"] = json!(if summary.trim().is_empty() {
                    String::new()
                } else {
                    hex::encode(Sha256::digest(summary))
                });
            }
        }
        let mut ws = workspace.lock().unwrap();
        let reply = if endurance {
            state.machine.messages().last().and_then(|msg| {
                matches!(msg, Message::Assistant { .. }).then(|| msg.non_thinking_text_content())
            })
        } else {
            None
        };
        let report = json!({"files":ws.files,"reply":reply,"recovered":recovered,"phase":phase,"injected":injected,"estimate":estimate,"turn_ok":result.is_ok(),
            "elapsed_ms":now.elapsed().as_millis(),"compactions":state.machine.compaction_count()-before,
            "committed":committed,"calls":fresh,"source":ws.source,"actions":std::mem::take(&mut ws.actions),
            "failure":failure, "rejected": rejected.lock().unwrap().take(), "smoke": smoke});
        println!("PHASE {report}");
        if result.is_err() || (endurance && report["rejected"].is_string()) {
            break;
        }
    }
}

fn smoke_check(task: &str, source: &str) -> bool {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut child = Command::new("node")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../scripts/harness/engineering_grade.mjs"
        ))
        .arg("--smoke")
        .arg(task)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start public check");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(source.as_bytes())
        .unwrap();
    child.wait().unwrap().success()
}

#[test]
fn fixture_and_generated_path_guards_have_distinct_scopes() {
    let example = "/Users/example/checkout";
    assert!(!safe_fixture(example));
    assert!(!safe_fixture("/private/tmp/file"));
    assert!(!host_path(example, "/Users/local"));
    assert!(host_path("/Users/local/workspace", "/Users/local"));
    assert!(host_path("/private/var/folders/local", "/Users/local"));
}
