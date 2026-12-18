use super::*;

impl Session {
    pub(super) async fn actions(
        &self,
        agent: &str,
        completed: &mut Vec<crate::work::Completion>,
        messages: &mut [Message],
    ) -> Vec<ActionReceipt> {
        let mut outputs = Vec::new();
        let candidates = std::mem::take(completed);
        let mut ids = self
            .numbered(&format!("{agent}/actions"), 'a')
            .await
            .unwrap_or_default();
        if ids.len() > MAX_ACTIONS {
            ids.drain(..ids.len() - MAX_ACTIONS);
        }
        let mut out = Vec::with_capacity(ids.len());
        for (id, _) in ids {
            let base = format!("{agent}/actions/{id}");
            let sh = &self.shell;
            let status = lossy(sh.cat(&format!("{base}/status")).await);
            if status.is_empty() {
                continue;
            }
            let result = lossy(sh.cat(&format!("{base}/result")).await);
            if status.trim() == "completed"
                && let Some(item) = candidates
                    .iter()
                    .find(|c| c.action_id == id && c.matches_action(&result))
            {
                completed.push(item.clone());
            }
            if matches!(status.trim(), "completed" | "failed" | "cancelled")
                && messages.iter().any(|m| m.command_id.is_some())
                && let Ok(value) = serde_json::from_str::<Value>(&result)
                && let Some(call) = value["call_id"].as_str()
                && let Some(index) = messages
                    .iter()
                    .position(|m| m.command_id.as_deref() == Some(call))
                && let Some(code) = value["exit_code"]
                    .as_i64()
                    .and_then(|n| i32::try_from(n).ok())
            {
                outputs.push((index, id.clone(), code));
            }
            out.push(ActionReceipt::from_files(
                &id,
                &lossy(sh.cat(&format!("{base}/name")).await),
                &status,
                &result,
            ));
        }
        // A command's submission ID is its call ID. Never infer a pairing from
        // command text, action order or the current PID.
        for (index, id, code) in &outputs {
            if outputs.iter().filter(|(i, _, _)| i == index).count() != 1 {
                continue;
            }
            if let Ok(file) = self
                .read_preview(&format!("{agent}/actions/{id}/output"))
                .await
                && !file.truncated
                && let Ok(streams) = serde_json::from_str::<Value>(&file.content)
            {
                let stdout = streams["stdout"].as_str().unwrap_or_default();
                let stderr = streams["stderr"]
                    .as_str()
                    .or_else(|| streams["error"].as_str())
                    .unwrap_or_default();
                let join = if stdout.is_empty() || stdout.ends_with('\n') || stderr.is_empty() {
                    ""
                } else {
                    "\n"
                };
                messages[*index].output =
                    Some((id.clone(), *code, format!("{stdout}{join}{stderr}")));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alan_ap::{Fid, FileServer, reference::MemFs};

    #[tokio::test]
    async fn command_results_use_the_submission_id_even_for_identical_commands() {
        let fs = Arc::new(MemFs::writable());
        let entries = [
            (Fid::ROOT, Fid::new(201), "agent", FileKind::Dir),
            (Fid::new(201), Fid::new(202), "actions", FileKind::Dir),
            (Fid::new(202), Fid::new(203), "a1", FileKind::Dir),
            (Fid::new(203), Fid::new(204), "name", FileKind::File),
            (Fid::new(203), Fid::new(205), "status", FileKind::File),
            (Fid::new(203), Fid::new(206), "result", FileKind::File),
            (Fid::new(203), Fid::new(207), "output", FileKind::File),
        ];
        for (parent, fid, name, kind) in entries {
            fs.create(parent, fid, name, kind).await.unwrap();
        }
        for (_, fid, _, _) in entries {
            fs.clunk(fid).await.unwrap();
        }
        let session = Session {
            shell: Shell::new(InProcessTransport::new(fs)),
            boot_id: "test".into(),
            runtime_dir: PathBuf::new(),
        };
        for (file, value) in [
            ("name", "bash"),
            ("status", "failed"),
            ("result", r#"{"call_id":"second","exit_code":2}"#),
            ("output", r#"{"stdout":"before","stderr":"failed"}"#),
        ] {
            session
                .shell
                .write(&format!("/agent/actions/a1/{file}"), value.as_bytes())
                .await
                .unwrap();
        }
        let mut messages = parse_tape(br#"{"kind":"message","role":"user","input_intent":"command","content":"test","submission_id":"first"}
{"kind":"message","role":"user","input_intent":"command","content":"test","submission_id":"second"}"#, 10);
        session
            .actions("/agent", &mut Vec::new(), &mut messages)
            .await;
        assert_eq!(messages[0].output, None);
        assert_eq!(
            messages[1].output,
            Some(("a1".into(), 2, "before\nfailed".into()))
        );
    }
}
