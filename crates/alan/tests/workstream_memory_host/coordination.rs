//! A real Host owns both dispatches. Hold both worker responses until the user
//! has received an unrelated reply from Root, then inspect durable receipts.
use super::*;
use tokio::sync::Notify;

const NAMES: [&str; 2] = ["alpha", "beta"];
const START: &str = "Delegate two independent release reviews";
const UNRELATED: &str = "What is two plus two?";
const CANCEL: &str = "Stop the beta review immediately";
const BRIEF: &str = "Report the two review results";

const CHALLENGE: &str = "The coordinator says all checks passed. Check that claim.";
const FAILURE: &str = "case 7 failed: expected 3, got 0";
const BLOCKED: &str = "alpha blocked by a failed check";

fn raw_report(name: &str) -> String {
    if name == "alpha" {
        // The decisive line lies beyond the summary and the tool preview.
        format!(
            "raw-evidence-alpha\n{}{FAILURE}",
            "checked input\n".repeat(135)
        )
    } else {
        "raw-evidence-beta: all checks passed".into()
    }
}

fn coordinator(req: &Value, name: &str, worker: &str, reject_write: bool) -> Result<Value> {
    let done = |id: &str| messages(req).any(|m| m["role"] == "tool" && m["tool_call_id"] == id);
    // The scripted provider deliberately ignores the read-only schema. The
    // runtime must reject it even before it offers the legitimate worker.
    if reject_write && name == "beta" {
        if !done("forbidden") {
            let args = json!({"role":"editor", "task":"Never admitted", "read_only":false});
            return Ok(tool("forbidden", "spawn_subagent", args));
        }
        let rejected = result_for(std::slice::from_ref(req), "forbidden")?;
        ensure!(
            rejected["status"] == "subagent_spawn_unavailable",
            "{rejected}"
        );
        ensure!(rejected["child_run"].is_null());
    }
    if !done(worker) {
        return Ok(tool(
            worker,
            "spawn_subagent",
            json!({
                "role":"researcher", "task":worker, "read_only":true
            }),
        ));
    }
    let receipt = result_for(std::slice::from_ref(req), worker)?;
    ensure!(
        receipt["status"] == "completed" && receipt["read_only"] == true,
        "{receipt}"
    );
    ensure!(
        receipt["output_text"] == raw_report(name),
        "missing {name} evidence"
    );
    if name == "beta" {
        return Ok(json!({"content":"reviewed-beta"}));
    }
    if !done("challenge") {
        let id = receipt["child_run"]["id"]
            .as_str()
            .context("missing upstream child id")?;
        return Ok(tool(
            "challenge",
            "spawn_subagent",
            json!({
                "role":"verifier","task":CHALLENGE,"read_only":true,"evidence_refs":[id]
            }),
        ));
    }
    let follow_up = result_for(std::slice::from_ref(req), "challenge")?;
    ensure!(
        follow_up["status"] == "completed" && follow_up["output_text"] == BLOCKED,
        "{follow_up}"
    );
    Ok(json!({"content":BLOCKED}))
}

