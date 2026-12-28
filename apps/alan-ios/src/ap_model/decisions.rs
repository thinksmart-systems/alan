use super::*;
impl MobileApClient {
    pub(super) async fn read_pending_yields(
        &self,
        agent_path: &str,
    ) -> Result<(Vec<YieldCard>, bool)> {
        let req_dir = format!("{agent_path}/requests");
        let Ok(entries) = snapshot_read(self.shell.ls(&req_dir)).await? else {
            return Ok((Vec::new(), false));
        };
        let mut ids: Vec<String> = entries
            .into_iter()
            .filter(|name| {
                !matches!(name.as_str(), "clone" | "events") && is_valid_request_id(name)
            })
            .collect();
        ids.sort();

        let mut out = Vec::new();
        let mut complete = true;
        for id in ids {
            let base = format!("{req_dir}/{id}");
            match snapshot_read(self.shell.cat(&format!("{base}/review"))).await? {
                Ok(bytes) => {
                    match serde_json::from_slice::<alan_agent_protocol::continuity::Review>(&bytes)
                    {
                        Ok(r) if r.status == "pending" && !r.kind.is_empty() => {
                            let mut card = YieldCard::from_files(
                                agent_path, &id, &r.kind, &r.prompt, &r.options, None,
                            );
                            card.review = Some(r.token);
                            out.push(card);
                        }
                        Ok(r) if r.status != "pending" => {}
                        _ => complete = false,
                    }
                    continue;
                }
                Err(alan_ap::ErrorCode::NotFound) => {}
                Err(_) => {
                    complete = false;
                    continue;
                }
            }
            // Skip already-resolved requests matching AgentFS's terminal-status contract.
            let status = self.read_field(&base, "status").await?;
            if matches!(
                status.trim().to_ascii_lowercase().as_str(),
                "answered"
                    | "closed"
                    | "resolved"
                    | "completed"
                    | "cancelled"
                    | "canceled"
                    | "rejected"
            ) {
                continue;
            }
            if status.trim() != "pending" {
                complete = false;
                continue;
            }
            let (kind, prompt, options, diff) = tokio::try_join!(
                self.read_field(&base, "kind"),
                self.read_field(&base, "prompt"),
                self.read_field(&base, "options"),
                self.read_field(&base, "diff"),
            )?;
            let diff = (!diff.trim().is_empty()).then_some(diff);

            out.push(YieldCard::from_files(
                agent_path, &id, &kind, &prompt, &options, diff,
            ));
        }
        Ok((out, complete))
    }
}
