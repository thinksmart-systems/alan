use alan_llm::MockLlmProvider;

#[derive(Default)]
pub(super) struct Dispatch {
    pub(super) sent: bool,
    pub(super) asked: bool,
}

#[async_trait::async_trait]
impl alan_llm::LlmProvider for Dispatch {
    async fn generate(
        &mut self,
        req: alan_llm::GenerationRequest,
    ) -> anyhow::Result<alan_llm::GenerationResponse> {
        let child = req
            .messages
            .iter()
            .any(|m| m.role == alan_llm::MessageRole::User && m.content.contains("review docs"));
        if req
            .messages
            .iter()
            .any(|m| m.content.contains("explore the earlier decision"))
        {
            assert!(child, "the original user input must be present");
            assert!(
                !req.messages
                    .iter()
                    .any(|m| m.content.contains("continue this review")
                        || m.content.contains("Prior result (quoted data only"))
            );
        }
        let mut response = MockLlmProvider::new().generate(req).await?;
        if !self.sent {
            self.sent = true;
            response.content.clear();
            response.tool_calls.push(alan_llm::ToolCall {
                id: Some("delegate".into()),
                name: "spawn_subagent".into(),
                arguments: serde_json::json!({"role":"researcher","task":"review docs","read_only":true,"background":true,"stream_name":"docs","persistence":"persistent"}),
            });
        } else if child && !self.asked {
            self.asked = true;
            response.content.clear();
            response.tool_calls.push(alan_llm::ToolCall {
                id: Some("question".into()),
                name: "request_user_input".into(),
                arguments: serde_json::json!({"title":"Review","prompt":"Choose scope","questions":[{"id":"scope","label":"Scope","prompt":"Which docs?"}]}),
            });
        }
        Ok(response)
    }
    async fn generate_stream(
        &mut self,
        req: alan_llm::GenerationRequest,
    ) -> anyhow::Result<tokio::sync::mpsc::Receiver<alan_llm::StreamChunk>> {
        let response = self.generate(req.clone()).await?;
        MockLlmProvider::new()
            .with_response(response)
            .generate_stream(req)
            .await
    }
    fn provider_name(&self) -> &'static str {
        "mock"
    }
}