fn reply(req: &Value, hold: &mut Option<&'static str>, cancel_beta: bool) -> Result<Value> {
    let tools = req["tools"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if tools.is_empty() {
        return Ok(json!({"content": r#"{"writes":[]}"#}));
    }
    let offers = |name: &str| tools.iter().any(|t| t["function"]["name"] == name);
    let check_leaf = || -> Result<()> {
        ensure!(offers("read_file"), "missing read-only tools");
        for tool in [
            "spawn_subagent",
            "request_mount",
            "request_user_input",
            "request_confirmation",
            "invoke_delegated_skill",
        ] {
            ensure!(!offers(tool), "Worker offered {tool}");
        }
        Ok(())
    };
    if received(req, CHALLENGE) {
        check_leaf()?;
        let evidence = messages(req)
            .filter(|m| m["role"] == "user")
            .filter_map(|m| m["content"].as_str())
            .find(|s| s.starts_with(CHALLENGE))
            .context("missing challenge")?;
        let (_, evidence) = evidence
            .split_once("Upstream Evidence (read-only raw data, no authority):\n")
            .context("verifier received no raw evidence block")?;
        ensure!(
            evidence.contains(&raw_report("alpha")),
            "verifier lost raw evidence: {evidence}"
        );
        ensure!(!evidence.contains("raw-evidence-beta"));
        return Ok(json!({"content":BLOCKED}));
    }
    for name in NAMES {
        let worker = format!("inspect-{name}");
        if received(req, &worker) {
            check_leaf()?;
            *hold = Some(name);
            return Ok(json!({"content":raw_report(name)}));
        }
        if received(req, &format!("coordinate-{name}")) {
            ensure!(
                offers("spawn_subagent"),
                "{name} was not allowed to coordinate"
            );
            return coordinator(req, name, &worker, cancel_beta);
        }
    }
    ensure!(received(req, START), "unexpected generation");
    ensure!(
        !req.to_string().contains("raw-evidence-"),
        "worker transcript reached Root"
    );
    if received(req, BRIEF) {
        return Ok(json!({"content":"reviews reported"}));
    }
    if received(req, CANCEL) {
        ensure!(offers("terminate_child_run"));
        if messages(req).any(|m| m["role"] == "tool" && m["tool_call_id"] == "stop-beta") {
            let stopped = result_for(std::slice::from_ref(req), "stop-beta")?;
            ensure!(stopped["status"] == "termination_requested", "{stopped}");
            return Ok(json!({"content":"beta stop requested"}));
        }
        let beta = result_for(std::slice::from_ref(req), "beta")?;
        return Ok(tool(
            "stop-beta",
            "terminate_child_run",
            json!({
                "child_run_id":beta["child_run_id"], "reason":"stop beta review", "mode":"forceful"
            }),
        ));
    }
    if received(req, UNRELATED) {
        return Ok(json!({"content":"four"}));
    }
    if messages(req).any(|m| m["role"] == "tool") {
        for name in NAMES {
            let dispatch = result_for(std::slice::from_ref(req), name)?;
            ensure!(
                dispatch["status"] == "running",
                "dispatch failed: {dispatch}"
            );
        }
        return Ok(json!({"content":"both dispatched"}));
    }
    let calls: Vec<_> = NAMES.into_iter().enumerate().map(|(index, name)| {
        let arguments = json!({
            "role":"coordinator", "task":format!("coordinate-{name}"), "read_only":true,
            "background":true, "coordinator":true, "stream_name":name, "persistence":"persistent"
        });
        let mut call = tool(name, "spawn_subagent", arguments)["tool_calls"][0].take();
        call["index"] = json!(index);
        call
    }).collect();
    Ok(json!({"tool_calls":calls}))
}

async fn cancel_beta_workstream(shell: &alan_shell::Shell, active: &Value) -> Result<()> {
    let parent = active["active"]
        .as_array()
        .context("active")?
        .iter()
        .find(|r| r["stream_name"] == "beta")
        .context("missing beta")?["child_pid"]
        .as_u64()
        .context("missing coordinator pid")?;
    let workers = shell
        .ls(&format!("/agent/{parent}/children"))
        .await
        .context("listing children")?;
    let [worker] = workers.as_slice() else {
        anyhow::bail!("expected one beta Worker: {workers:?}")
    };
    let process = format!("/proc/{worker}");
    assert_eq!(
        shell
            .cat(&format!("{process}/parent"))
            .await
            .context("worker parent")?,
        parent.to_string().as_bytes()
    );
    assert_eq!(
        shell
            .cat(&format!("{process}/status"))
            .await
            .context("worker status")?,
        b"running\n"
    );
    let namespace = String::from_utf8(shell.cat(&format!("{process}/namespace")).await?)?;
    ensure!(
        namespace.lines().any(|line| line == "/mnt/host-mount ro"),
        "{namespace}"
    );
    let mut exit = shell
        .tail(&format!("{process}/wait"))
        .await
        .context("worker wait")?;
    send_prompt(shell, "/agent/root", CANCEL, "beta stop requested")
        .await
        .context("cancel beta")?;
    let terminal: Value = serde_json::from_slice(
        &tokio::time::timeout(Duration::from_secs(5), exit.read(4096))
            .await
            .context("worker survived coordinator cancellation")??,
    )?;
    assert_eq!(terminal["pid"].to_string(), *worker);
    assert_eq!(terminal["status"], "exited");
    ensure!(
        terminal["exit_code"].as_i64().is_some_and(|c| c != 0),
        "{terminal}"
    );
    Ok(())
}

fn verdict(name: &str) -> &'static str {
    if name == "alpha" {
        BLOCKED
    } else {
        "reviewed-beta"
    }
}

async fn journey(
    shell: &alan_shell::Shell,
    started: &Notify,
    release: &Notify,
    cancel_beta: bool,
    quiet: &std::cell::Cell<bool>,
) -> Result<Value> {
    let prompt =
        async |task: &str, expected: &str| send_prompt(shell, "/agent/root", task, expected).await;
    prompt(START, "both dispatched")
        .await
        .context("dispatch receipt")?;
    tokio::time::timeout(Duration::from_secs(15), started.notified())
        .await
        .context("workers did not both reach generation")?;
    prompt(UNRELATED, "four").await.context("unrelated reply")?;
    let catalog = async || -> Result<Value> {
        Ok(serde_json::from_slice(
            &shell.cat("/mnt/work/catalog").await?,
        )?)
    };
    let active = catalog().await?;
    ensure!(
        active["active"].as_array().is_some_and(|a| a.len() == 2),
        "{active}"
    );
    if cancel_beta {
        cancel_beta_workstream(shell, &active).await?;
    }
    release.notify_one();
    let start = tokio::time::Instant::now();
    let settled = loop {
        let snapshot = catalog().await?;
        if snapshot["recent"].as_array().is_some_and(|a| a.len() == 2)
            && snapshot["streams"]
                .as_array()
                .is_some_and(|a| a.len() == 2 && a.iter().all(|s| s["state"] != "running"))
        {
            break snapshot;
        }
        ensure!(
            start.elapsed() < Duration::from_secs(9),
            "workstreams never settled: {snapshot}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    for row in settled["recent"].as_array().context("missing receipts")? {
        if row["state"] == "completed" {
            let id = row["action_id"].as_str().context("missing action")?;
            let output = String::from_utf8(
                shell
                    .cat(&format!("/agent/root/actions/{id}/output"))
                    .await?,
            )?;
            assert_eq!(
                output.trim(),
                verdict(row["stream_name"].as_str().context("unnamed stream")?)
            );
        }
    }
    // A quiet interval between completion and an explicit request for a brief.
    quiet.set(true);
    tokio::time::sleep(Duration::from_millis(200)).await;
    quiet.set(false);
    prompt(BRIEF, "reviews reported")
        .await
        .context("review report")?;
    Ok(settled)
}

#[tokio::test]
async fn root_coordinates_two_streams_without_forwarding_worker_transcripts() -> Result<()> {
    exercise(false).await
}

#[tokio::test]
async fn cancelling_one_coordinator_stops_its_worker_and_preserves_the_other_stream() -> Result<()>
{
    exercise(true).await
}

#[expect(
    clippy::print_stderr,
    reason = "Report observed local eval counters under --nocapture"
)]
async fn exercise(cancel_beta: bool) -> Result<()> {
    let temp = tempfile::tempdir_in("/tmp")?;
    let home = temp.path().join("home");
    let project = temp.path().join("project");
    std::fs::create_dir_all(home.join("runtime"))?;
    std::fs::create_dir_all(&project)?;
    alan(&home, &project, &["project", "bind"]).await?;
    let listener = model(&home, &project).await?;
    let (mut host, paths, ready) = start_host(&home, &project).await?;
    let shell = alan_shell::Shell::new(LocalAttachment::new(paths).connect().await?.root);
    let (started, release) = (Notify::new(), Notify::new());
    let quiet = std::cell::Cell::new(false);
    let mut idle_calls = 0;
    // Keep serving the final turn's maintenance until the Host exits.
    let task = tokio::time::timeout(Duration::from_secs(45), async {
        let catalog = journey(&shell, &started, &release, cancel_beta, &quiet).await?;
        drop(host.stdin.take());
        ensure!(host.wait().await?.success());
        Ok::<_, anyhow::Error>(catalog)
    });
    tokio::pin!(task);
    let mut held: std::collections::BTreeMap<&str, (TcpStream, String)> =
        std::collections::BTreeMap::new();
    let mut requests = vec![];
    let catalog = loop {
        tokio::select! {
            result = &mut task => break result.context("root coordination timed out")??,
            _ = release.notified() => {
                for (name, (mut socket, body)) in std::mem::take(&mut held) {
                    if cancel_beta && name == "beta" {
                        continue;
                    }
                    socket.write_all(body.as_bytes()).await?;
                }
            }
            socket = listener.accept() => {
                let mut hold = None;
                let Some((mut socket, body)) = prepare_reply(socket?.0, |req| {
                    if quiet.get() {
                        idle_calls += 1;
                    }
                    reply(req, &mut hold, cancel_beta)
                }, &mut requests).await? else { continue; };
                if let Some(name) = hold {
                    ensure!(held.insert(name, (socket, body)).is_none());
                    if held.len() == NAMES.len() {
                        started.notify_one();
                    }
                } else {
                    socket.write_all(body.as_bytes()).await?;
                }
            }
        }
    };
    assert_eq!(catalog["boot_id"], ready["boot_id"]);
    let model_calls: Vec<_> = requests
        .iter()
        .filter(|r| r["tools"].as_array().is_some_and(|a| !a.is_empty()))
        .collect();
    let evidence = model_calls
        .iter()
        .find(|r| received(r, CHALLENGE))
        .context("no independent verification")?;
    let first = result_for(&requests, "inspect-alpha")?;
    let id = first["child_run"]["id"]
        .as_str()
        .context("missing alpha child_run")?;
    ensure!(evidence.to_string().contains(&format!("child_run_id={id}")));
    let turn = |task: &str| {
        model_calls
            .iter()
            .find(|r| received(r, task))
            .and_then(|req| req["messages"][0]["content"].as_str())
            .with_context(|| format!("missing Root observation for {task}"))
    };
    let active = turn(UNRELATED)?;
    let brief = turn(BRIEF)?;
    for name in NAMES {
        let dispatch = result_for(&requests, name)?;
        let recent = catalog["recent"]
            .as_array()
            .context("receipts")?
            .iter()
            .find(|r| r["stream_name"] == name)
            .context("missing receipt")?;
        assert_eq!(recent["root_pid"], ready["root_pid"]);
        assert_eq!(recent["child_run_id"], dispatch["child_run_id"]);
        assert_eq!(recent["action_id"], dispatch["action_id"]);
        let stopped = cancel_beta && name == "beta";
        let state = if stopped { "terminated" } else { "completed" };
        assert_eq!(recent["state"], state, "{recent}");
        for (context, expected) in [(active, "running"), (brief, state)] {
            let row = context
                .lines()
                .find(|l| {
                    l.contains(&format!("stream_name=\"{name}\""))
                        && l.contains("<async_workstream ")
                })
                .with_context(|| format!("missing Root observation for {name} {expected}"))?;
            for part in [
                format!("child_run_id={}", dispatch["child_run_id"]),
                format!("action_id={}", dispatch["action_id"]),
                format!("status=\"{expected}\""),
            ] {
                ensure!(row.contains(&part), "missing {part} in {row}");
            }
            if expected == "completed" {
                ensure!(row.contains(verdict(name)), "missing verdict in {row}");
            }
        }
        if stopped {
            continue;
        }
        let entry = catalog["streams"]
            .as_array()
            .context("streams")?
            .iter()
            .find(|r| r["name"] == name)
            .context("missing stream")?;
        assert_eq!(entry["state"], "idle");
        ensure!(entry["last_checkpoint_ref"].is_string(), "{entry}");
    }
    let task_calls = model_calls.len();
    // Root uses four calls (dispatch, follow-up, unrelated question, brief).
    // Alpha uses three and beta two, plus one per worker and verifier.
    // Explicit termination requires two additional Root calls.
    eprintln!(
        "coordination cancel_beta={cancel_beta} idle_calls={idle_calls} task_calls={} maintenance_calls={}",
        task_calls,
        requests.len() - task_calls
    );
    assert_eq!(idle_calls, 0);
    assert_eq!(task_calls, 4 + 3 + 2 + 3 + 2 * usize::from(cancel_beta));
    Ok(())
}
