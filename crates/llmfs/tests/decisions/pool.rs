use super::*;

#[tokio::test]
async fn pool_filters_decision_only_candidate_from_clone_and_selects_it_for_decide() {
    use alan_llmfs::{Candidate, PoolRules, PoolStrategy};

    let fs = LlmFs::new();
    let usage = TokenUsage {
        total_tokens: 24,
        ..Default::default()
    };
    let (decider, calls, _) = TestDecider::new(
        CalibrationKind::Calibrated,
        DecisionOutcome::Ok(valid_batch_response(
            CalibrationKind::Uncalibrated,
            Some(usage),
        )),
    );
    fs.register_account(
        "decisions",
        None,
        None,
        None,
        None,
        vec![("model".into(), Box::new(decider.without_generation()))],
    );
    fs.register_account(
        "generation",
        None,
        None,
        None,
        None,
        vec![("model".into(), Box::new(MockLlmProvider::new()))],
    );
    fs.register_pool(
        "mixed",
        PoolRules::new(
            PoolStrategy::Ordered,
            vec![
                Candidate::new("decisions", "model"),
                Candidate::new("generation", "model"),
            ],
        ),
    );

    for (fid, entry, body) in [
        (
            Fid::new(1),
            "clone",
            br#"{"version":2,"messages":[{"role":"user","content":"hello"}]}"#.to_vec(),
        ),
        (
            Fid::new(5),
            "decide",
            serde_json::to_vec(&batch_request_json(5000)).unwrap(),
        ),
    ] {
        open(&fs, fid, &["pools", "mixed", entry], OpenMode::ReadWrite)
            .await
            .unwrap();
        let id = String::from_utf8(fs.read(fid, 0, 100).await.unwrap()).unwrap();
        let data = Fid::new(fid.as_u64() + 1);
        open(&fs, data, &["pools", "mixed", &id, "data"], OpenMode::Write)
            .await
            .unwrap();
        fs.write(data, 0, &body).await.unwrap();
        fs.clunk(data).await.unwrap();
        let events = Fid::new(fid.as_u64() + 2);
        open(
            &fs,
            events,
            &["pools", "mixed", &id, "events"],
            OpenMode::Read,
        )
        .await
        .unwrap();
        let bytes = tokio::time::timeout(Duration::from_secs(1), fs.read(events, 0, 65_536))
            .await
            .unwrap()
            .unwrap();
        if entry == "clone" {
            let mut output = bytes;
            tokio::time::timeout(Duration::from_secs(1), async {
                while !String::from_utf8_lossy(&output).contains("\"done\":true") {
                    output.extend(fs.read(events, output.len() as u64, 65_536).await.unwrap());
                }
            })
            .await
            .unwrap();
        } else {
            let event: Value = serde_json::from_slice(&bytes).unwrap();
            let status = read_json(&fs, Fid::new(9), &["pools", "mixed", &id, "status"]).await;
            assert_eq!(event["decision"]["model"], "typesafe/jev-1.14");
            assert_eq!(
                event["decision"]["model"],
                status["provenance"]["actual_model"]
            );
            assert_eq!(
                event["decision"]["calibration"],
                status["provenance"]["calibration"]
            );
            assert_eq!(event["decision"]["calibration"], "uncalibrated");
        }
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        read_json(&fs, Fid::new(10), &["pools", "mixed", "affinity"]).await["sticky"],
        "decisions"
    );
    let generation_meter = read_json(
        &fs,
        Fid::new(13),
        &["accounts", "generation", "call", "model", "meter"],
    )
    .await;
    let generated_tokens = generation_meter["meter"]["total_tokens"].as_u64().unwrap();
    for (path, expected_tokens) in [
        (vec!["pools", "mixed", "meter"], generated_tokens + 24),
        (vec!["accounts", "decisions", "call", "model", "meter"], 24),
    ] {
        let meter = read_json(&fs, Fid::new(11), &path).await;
        assert_eq!(meter["meter"]["decision_starts"], 1);
        assert_eq!(meter["meter"]["total_tokens"], expected_tokens);
    }
    open(&fs, Fid::new(12), &["events"], OpenMode::Read)
        .await
        .unwrap();
    let log = String::from_utf8(fs.read(Fid::new(12), 0, 65_536).await.unwrap()).unwrap();
    let records: Vec<Value> = log
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0]["account"], "generation");
    assert_eq!(records[1]["kind"], "selection");
    assert_eq!(records[1]["account"], "decisions");
}
