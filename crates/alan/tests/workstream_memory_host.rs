//! Each isolated CLI exits before the next starts, sharing one temporary System Store.
//! Only the writer emits the decision. Check what the model actually receives in the
//! reader's tool result. Check unrelated model calls too, including memory consolidation.
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::Command;

const DECISION: &str = "Publish sapphire releases on Monday";
const READ_PATH: &str = "/memory/project-memory.md";
const ROOT_TASK: &str = "Delegate release calendar review";

async fn alan(home: &Path, project: &Path, args: &[&str]) -> Result<String> {
    let output = tokio::time::timeout(
        Duration::from_secs(30),
        Command::new(env!("CARGO_BIN_EXE_alan"))
            .current_dir(project)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", home)
            .env("XDG_DATA_HOME", home.join("data"))
            .env("XDG_RUNTIME_DIR", home.join("runtime"))
            .env("TMPDIR", home)
            .env("ALAN_NO_UPDATE_CHECK", "1")
            .kill_on_drop(true)
            .args(args)
            .output(),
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
    if done("inspect") {
        return Ok(json!({"content": "reader finished"}));
    }
    Ok(tool("inspect", "read_file", json!({"path": READ_PATH})))
}

async fn serve(
    socket: TcpStream,
    name: &str,
    allowed: bool,
    requests: &mut Vec<Value>,
) -> Result<()> {
    let mut reader = BufReader::new(socket);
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
        let delta = respond(&req, name, allowed)?;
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
        "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    reader.into_inner().write_all(reply.as_bytes()).await?;
    Ok(())
}

async fn run(
    listener: &TcpListener,
    home: &Path,
    project: &Path,
    reader: &str,
    allowed: bool,
) -> Result<Vec<Value>> {
    let mut requests = vec![];
    let task = alan(home, project, &["--isolated", "-p", ROOT_TASK]);
    tokio::pin!(task);
    loop {
        tokio::select! {
            result = &mut task => {
                ensure!(result?.contains("root finished"), "incomplete root");
                break;
            }
            socket = listener.accept() => {
                serve(socket?.0, reader, allowed, &mut requests).await?;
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
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    alan(
        &home,
        &project,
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
    let mut source = String::new();
    for (dir, name, allowed) in [
        (&project, "review", true),
        (&project, "after-restart", true),
        (&project, "no-grant", false),
        (&other, "foreign", true),
    ] {
        let requests = run(&listener, &home, dir, name, allowed).await?;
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
