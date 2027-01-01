//! Exercise the product Store assembly, the attached RPC binary and the offline CLI.
use super::*;

const QUERY: &str = "项目  build%2F";

async fn rpc(home: &Path, project: &Path, target: &str, query: &str) -> Result<Value> {
    let mut child = command(home, project)
        .args(["rpc", "--attach", "--target", target])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut output = BufReader::new(child.stdout.take().context("missing RPC output")?).lines();
    let mut input = child.stdin.take().context("missing RPC input")?;
    let request = json!({"id":"lookup", "command":"memory_recall", "query":query});
    input.write_all(format!("{request}\n").as_bytes()).await?;
    let result = tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(line) = output.next_line().await? {
            let frame: Value = serde_json::from_str(&line)?;
            if frame["type"] == "response" && frame["id"] == "lookup" {
                return Ok::<_, anyhow::Error>(frame);
            }
        }
        anyhow::bail!("no correlated response from {target}")
    })
    .await??;
    drop(input);
    ensure!(
        tokio::time::timeout(Duration::from_secs(10), child.wait())
            .await??
            .success()
    );
    Ok(result)
}

async fn offline(home: &Path, project: &Path, domain: &str) -> Result<Value> {
    let output = alan(
        home,
        project,
        &[
            "memory", "list", "--domain", domain, "--query", QUERY, "--json",
        ],
    )
    .await?;
    let report: Value = serde_json::from_str(&output)?;
    Ok(report["hits"].clone())
}

#[tokio::test]
async fn mounted_recall_follows_the_attached_process_and_preserves_cli_rankings() -> Result<()> {
    let temp = tempfile::tempdir_in("/tmp")?;
    let home = temp.path().join("home");
    let a = temp.path().join("a");
    let b = temp.path().join("b");
    std::fs::create_dir_all(home.join("runtime"))?;
    let mut domains = Vec::new();
    for (dir, label) in [(&a, "alpha"), (&b, "bravo")] {
        std::fs::create_dir_all(dir)?;
        let binding: Value =
            serde_json::from_str(&alan(&home, dir, &["project", "bind", "--json"]).await?)?;
        let domain = format!(
            "project:{}",
            binding["project_key"].as_str().context("missing binding")?
        );
        alan(
            &home,
            dir,
            &[
                "memory",
                "edit",
                "same.md",
                "--domain",
                &domain,
                "--content",
                &format!("项目 build {label} \"check\"\n第二行"),
            ],
        )
        .await?;
        domains.push(domain);
    }
    let _provider = model(&home, &a).await?;
    let (mut host, paths, _) = start_host(&home, &a).await?;
    let client = HostCommandPlane::new(paths.clone());
    let shell = alan_shell::Shell::new(LocalAttachment::new(paths.clone()).connect().await?.root);
    let all: Value =
        serde_json::from_slice(&shell.cat(&format!("/mnt/mem/recall/{QUERY}")).await?)?;
    assert_eq!(all, offline(&home, &a, "all").await?);
    assert_eq!(all.as_array().context("expected array")?.len(), 2);
    assert_ne!(all[0]["domain"], all[1]["domain"]);
    for hit in all.as_array().context("missing hits")? {
        assert_eq!(hit["relative_path"], "same.md");
    }
    let open = |temporary| OpenSessionRequest {
        ephemeral_rollout: Some(temporary),
        host_mounts: vec![SessionMountSpec {
            host_path: b.clone(),
            access: HostMountAccess::ReadWrite,
            saved_grant_id: None,
            saved_grant_revision: None,
        }],
        ..Default::default()
    };
    let process = client.open_session(open(false)).await?;
    for (target, domain) in [
        ("/agent/root", &domains[0]),
        (process.agent_path.as_str(), &domains[1]),
    ] {
        let expected = offline(&home, &a, domain).await?;
        assert_eq!(expected.as_array().context("expected array")?.len(), 1);
        assert_eq!(expected[0]["domain"], *domain);
        let view: Value = serde_json::from_slice(
            &shell
                .cat(&format!("/mnt/mem/{domain}/recall/{QUERY}"))
                .await?,
        )?;
        assert_eq!(view, expected);
        let response = rpc(&home, &a, target, &format!("  {QUERY}  ")).await?;
        assert_eq!(response["success"], true, "{response}");
        assert_eq!(
            response["data"],
            json!({"query":QUERY,"path":format!("/memory/recall/{QUERY}"),"result":expected})
        );
        assert!(
            !response
                .to_string()
                .contains(home.to_string_lossy().as_ref())
        );
    }
    let empty = rpc(&home, &a, &process.agent_path, "nonmatchingword").await?;
    assert_eq!(empty["data"]["result"], json!([]));
    let invalid = rpc(&home, &a, &process.agent_path, "x/y").await?;
    assert_eq!(invalid["success"], false);
    client.close_session(process.pid).await?;
    let volatile = client.open_session(open(true)).await?;
    let unavailable = rpc(&home, &a, &volatile.agent_path, QUERY).await?;
    assert_eq!(unavailable["success"], false, "{unavailable}");
    client.close_session(volatile.pid).await?;
    drop(host.stdin.take());
    ensure!(
        tokio::time::timeout(Duration::from_secs(15), host.wait())
            .await??
            .success()
    );
    Ok(())
}
