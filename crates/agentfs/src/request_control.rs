//! Request-owner control; called under the same state lock as response settlement.
use super::{Node, State, is_terminal};
use alan_ap::ErrorCode;

impl State {
    pub(super) async fn publish_request(
        &mut self,
        id: &str,
        fields: [String; 3],
    ) -> Result<(), ErrorCode> {
        if fields
            .iter()
            .any(|field| field.len() > super::MAX_DOC_BYTES)
            || self.requests.contains_key(id)
        {
            return Err(ErrorCode::BadRequest);
        }
        let [kind, prompt, options] = fields;
        self.requests.insert(
            id.to_owned(),
            super::Request {
                kind,
                prompt,
                options,
                status: "pending".into(),
                response: String::new(),
            },
        );
        self.bump(&Node::RequestsDir);
        self.request_events
            .append(format!("created:{id}\n").as_bytes())
            .await;
        self.events
            .append(format!("request:{id}\n").as_bytes())
            .await;
        Ok(())
    }

    pub(super) async fn write_request_control(
        &mut self,
        id: &str,
        offset: u64,
        data: &[u8],
    ) -> Result<u32, ErrorCode> {
        if offset != 0 || data != b"cancel" {
            return Err(ErrorCode::BadRequest);
        }
        self.cancel_request(id).await?;
        Ok(data.len() as u32)
    }

    pub(super) async fn cancel_request(&mut self, id: &str) -> Result<(), ErrorCode> {
        let request = self.requests.get_mut(id).ok_or(ErrorCode::NotFound)?;
        if request.status == "pending" {
            request.status = "cancelled".to_string();
            self.bump(&Node::RequestField(id.to_string(), "status"));
            self.bump(&Node::RequestField(id.to_string(), "review"));
            self.request_events
                .append(format!("{id}:status\n").as_bytes())
                .await;
            self.events
                .append(format!("request:{id}\n").as_bytes())
                .await;
        } else if !is_terminal(&request.status) {
            return Err(ErrorCode::BadRequest);
        }
        Ok(())
    }
}

impl State {
    fn review_token(&self, id: &str) -> Result<String, ErrorCode> {
        let runtime = self.continuity.as_ref().ok_or(ErrorCode::NotFound)?();
        let boot = runtime["boot_id"].as_str().ok_or(ErrorCode::Io)?;
        let pid = runtime["pid"].as_u64().ok_or(ErrorCode::Io)?;
        let revision = self
            .qid(&Node::RequestField(id.to_owned(), "review"))
            .version;
        let generation = runtime["namespace_generation"]
            .as_u64()
            .ok_or(ErrorCode::NoAccess)?;
        Ok(format!("{boot}/{pid}/{id}/{revision}/{generation}"))
    }

    pub(super) fn review(&self, id: &str) -> Result<Vec<u8>, ErrorCode> {
        let r = self.requests.get(id).ok_or(ErrorCode::NotFound)?;
        serde_json::to_vec(&serde_json::json!({"token":self.review_token(id)?, "kind":r.kind,"prompt":r.prompt,"options":r.options,"status":r.status})).map_err(|_|ErrorCode::Io)
    }

    fn check_review(&self, id: &str, value: String) -> Result<String, ErrorCode> {
        let Some(frame) = value.strip_prefix("\0review-v1 ") else {
            return Ok(value);
        };
        let (token, answer) = frame.split_once('\n').ok_or(ErrorCode::BadRequest)?;
        if token != self.review_token(id)? {
            return Err(ErrorCode::NoAccess);
        }
        Ok(answer.into())
    }

    pub(super) async fn commit_request(
        &mut self,
        id: &str,
        field: &&'static str,
        bytes: Vec<u8>,
    ) -> Result<(), ErrorCode> {
        let value = String::from_utf8(bytes).map_err(|_| ErrorCode::BadRequest)?;
        let value = if *field == "response" {
            self.check_review(id, value)?
        } else {
            value
        };
        if let Some(r) = self.requests.get_mut(id) {
            // Request status integrity (agent-file-layout-contract): a write to
            // a request that is already terminal (answered/closed/cancelled) is
            // rejected, so a decided yield is never overwritten.
            if is_terminal(&r.status) {
                return Err(ErrorCode::NoAccess);
            }
            match *field {
                "kind" => r.kind = value,
                "prompt" => r.prompt = value,
                "options" => r.options = value,
                "response" => {
                    // Answering is writing the response (committed on clunk):
                    // delivering the answer settles the request.
                    r.response = value;
                    r.status = "answered".to_string();
                }
                _ => {}
            }
        }
        // The field's content changed; answering also changes status.
        self.bump(&Node::RequestField(id.to_string(), field));
        self.bump(&Node::RequestField(id.to_string(), "review"));
        if *field == "response" {
            self.bump(&Node::RequestField(id.to_string(), "status"));
        }
        let record = format!("{id}:{field}\n");
        self.request_events.append(record.as_bytes()).await;
        self.events
            .append(format!("request:{id}\n").as_bytes())
            .await;

        Ok(())
    }
}
