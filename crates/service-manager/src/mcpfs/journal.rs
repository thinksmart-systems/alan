//! Instance-private receipts. Terminal events carry no server bytes.
//! Results are bounded, untrusted data and expire with this attachment.
use alan_ap::Stream;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};
use uuid::Uuid;

#[derive(Default)]
struct State {
    events: Arc<Stream>,
    epoch: u64,
    results: VecDeque<Vec<u8>>,
    seq: u64,
}

#[derive(Clone, Default)]
pub(super) struct Journal(Arc<Mutex<State>>);

impl Journal {
    // Allocate stream paths downwards, apart from the bounded catalog's
    // ascending entry numbers. Keep the catalog version in Qid.version.
    pub fn segment(&self) -> (u64, Arc<Stream>) {
        let state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        (u64::MAX - state.epoch, state.events.clone())
    }

    pub fn events(&self) -> Arc<Stream> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .events
            .clone()
    }

    pub fn results_len(&self) -> usize {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .results
            .iter()
            .map(Vec::len)
            .sum()
    }

    pub fn results(&self) -> Vec<u8> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .results
            .iter()
            .flatten()
            .copied()
            .collect()
    }

    pub fn publish(&self, effect: Uuid, status: &str, result: Option<Value>) {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        state.seq += 1;
        let seq = state.seq;
        let mut row = json!({"seq":seq,"effect_id":effect,"status":status});
        if let Some(data) = result {
            let mut full = row.clone();
            full["result"] = data;
            let mut bytes = full.to_string().into_bytes();
            if bytes.len() <= 64 * 1024 {
                bytes.push(b'\n');
                if state.results.len() >= 16 {
                    state.results.pop_front();
                }
                state.results.push_back(bytes);
                row["result"] = json!("available");
            } else {
                row["result"] = json!("too_large");
            }
        }
        if state.events.len_sync() >= 1024 * 1024 {
            state.events.append_sync(b"{\"reopen\":true}\n");
            state.events = Arc::default();
            state.epoch += 1;
        }
        state.events.append_sync(format!("{row}\n").as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn events_are_redacted_and_results_bounded_and_local() {
        let log = Journal::default();
        let other = Journal::default();
        let stream = log.events();
        for i in 0..18 {
            log.publish(Uuid::new_v4(), "succeeded", Some(json!({"private":i})));
        }
        log.publish(Uuid::new_v4(), "succeeded", Some(json!("x".repeat(65536))));
        let events = String::from_utf8(stream.read(0, 65536).await).unwrap();
        assert!(!events.contains("private") && events.contains("too_large"));
        let rows = String::from_utf8(log.results()).unwrap();
        assert_eq!(rows.lines().count(), 16);
        assert_eq!(
            serde_json::from_str::<Value>(rows.lines().next().unwrap()).unwrap()["result"]["private"],
            2
        );
        assert!(other.results().is_empty() && other.events().is_empty_sync());
    }
}
