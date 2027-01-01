//! Runtime-owned acknowledged Machine projections and request restoration.
use super::{AgentFs, ErrorCode, MAX_DOC_BYTES, Node, Request};

impl AgentFs {
    /// Publish the Machine's latest acknowledged evaluation observation.
    ///
    /// Only the owning runtime calls this method after its durability barrier.
    /// AgentFS stores a bounded projection; it does not validate advice or own
    /// recovery history. Public aP clients cannot write this file.
    pub async fn publish_evaluation_observation(
        &self,
        observation: Option<serde_json::Value>,
    ) -> Result<(), ErrorCode> {
        if observation.as_ref().is_some_and(|value| !value.is_object()) {
            return Err(ErrorCode::BadRequest);
        }
        let bytes = serde_json::to_vec(&serde_json::json!({
            "version": 1,
            "observation": observation,
        }))
        .map_err(|_| ErrorCode::BadRequest)?;
        if bytes.len() > MAX_DOC_BYTES {
            return Err(ErrorCode::BadRequest);
        }
        let mut state = self.state.lock().await;
        if state.evaluation != bytes {
            state.evaluation = bytes;
            state.bump(&Node::Evaluation);
            state.events.append_sync(b"evaluation\n");
        }
        Ok(())
    }

    /// Restore a runtime-owned durable pending request before publishing recovered work.
    /// This in-process path never accepts an external response or rewrites a live request.
    pub async fn restore_pending_request(
        &self,
        id: &str,
        kind: &str,
        prompt: &str,
        options: &str,
    ) -> Result<(), ErrorCode> {
        let index = id
            .strip_prefix('r')
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|n| *n < u64::MAX)
            .ok_or(ErrorCode::BadRequest)?;
        if id != format!("r{index}")
            || kind.is_empty()
            || [kind, prompt, options]
                .iter()
                .any(|v| v.len() > MAX_DOC_BYTES)
        {
            return Err(ErrorCode::BadRequest);
        }
        let mut state = self.state.lock().await;
        if let Some(existing) = state.requests.get(id) {
            if existing.kind != kind || existing.prompt != prompt || existing.options != options {
                return Err(ErrorCode::BadRequest);
            }
            return Ok(());
        }
        state.next_request = state.next_request.max(index + 1);
        state.requests.insert(
            id.into(),
            Request {
                kind: kind.into(),
                prompt: prompt.into(),
                options: options.into(),
                status: "pending".into(),
                response: String::new(),
            },
        );
        state.bump(&Node::RequestsDir);
        state
            .request_events
            .append_sync(format!("created:{id}\n").as_bytes());
        state
            .events
            .append_sync(format!("request:{id}\n").as_bytes());
        Ok(())
    }

    /// Publish acknowledged Machine work; public clients cannot alter this projection.
    pub async fn publish_work(&self, work: Option<serde_json::Value>) -> Result<(), ErrorCode> {
        if work.as_ref().is_some_and(|value| !value.is_object()) {
            return Err(ErrorCode::BadRequest);
        }
        let bytes = serde_json::to_vec(&serde_json::json!({"version":1,"work":work}))
            .map_err(|_| ErrorCode::BadRequest)?;
        if bytes.len() > MAX_DOC_BYTES {
            return Err(ErrorCode::BadRequest);
        }
        let mut state = self.state.lock().await;
        if state.work != bytes {
            state.work = bytes;
            state.bump(&Node::Work);
            state.events.append_sync(b"work\n");
        }
        Ok(())
    }

    /// Publish runtime-owned read-only launch identity (`stream_name`, `role`).
    ///
    /// Confers no authority or routing identity; public aP actors cannot write it.
    pub async fn publish_identity(
        &self,
        stream_name: Option<&str>,
        role: Option<&str>,
    ) -> Result<(), ErrorCode> {
        fn clean(raw: Option<&str>) -> Result<Option<&str>, ErrorCode> {
            let Some(val) = raw else {
                return Ok(None);
            };
            let trimmed = val.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            if trimmed.chars().count() > 128 || trimmed.chars().any(char::is_control) {
                return Err(ErrorCode::BadRequest);
            }
            Ok(Some(trimmed))
        }
        let mut obj = serde_json::Map::new();
        obj.insert("version".into(), serde_json::json!(1));
        if let Some(name) = clean(stream_name)? {
            obj.insert("stream_name".into(), serde_json::json!(name));
        }
        if let Some(role) = clean(role)? {
            obj.insert("role".into(), serde_json::json!(role));
        }
        let bytes = serde_json::to_vec(&serde_json::Value::Object(obj))
            .map_err(|_| ErrorCode::BadRequest)?;
        let mut state = self.state.lock().await;
        if state.identity != bytes {
            state.identity = bytes;
            state.bump(&Node::Identity);
            state.events.append_sync(b"identity\n");
        }
        Ok(())
    }
}

pub(super) type HistoryReader =
    std::sync::Arc<dyn Fn(bool) -> Result<Vec<u8>, ErrorCode> + Send + Sync>;

impl AgentFs {
    /// Attach the owning Process's read-only history and startup receipt.
    /// Catalog scans run outside the AgentFS state lock.
    pub fn bind_session_history(
        &self,
        read: impl Fn(bool) -> Result<Vec<u8>, ErrorCode> + Send + Sync + 'static,
    ) -> Result<(), ErrorCode> {
        self.history
            .set(std::sync::Arc::new(read))
            .map_err(|_| ErrorCode::BadRequest)
    }

    // The bounded Shell reader stats an open fid before reading. Hold one
    // finite projection across stat and all reads. Recheck authority on each read.
    pub(super) async fn snapshot_projection(
        &self,
        fid: alan_ap::Fid,
        node: &Node,
    ) -> Result<u64, ErrorCode> {
        if !matches!(node, Node::UiContinuity) {
            let reader = self.history.get().ok_or(ErrorCode::NotFound)?;
            reader(false)?;
        }
        if let Some(bytes) = self
            .state
            .lock()
            .await
            .fids
            .get(&fid)
            .and_then(|f| f.read_snapshot.as_ref())
        {
            return Ok(bytes.len() as u64);
        }
        let bytes = if matches!(node, Node::UiContinuity) {
            let artifacts = match self.artifacts.get() {
                Some(reader) => Some(reader().await),
                None => None,
            };
            self.state.lock().await.continuity_bytes(artifacts)?
        } else {
            self.read_history(matches!(node, Node::UiHistory)).await?
        };
        let mut state = self.state.lock().await;
        let target = state.fids.get_mut(&fid).ok_or(ErrorCode::NotFound)?;
        if std::mem::discriminant(&target.node) != std::mem::discriminant(node) {
            return Err(ErrorCode::NotFound);
        }
        // A concurrent stat may already have installed this fid's snapshot.
        // Reuse it without charging for a second copy of the projection.
        if let Some(snapshot) = &target.read_snapshot {
            return Ok(snapshot.len() as u64);
        }
        let snapshot = target.read_snapshot.insert(alan_ap::FidBuffer::new(bytes)?);
        Ok(snapshot.len() as u64)
    }

    async fn read_history(&self, catalog: bool) -> Result<Vec<u8>, ErrorCode> {
        let reader = self.history.get().ok_or(ErrorCode::NotFound)?.clone();
        tokio::task::spawn_blocking(move || reader(catalog))
            .await
            .map_err(|_| ErrorCode::Io)?
    }
}
