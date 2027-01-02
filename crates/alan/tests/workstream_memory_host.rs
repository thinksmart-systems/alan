//! Each test uses its own temporary System Store, runtime endpoint and loopback model.
//! Verify the reader's tool result and unrelated model calls, including memory consolidation.
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use alan_os_host::{
    HostCommandPlane, HostEndpointPaths, HostMountAccess, LocalAttachment, OpenSessionRequest,
    SessionMountSpec,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::Command;

#[path = "workstream_memory_host/coordination.rs"]
mod coordination;
#[path = "workstream_memory_host/recall.rs"]
mod recall;

const DECISION: &str = "Publish sapphire releases on Monday";
const READ_PATH: &str = "/memory/project-memory.md";
const ROOT_TASK: &str = "Delegate release calendar review";

fn command(home: &Path, project: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_alan"));
    cmd.current_dir(project)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", home)
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_RUNTIME_DIR", home.join("runtime"))
        .env("TMPDIR", home)
        .env("ALAN_NO_UPDATE_CHECK", "1")
        .kill_on_drop(true);
    cmd
}

async fn alan(home: &Path, project: &Path, args: &[&str]) -> Result<String> {
    let output = tokio::time::timeout(
        Duration::from_secs(30),
        command(home, project).args(args).output(),
    )
    .await??;
    ensure!(output.status.success(), "{args:?}: {output:?}");
    Ok(String::from_utf8(output.stdout)?)
}

fn tool(id: &str, name: &str, args: Value) -> Value {
    json!({"tool_calls":[{"index":0,"type":"function","id":id,
        "function":{"name":name,"arguments":args.to_string()}}]})
}

fn child_task(name: &str) -> String {
    format!("{name} checks the release calendar")
}

fn spawn(name: &str, read_memory: bool) -> Value {
    let mut args = json!({
        "role": "researcher", "task": child_task(name),
        "read_only": true, "stream_name": name, "persistence": "persistent",
        "scope": "Check the release calendar"
    });
    if read_memory {
        args["read_memory"] = json!(true);
    }
    tool(name, "spawn_subagent", args)
}

fn messages(request: &Value) -> impl Iterator<Item = &Value> {
    request["messages"].as_array().into_iter().flatten()
}

fn received(request: &Value, task: &str) -> bool {
    messages(request).any(|m| {
        m["role"] == "user"
            && m["content"]
                .as_str()
                .is_some_and(|text| text.starts_with(task))
    })
}

// Match the owning task and its receipts. Memory maintenance can arrive between any two calls.
fn respond(request: &Value, name: &str, allowed: bool) -> Result<Value> {
    if request["tools"].as_array().is_none_or(Vec::is_empty) {
        return Ok(json!({"content": r#"{"writes":[]}"#}));
    }
    let done = |id: &str| messages(request).any(|m| m["role"] == "tool" && m["tool_call_id"] == id);
    if received(request, ROOT_TASK) {
        if name == "review" && !done("writer") {
            return Ok(spawn("writer", false));
        }
        if !done(name) {
            return Ok(spawn(name, allowed));
        }
        return Ok(json!({"content": "root finished"}));
    }
    if received(request, &child_task("writer")) {
        let proposal = json!({"memory_proposals": [{"kind": "decision", "summary": DECISION}]});
        return Ok(json!({"content": proposal.to_string()}));
    }
    ensure!(
        received(request, &child_task(name)),
        "unexpected reader task"
    );
    if done("inspect") && name != "attached" && !done("recall") {
        return Ok(tool(
            "recall",
            "read_file",
            json!({"path": "/memory/recall/sapphire"}),
        ));
    }
    if done("inspect") {
        return Ok(json!({"content": "reader finished"}));
    }
    Ok(tool("inspect", "read_file", json!({"path": READ_PATH})))
}

async fn prepare_reply(
    socket: TcpStream,
    respond: impl FnOnce(&Value) -> Result<Value>,
    requests: &mut Vec<Value>,
) -> Result<Option<(TcpStream, String)>> {
    let mut reader = BufReader::new(socket);
    // A cancelled client may close a spare connection before sending HTTP.
    // Once any byte arrives, truncated headers and bodies remain failures.
    if reader.fill_buf().await?.is_empty() {
        return Ok(None);
    }
    let mut len = 0;
    loop {
        let mut line = String::new();
        ensure!(reader.read_line(&mut line).await? > 0);
        if line.trim().is_empty() {
            break;
        }
        if let Some((key, value)) = line.split_once(':')
            && key.eq_ignore_ascii_case("content-length")
        {
            len = value.trim().parse()?;
        }
    }
    let mut buf = vec![0; len];
    reader.read_exact(&mut buf).await?;
    let (mime, body) = if len == 0 {
        // The default connection may request a model catalog before generation.
        (
            "application/json",
            json!({"data":[{"id":"test","object":"model"}]}).to_string(),
        )
    } else {
        let req: Value = serde_json::from_slice(&buf)?;
        let delta = respond(&req)?;
        requests.push(req);
        let finish = if delta["tool_calls"].is_array() {
            "tool_calls"
        } else {
            "stop"
        };
        let chunk = json!({"id":"mock","object":"chat.completion.chunk","created":0,"model":"test",
            "choices":[{"index":0,"delta":delta,"finish_reason":finish}]});
        (
            "text/event-stream",
            format!("data: {chunk}\n\ndata: [DONE]\n\n"),
        )
    };
    let reply = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    // Start the stream before a test can park its body. Withholding HTTP
    // headers would block setup of every other request on this connection.
    let mut socket = reader.into_inner();
    socket.write_all(reply.as_bytes()).await?;
    Ok(Some((socket, body)))
}

#[tokio::test]
async fn model_counts_requests_not_connections_and_rejects_partial_input() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let mut requests = vec![];
    for input in [
        "",
        "POST / HTTP/1.1\r\n",
        "POST / HTTP/1.1\r\nContent-Length: 5\r\n\r\n{",
    ] {
        let mut client = TcpStream::connect(listener.local_addr()?).await?;
        client.write_all(input.as_bytes()).await?;
        client.shutdown().await?;
        let reply = prepare_reply(
            listener.accept().await?.0,
            |_| unreachable!(),
            &mut requests,
        )
        .await;
        if input.is_empty() {
            assert!(reply?.is_none());
        } else {
            assert!(reply.is_err());
        }
        assert!(requests.is_empty());
    }
    Ok(())
}

async fn run(
    listener: &TcpListener,
    reader: &str,
    allowed: bool,
    completion: &str,
    task: impl Future<Output = Result<String>>,
) -> Result<Vec<Value>> {
    let mut requests = vec![];
    tokio::pin!(task);
    loop {
        tokio::select! {
            result = &mut task => {
                ensure!(result?.contains(completion), "missing {completion}");
                break;
            }
            socket = listener.accept() => {
                if let Some((mut socket, reply)) = prepare_reply(socket?.0, |req| respond(req, reader, allowed), &mut requests).await? {
                    socket.write_all(reply.as_bytes()).await?;
                }
            }
        }
    }
    Ok(requests)
}

fn result_for(requests: &[Value], call: &str) -> Result<Value> {
    let message = requests
        .iter()
        .flat_map(messages)
        .find(|m| m["role"] == "tool" && m["tool_call_id"] == call)
        .with_context(|| format!("missing tool receipt for {call}"))?;
    Ok(serde_json::from_str(
        message["content"].as_str().context("missing tool output")?,
    )?)
}

async fn model(home: &Path, project: &Path) -> Result<TcpListener> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    alan(
        home,
        project,
        &[
            "account",
            "add",
            "custom",
            "--protocol",
            "openai_chat",
            "--base-url",
            &format!("http://{}/v1", listener.local_addr()?),
            "--model",
            "test",
            "--no-auth",
            "--default",
        ],
    )
    .await?;
    Ok(listener)
}

#[tokio::test]
async fn only_authorized_workstreams_retain_project_memory_across_restarts() -> Result<()> {
    let temp = tempfile::tempdir_in("/tmp")?;
    let home = temp.path().join("home");
    let project = temp.path().join("project");
    let other = temp.path().join("other");
    std::fs::create_dir_all(home.join("runtime"))?;
    for dir in [&project, &other] {
        std::fs::create_dir_all(dir)?;
        alan(&home, dir, &["project", "bind"]).await?;
    }
    let listener = model(&home, &project).await?;
    let mut source = String::new();
    for (dir, name, allowed) in [
        (&project, "review", true),
        (&project, "after-restart", true),
        (&project, "no-grant", false),
        (&other, "foreign", true),
    ] {
        let task = alan(&home, dir, &["--isolated", "-p", ROOT_TASK]);
        let requests = run(&listener, name, allowed, "root finished", task).await?;
        if name == "review" {
            let writer = result_for(&requests, "writer")?;
            assert_eq!(writer["stream_name"], "writer");
            let id = writer["child_run"]["rollout_id"]
                .as_str()
                .context("missing writer rollout")?;
            source = format!("rollout://{}", uuid::Uuid::parse_str(id)?);
            let receipt = &writer["memory_proposals_commit"];
            assert_eq!(
                receipt["committed"][0]["provenance_rollout"], source,
                "{receipt}"
            );
            assert_eq!(
                writer["structured_output"]["memory_proposals"][0]["summary"],
                DECISION
            );
        }
        let reader = result_for(&requests, name)?;
        assert_eq!(reader["stream_name"], name);
        assert_eq!(reader["status"], "completed");
        let task = child_task(name);
        let reader_requests: Vec<_> = requests.iter().filter(|req| received(req, &task)).collect();
        ensure!(
            !reader_requests.is_empty(),
            "missing reader request: {name}"
        );
        let result = result_for(&requests, "inspect")?;
        let expected = allowed && dir == &project;
        let recall = result_for(&requests, "recall")?;
        assert_eq!(recall["success"], allowed, "{name}: {recall}");
        if allowed {
            // read_file numbers text lines, and the query file is one compact JSON array.
            let line = recall["content"].as_str().context("missing recall")?;
            let hits: Vec<Value> = serde_json::from_str(
                line.strip_prefix("1| ")
                    .context("missing read_file line number")?,
            )?;
            assert_eq!(
                hits.iter()
                    .any(|h| h["relative_path"] == "project-memory.md"),
                expected,
                "{name}: {hits:?}"
            );
        }
        assert_eq!(result["success"], expected, "{name}: {result}");
        if expected {
            assert_eq!(result["path"], READ_PATH);
            let text = result["content"]
                .as_str()
                .context("missing memory file contents")?;
            assert!(
                text.contains(DECISION) && text.contains(&source),
                "{name}: {text}"
            );
        } else {
            assert!(
                !serde_json::to_string(&reader_requests)?.contains(DECISION),
                "{name} saw private context"
            );
        }
        // A denied read does not rule out unrelated model calls receiving the decision.
        if dir == &other {
            for req in &requests {
                let prompt = req["messages"][0]["content"].as_str().unwrap_or_default();
                let body = req.to_string();
                ensure!(
                    !body.contains(DECISION) && !body.contains(&source),
                    "foreign project received writer memory in {:.80}",
                    prompt
                );
            }
        }
    }
    Ok(())
}

async fn start_host(
    home: &Path,
    project: &Path,
) -> Result<(tokio::process::Child, HostEndpointPaths, Value)> {
    let mut host = command(home, project)
        .args(["host", "serve", "--no-auto-mount"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut lines = BufReader::new(host.stdout.take().context("missing host output")?).lines();
    let line = tokio::time::timeout(Duration::from_secs(30), lines.next_line())
        .await??
        .context("missing host ready")?;
    let ready: Value = serde_json::from_str(&line)?;
    assert_eq!(ready["type"], "instance_ready");
    let runtime = Path::new(ready["runtime_dir"].as_str().context("runtime")?);
    ensure!(runtime.canonicalize()?.starts_with(home.canonicalize()?));
    let paths = HostEndpointPaths::from_endpoint_dir(runtime)?;
    Ok((host, paths, ready))
}

#[tokio::test]
async fn independent_sessions_use_their_bound_project_on_one_live_host() -> Result<()> {
    let temp = tempfile::tempdir_in("/tmp")?;
    let home = temp.path().join("home");
    let a = temp.path().join("a");
    let b = a.join("b");
    std::fs::create_dir_all(home.join("runtime"))?;
    let unbound = temp.path().join("unbound");
    std::fs::create_dir_all(&unbound)?;
    const B: &str = "Publish amber releases on Tuesday";
    let mut keys = Vec::new();
    for (dir, note) in [(&a, DECISION), (&b, B)] {
        std::fs::create_dir_all(dir)?;
        let binding: Value =
            serde_json::from_str(&alan(&home, dir, &["project", "bind", "--json"]).await?)?;
        let key = binding["project_key"].as_str().context("missing binding")?;
        keys.push(key.to_owned());
        alan(
            &home,
            dir,
            &[
                "memory",
                "edit",
                "project-memory.md",
                "--domain",
                &format!("project:{key}"),
                "--content",
                note,
            ],
        )
        .await?;
    }
    assert_ne!(keys[0], keys[1]);
    alan(
        &home,
        &a,
        &[
            "host",
            "grant",
            "save",
            "outer",
            a.to_str().context("project path")?,
        ],
    )
    .await?;
    let listener = model(&home, &a).await?;
    let (mut host, paths, ready) = start_host(&home, &a).await?;
    let client = HostCommandPlane::new(paths.clone());
    let shell = alan_shell::Shell::new(LocalAttachment::new(paths.clone()).connect().await?.root);
    let catalog: Value = serde_json::from_slice(&shell.cat("/mnt/work/catalog").await?)?;
    assert_eq!(catalog["boot_id"], ready["boot_id"]);
    assert_eq!(catalog["project_key"], keys[0]);
    assert_eq!(catalog["root_pid"], ready["root_pid"]);

    let mount_b = |ephemeral| OpenSessionRequest {
        ephemeral_rollout: Some(ephemeral),
        // Desktop sends the primary project first, followed by additional mounts.
        host_mounts: vec![
            SessionMountSpec {
                host_path: b.clone(),
                access: HostMountAccess::ReadWrite,
                saved_grant_id: None,
                saved_grant_revision: None,
            },
            SessionMountSpec {
                host_path: unbound.clone(),
                access: HostMountAccess::ReadOnly,
                saved_grant_id: None,
                saved_grant_revision: None,
            },
        ],
        ..Default::default()
    };
    let fingerprint = async |agent: &str| -> Result<String> {
        let path = format!("{agent}/machine/ui/recovery");
        let recovery: Value = serde_json::from_slice(&shell.cat(&path).await?)?;
        Ok(recovery["active_project_fingerprint"]
            .as_str()
            .context("missing history fingerprint")?
            .to_owned())
    };
    let mut original = None;
    #[derive(Debug, Clone, Copy)]
    enum Via {
        Mounted,
        Temporary,
        Cli,
        Json,
        External,
        Nested,
        Root,
    }
    use Via::*;
    // The CLI selects by cwd without mounting it. A scoped client can also explicitly
    // mount B. Neither route should inherit A, or change what the live Root sees.
    let prompt = child_task("attached");
    for (via, dir, expected) in [
        (Mounted, &b, Some(B)),
        (Temporary, &b, None),
        (Cli, &a, Some(DECISION)),
        (Cli, &b, Some(B)),
        (Json, &b, Some(B)),
        (External, &b, None),
        (Nested, &b, Some(B)),
        (Cli, &unbound, None),
        (Cli, &a, Some(DECISION)),
        (Root, &a, Some(DECISION)),
    ] {
        let task = async {
            match via {
                Cli => alan(&home, dir, &["-p", &prompt]).await,
                Json => alan(&home, dir, &["--json", "-p", &prompt]).await,
                Root => send_prompt(&shell, "/agent/root", &prompt, "reader finished").await,
                Mounted | Temporary | External | Nested => {
                    let mut open = mount_b(matches!(via, Temporary));
                    open.external_trigger = matches!(via, External);
                    if matches!(via, Nested) {
                        open.cwd = Some("/mnt/grants/outer/b".into());
                        let mount = &mut open.host_mounts[0];
                        mount.host_path = a.clone();
                        mount.saved_grant_id = Some("outer".into());
                        mount.access = HostMountAccess::ReadWrite;
                    }
                    let session = client.open_session(open).await?;
                    assert_eq!(session.boot_id.to_string(), ready["boot_id"]);
                    assert_eq!(
                        serde_json::to_value(&session)?["project_key"].as_str(),
                        expected.map(|_| keys[1].as_str())
                    );
                    if matches!(via, Mounted) {
                        original = Some(fingerprint(&session.agent_path).await?);
                    }
                    let output =
                        send_prompt(&shell, &session.agent_path, &prompt, "reader finished")
                            .await?;
                    client.close_session(session.pid).await?;
                    Ok(output)
                }
            }
        };
        let requests = run(&listener, "attached", true, "reader finished", task)
            .await
            .with_context(|| format!("{via:?} in {dir:?}"))?;
        let result = result_for(&requests, "inspect")?;
        assert_eq!(
            result["success"],
            expected.is_some(),
            "{via:?} {dir:?}: {result}"
        );
        if let Some(note) = expected {
            assert_eq!(result["path"], READ_PATH);
            assert!(
                result["content"].as_str().is_some_and(|s| s.contains(note)),
                "{via:?} {dir:?}: {result}"
            );
        }
        let body = serde_json::to_string(&requests)?;
        for note in [DECISION, B] {
            if expected != Some(note) {
                assert!(!body.contains(note), "{via:?} {dir:?} received {note}");
            }
        }
        assert_eq!(paths.read_status()?.boot_id.to_string(), ready["boot_id"]);
    }
    // A new saved grant can replace the original binding in place. Keep
    // project memory, but never reuse a decision or resume fingerprint.
    let changed: Value = serde_json::from_str(
        &alan(
            &home,
            &b,
            &["project", "bind", "--grant", "outer", "--json"],
        )
        .await?,
    )?;
    assert_eq!(changed["project_key"], keys[1]);
    let replacement = client.open_session(mount_b(false)).await?;
    assert_eq!(replacement.project_key.as_ref(), Some(&keys[1]));
    assert_eq!(replacement.project_grant_ref.as_deref(), Some("outer"));
    assert_ne!(
        fingerprint(&replacement.agent_path).await?,
        *original.as_ref().unwrap()
    );
    client.close_session(replacement.pid).await?;
    // Rebinding the exact same directory must not restore the old project's history.
    alan(&home, &b, &["project", "unbind"]).await?;
    let rebound: Value =
        serde_json::from_str(&alan(&home, &b, &["project", "bind", "--json"]).await?)?;
    assert_ne!(
        rebound["project_key"]
            .as_str()
            .context("missing new binding")?,
        keys[1]
    );
    let fresh = client.open_session(mount_b(false)).await?;
    assert_eq!(
        serde_json::to_value(&fresh)?["project_key"],
        rebound["project_key"]
    );
    assert_ne!(
        fingerprint(&fresh.agent_path).await?,
        original.context("missing previous history")?
    );
    client.close_session(fresh.pid).await?;
    drop(host.stdin.take());
    ensure!(
        tokio::time::timeout(Duration::from_secs(15), host.wait())
            .await??
            .success()
    );
    Ok(())
}

async fn send_prompt(
    shell: &alan_shell::Shell,
    agent: &str,
    prompt: &str,
    expected: &str,
) -> Result<String> {
    let mut output = shell.tail(&format!("{agent}/io/output")).await?;
    shell
        .write(&format!("{agent}/io/input"), prompt.as_bytes())
        .await?;
    let mut contents = String::new();
    tokio::time::timeout(Duration::from_secs(15), async {
        while !contents.contains(expected) {
            contents.push_str(&String::from_utf8(output.read(4096).await?)?);
        }
        Ok::<_, anyhow::Error>(contents)
    })
    .await?
}

#[tokio::test]
async fn memory_audit_checks_original_host_recordings_without_touching_memory() -> Result<()> {
    use std::fs;

    let temp = tempfile::tempdir_in("/tmp")?;
    let home = temp.path().join("home");
    let a = temp.path().join("first");
    let b = temp.path().join("second");
    fs::create_dir_all(home.join("runtime"))?;
    fs::create_dir_all(&a)?;
    fs::create_dir_all(&b)?;
    let system = system_for(&home)?;
    let projects = system.memory_stores()?.join("project");
    let recordings = system.agent_runtime()?.rollouts;
    let listener = model(&home, &a).await?;
    let mut keys = vec![];
    let mut sources = vec![];
    for (dir, reader) in [(&a, "review"), (&b, "foreign")] {
        let binding: Value =
            serde_json::from_str(&alan(&home, dir, &["project", "bind", "--json"]).await?)?;
        let key = binding["project_key"].as_str().context("missing binding")?;
        keys.push(key.to_owned());
        let task = alan(&home, dir, &["--isolated", "-p", ROOT_TASK]);
        run(&listener, reader, true, "root finished", task).await?;
        // Each invocation leaves one writable Root recording. Children may have
        // read access but must never be assumed to own that store.
        let mut new = vec![];
        for entry in fs::read_dir(&recordings)? {
            let path = entry?.path();
            if path.extension().is_none_or(|ext| ext != "jsonl") {
                continue;
            }
            let text = fs::read_to_string(&path)?;
            let header: Value =
                serde_json::from_str(text.lines().next().context("empty recording")?)?;
            if header["memory_store_id"].is_string() {
                let id = header["rollout_id"]
                    .as_str()
                    .context("missing id")?
                    .to_owned();
                if !sources.contains(&id) {
                    new.push(id);
                }
            }
        }
        ensure!(
            new.len() == 1,
            "expected one writable recording for {reader}, found {}",
            new.len()
        );
        sources.extend(new);
    }

    let domain = format!("project:{}", keys[0]);
    let target = projects.join(&keys[0]);
    let topic = target.join("topics/team/mixed.md");
    fs::create_dir_all(topic.parent().context("topics")?)?;
    let missing = uuid::Uuid::new_v4();
    let text = format!(
        "---\nsource_rollouts: [{}, \"rollout://{}\", {}, \"../../foreign-path\"]\n---\n{DECISION}\n",
        sources[0], sources[1], missing,
    );
    fs::write(&topic, &text)?;
    // Simulate an old cross-store handoff with actual Host output. The quoted
    // second header and its ID in the body must not count as a second citation.
    let latest = target.join("handoffs/LATEST.md");
    let original = fs::read_to_string(&latest)?;
    let other = fs::read_to_string(projects.join(&keys[1]).join("handoffs/LATEST.md"))?;
    fs::write(&latest, format!("{other}\n{original}"))?;
    fs::write(target.join("episodic/misleading.md"), &other)?;
    let state = target.join(".dream-state.json");
    let history = json!({"processed_rollout_ids": [&sources[1], missing]}).to_string();
    fs::write(&state, &history)?;
    let before = snapshot_store(&projects)?;
    let rollouts_before = snapshot_store(&recordings)?;
    // The explicitly selected domain is independent of the invoking cwd.
    let output = alan(
        &home,
        &b,
        &["memory", "audit", "--domain", &domain, "--json"],
    )
    .await?;
    let human = alan(&home, &b, &["memory", "audit", "--domain", &domain]).await?;
    for private in [
        DECISION,
        &keys[1],
        &sources[1],
        "foreign-path",
        "System Store",
        "second/",
    ] {
        ensure!(
            !output.contains(private) && !human.contains(private),
            "audit leaked private data"
        );
    }
    let report: Value = serde_json::from_str(&output)?;
    assert_eq!(report["domain"], domain);
    assert_eq!(report["store_exists"], true);
    let entries = report["findings"].as_array().context("missing findings")?;
    let mixed: Vec<_> = entries
        .iter()
        .filter(|row| row["relative_path"] == "topics/team/mixed.md")
        .collect();
    assert_eq!(mixed.len(), 4, "{output}");
    assert_eq!(mixed[0]["classification"], "same_store");
    assert_eq!(mixed[1]["classification"], "foreign_store");
    assert_eq!(mixed[1]["source_index"], 2);
    assert_eq!(mixed[2]["reason"], "recording_unavailable");
    assert_eq!(mixed[3]["reason"], "invalid_reference");
    assert!(human.contains("topics/team/mixed.md#2  foreign_store"));
    let handoffs: Vec<_> = entries
        .iter()
        .filter(|r| r["relative_path"] == "handoffs/LATEST.md")
        .collect();
    assert_eq!(handoffs.len(), 1, "{output}");
    assert_eq!(handoffs[0]["classification"], "foreign_store");
    assert!(
        entries.iter().any(|r| r["relative_path"]
            .as_str()
            .is_some_and(|p| p.starts_with("episodic/"))
            && r["classification"] == "same_store"),
        "{output}"
    );
    assert!(entries.iter().any(
        |r| r["relative_path"] == "episodic/misleading.md" && r["classification"] == "unknown"
    ));
    assert!(entries.iter().any(|r| r["reason"] == "daily_log"
        && r["classification"] == "unknown"
        && r.get("source_index").is_none()));
    assert!(
        entries
            .iter()
            .any(|row| row["relative_path"] == "memory-proposals.json"
                && row["reason"] == "unscoped_recording"),
        "{output}"
    );
    assert_eq!(report["citations"]["foreign_store"], 2);
    assert_eq!(
        report["dream_history"],
        json!({"same_store":0,"foreign_store":1,"unknown":1})
    );

    let absent: Value = serde_json::from_str(
        &alan(
            &home,
            &a,
            &["memory", "audit", "--domain", "project:missing", "--json"],
        )
        .await?,
    )?;
    assert_eq!(absent["store_exists"], false);
    assert!(!projects.join("missing").exists());
    assert_eq!(snapshot_store(&projects)?, before);
    assert_eq!(snapshot_store(&recordings)?, rollouts_before);
    Ok(())
}

fn snapshot_store(
    root: &Path,
) -> Result<std::collections::BTreeMap<std::path::PathBuf, (std::time::SystemTime, u64)>> {
    let mut all = std::collections::BTreeMap::new();
    for entry in std::fs::read_dir(root)? {
        let path = entry?.path();
        let meta = path.symlink_metadata()?;
        if meta.is_dir() {
            all.extend(snapshot_store(&path)?);
        }
        all.insert(path, (meta.modified()?, meta.len()));
    }
    Ok(all)
}

#[cfg(unix)]
#[tokio::test]
async fn memory_audit_does_not_infer_missing_or_ambiguous_ownership() -> Result<()> {
    use std::{fs, os::unix::fs::symlink};
    use uuid::Uuid;

    let temp = tempfile::tempdir_in("/tmp")?;
    let home = temp.path();
    fs::create_dir_all(home.join("runtime"))?;
    let system = system_for(home)?;
    let domain = "project:one";
    let stores = system.memory_stores()?;
    let target = stores.join("project/one");
    let topics = target.join("topics");
    let rollouts = system.agent_runtime()?.rollouts;
    fs::create_dir_all(&topics)?;
    fs::create_dir_all(&rollouts)?;

    let header = |id: Uuid, store: Option<&str>| {
        json!({
            "type":"agent_machine_meta", "rollout_id":id, "process_path":"/agent/root",
            "started_at":"2026-12-01T00:00:00Z", "cwd":"/unrelated/private/project",
            "model":"fake", "memory_store_id":store,
        })
    };
    let [legacy, duplicate, invalid, busy, linked, corrupt, foreign] =
        std::array::from_fn(|_| Uuid::new_v4());
    let other = "a".repeat(64);
    fs::write(
        rollouts.join("legacy.jsonl"),
        format!(
            "{}\n{}\n",
            header(legacy, None),
            header(legacy, Some(&other))
        ),
    )?;
    fs::write(
        rollouts.join("one.jsonl"),
        header(duplicate, Some(&other)).to_string(),
    )?;
    fs::write(
        rollouts.join("two.jsonl"),
        header(duplicate, None).to_string(),
    )?;
    fs::write(
        rollouts.join("invalid.jsonl"),
        header(invalid, Some("bad")).to_string(),
    )?;
    let live = rollouts.join("live.jsonl");
    fs::write(&live, header(busy, Some(&other)).to_string())?;
    let lock = fs::File::open(live)?;
    lock.try_lock()?;
    let external = home.join("external.jsonl");
    fs::write(&external, header(linked, Some(&other)).to_string())?;
    symlink(&external, rollouts.join("linked.jsonl"))?;
    fs::write(
        rollouts.join(format!("{corrupt}.jsonl")),
        format!("corrupt\n{}", header(corrupt, Some(&other))),
    )?;
    fs::write(
        rollouts.join("finished.jsonl"),
        header(foreign, Some(&other)).to_string(),
    )?;

    let sources = [legacy, duplicate, invalid, busy, linked, corrupt, foreign];
    fs::write(
        topics.join("project-summary-active.json"),
        json!({
            "source_rollouts":sources, "revision_history":[{"source_rollouts":[foreign]}]
        })
        .to_string(),
    )?;
    fs::write(
        topics.join("project-summary-deleted.json"),
        json!({
            "deleted":true, "source_rollouts":[foreign]
        })
        .to_string(),
    )?;
    fs::write(
        topics.join("uncited.md"),
        format!("Only a body mention of rollout://{foreign}"),
    )?;
    symlink(&external, topics.join("external.md"))?;
    // Traversal must ignore linked subtrees, including cycles below nested topics.
    fs::create_dir(topics.join("team"))?;
    symlink(&target, topics.join("team/cycle"))?;
    let reflections = target.join("proposals/reflections");
    fs::create_dir_all(&reflections)?;
    fs::write(
        reflections.join("one.json"),
        json!({"evidence_rollouts": [legacy]}).to_string(),
    )?;
    let args = ["memory", "audit", "--domain", domain, "--json"];
    let report: Value = serde_json::from_str(&alan(home, home, &args).await?)?;
    let rows = report["findings"].as_array().context("missing findings")?;
    assert_eq!(report["total"], 9, "{report}");
    assert_eq!(
        report["citations"],
        json!({"same_store":0,"foreign_store":1,"unknown":8})
    );
    assert_eq!(rows[0]["relative_path"], "proposals/reflections/one.json");
    let reasons: Vec<_> = rows.iter().map(|row| row["reason"].as_str()).collect();
    assert_eq!(
        reasons,
        [
            "unscoped_recording",
            "unscoped_recording",
            "ambiguous_recording",
            "invalid_store_id",
            "recording_unavailable",
            "recording_unavailable",
            "recording_unavailable",
            "different_store_id",
            "no_citation",
        ]
        .map(Some)
    );
    let page: Value = serde_json::from_str(
        &alan(
            home,
            home,
            &[
                "memory", "audit", "--domain", domain, "--json", "--limit", "1", "--offset", "7",
            ],
        )
        .await?,
    )?;
    assert_eq!(page["total"], report["total"]);
    assert_eq!(page["citations"], report["citations"]);
    assert_eq!(page["findings"], json!([rows[7]]));
    ensure!(!report.to_string().contains("private/project"));
    symlink(&target, stores.join("project/linked"))?;
    for invalid_domain in ["project:linked", "all", "project:../one"] {
        let result = command(home, home)
            .args(["memory", "audit", "--domain", invalid_domain, "--json"])
            .output()
            .await?;
        ensure!(
            !result.status.success(),
            "accepted unsafe domain {invalid_domain}"
        );
    }
    Ok(())
}

fn system_for(home: &Path) -> Result<alan_os_host::SystemStorePaths> {
    let data = home.join(if cfg!(target_os = "macos") {
        "Library/Application Support"
    } else {
        "data"
    });
    alan_os_host::SystemStorePaths::from_data_dir(&data)
}
