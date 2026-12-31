//! Observe both queue boundaries before checking the next transition.
use super::*;
use alan_agent_protocol::UiQueueSnapshot;

impl LiveTransitionHarness {
    async fn wait_for_empty_queue(&self, paused: bool, after: u64) -> u64 {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let bytes = self
                .shell
                .cat("/agent/1/machine/ui/queue")
                .await
                .expect("read queue snapshot");
            let queue: UiQueueSnapshot =
                serde_json::from_slice(&bytes).expect("parse queue snapshot");
            if queue.known
                && queue.is_valid()
                && queue.revision > after
                && queue.paused == paused
                && queue.pending_submission_ids.is_empty()
                && queue.active_submission_ids.is_empty()
                && queue.uncertain_submission_ids.is_empty()
            {
                return queue.revision;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "expected empty queue paused={paused} after {after}, got {queue:?}"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    pub(super) async fn cancel_and_resume_queue(&self, sub_id: &str) {
        self.controller
            .handle
            .submission_tx
            .send(Submission::new(Op::Interrupt))
            .await
            .expect("send interrupt");
        assert_eq!(
            self.wait_for_settlement(sub_id).await,
            UiInputStatus::Cancelled
        );
        // InputCompleted can precede publishing the queue pause. An earlier
        // Idle snapshot cannot acknowledge a subsequent ContinueQueue.
        let paused = self.wait_for_empty_queue(true, 0).await;
        assert!(
            self.pending_request_ids().await.is_empty(),
            "cancel must clear pending yields"
        );
        // Op::Interrupt pauses the outer follow-up queue; ContinueQueue returns activity to Idle.
        self.controller
            .handle
            .submission_tx
            .send(Submission::new(Op::ContinueQueue))
            .await
            .expect("continue queue");
        self.wait_for_empty_queue(false, paused).await;
        self.wait_for_activity(UiActivityState::Idle).await;
    }
}
