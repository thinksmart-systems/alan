//! Connection Service flat `/mnt/connections` projection.
//!
//! Extracted from `connection.rs` so the control-plane owner stays below the
//! 1000-line cap while the directory-backed store and role projection land.

use super::*;

#[async_trait::async_trait]
impl FlatFileService for ConnectionService {
    fn files(&self) -> &'static [(&'static str, bool)] {
        FILES
    }

    async fn read(&self, name: &str) -> Result<Vec<u8>, ErrorCode> {
        self.refresh().await.map_err(|_| ErrorCode::Io)?;
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let text = match name {
            "metadata" => serde_json::to_string(&state.connections),
            "profiles" => serde_json::to_string(&state.connections.profiles),
            "default" => Ok(format!(
                "{}\n",
                state.connections.default_profile.as_deref().unwrap_or("")
            )),
            "selection" => serde_json::to_string(&state.selections),
            "status" => Ok(format!(
                "profiles={} ready={} pending_native={} unavailable={}\n",
                state.connections.profiles.len(),
                state
                    .validation
                    .values()
                    .filter(|status| status.as_str() == "ready")
                    .count(),
                state.requests.len(),
                state
                    .validation
                    .values()
                    .filter(|status| status.as_str() != "ready")
                    .count()
            )),
            "validation" => serde_json::to_string(&state.validation),
            "ctl" => Ok("write one Connection Service command JSON document\n".to_string()),
            "native-requests" => serde_json::to_string(&state.requests),
            "native-responses" => serde_json::to_string(&state.responses),
            _ => return Err(ErrorCode::NotFound),
        }
        .map_err(|_| ErrorCode::Io)?;
        Ok(text.into_bytes())
    }

    async fn commit(&self, name: &str, bytes: &[u8]) -> Result<(), ErrorCode> {
        match name {
            "ctl" => {
                let command = serde_json::from_slice(bytes).map_err(|_| ErrorCode::BadRequest)?;
                self.apply(command).await.map_err(|_| ErrorCode::BadRequest)
            }
            "native-responses" => {
                let response = serde_json::from_slice(bytes).map_err(|_| ErrorCode::BadRequest)?;
                self.respond_native(response)
                    .await
                    .map_err(|_| ErrorCode::BadRequest)
            }
            _ => Err(ErrorCode::NoAccess),
        }
    }
}
