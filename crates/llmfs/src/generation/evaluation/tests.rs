use super::*;
use crate::ConnectionLimits;

fn test_generation(kind: OperationKind) -> (Arc<Generation>, Arc<Connection>) {
    let connection = Arc::new(Connection::new(
        "test".into(),
        None,
        None,
        crate::provider_catalog::provider_capabilities_for_name("test"),
        ConnectionLimits::default(),
        Box::new(alan_llm::mock::MockLlmProvider::new()),
    ));
    let generation = Arc::new(Generation::new(
        Target::Connection(connection.clone()),
        "test".into(),
        "test".into(),
        Arc::new(crate::state::Shared::new()),
        0,
        kind,
    ));
    (generation, connection)
}

fn resolved(connection: Arc<Connection>) -> super::super::candidates::ResolvedCandidate {
    super::super::candidates::ResolvedCandidate {
        candidate: crate::routing::Candidate::new("test", "test-model"),
        connection,
    }
}

#[tokio::test]
async fn abort_before_publication_discards_returned_result_and_usage() {
    let (operation, connection) = test_generation(OperationKind::Evaluation);
    assert!(operation.claim(GenStatus::Running));
    let request = ChoiceEvaluationRequest {
        input: "original".into(),
        candidates: vec![EvaluationCandidate {
            id: "agent".into(),
            description: "advice".into(),
        }],
    };
    // Hold publication. Tokio's FIFO mutex queues abort before the returned result.
    let guard = operation.finalize.lock().await;
    let mut abort = Box::pin(abort_generation(&operation));
    std::future::poll_fn(|cx| {
        assert!(abort.as_mut().poll(cx).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    let resolved = resolved(connection.clone());
    let mut publication = Box::pin(publish_result(
        &operation,
        &request,
        ChoiceEvaluationResponse {
            selection: EvaluationSelection::Selected("agent".into()),
            usage: Some(TokenUsage {
                prompt_tokens: 1,
                cached_prompt_tokens: None,
                completion_tokens: 1,
                total_tokens: 2,
                reasoning_tokens: None,
                ..Default::default()
            }),
        },
        &resolved,
        None,
    ));
    std::future::poll_fn(|cx| {
        assert!(publication.as_mut().poll(cx).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    drop(guard);
    let (aborted, ()) = tokio::join!(abort, publication);
    aborted.unwrap();
    assert!(operation.status() == GenStatus::Aborted);
    assert!(operation.token_usage().is_none());
    assert_eq!(connection.meter.total_tokens(), 0);
    let bytes = operation.events.read(0, 65536).await;
    let event: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(event, serde_json::json!({"version":1,"aborted":true}));
}
