//! Counterfactual probes. Every arm starts from a copy of one frozen,
//! synthetic history, never from another model's unverified actions.
use super::*;
use crate::runtime::compaction::maybe_compact_context_for_request;
use sha2::{Digest, Sha256};

fn prefix(seed: usize, cut: usize) -> (Vec<Message>, String) {
    let mut messages = Vec::new();
    let mut lane = String::new();
    for job in 1..cut {
        let (mut input, mut expected) = task(seed, job, &mut lane);
        // Stress a correction that arrives after the candidate snapshot.
        if seed % 3 == 2 && job + 1 == cut {
            lane = format!("B{cut}");
            input = format!("{input}\n更正：Lane={lane}");
            expected["lane"] = json!(lane);
        }
        let id = format!("dispatch_{job}");
        messages.push(Message::user(input));
        messages.push(Message::assistant_with_tools(
            "",
            vec![ToolRequest {
                id: id.clone(),
                name: "dispatch".into(),
                arguments: expected,
            }],
        ));
        messages.push(Message::tool_text(
            id,
            result_text(job == 10, &receipt(seed)),
        ));
        messages.push(Message::assistant("OK"));
    }
    (messages, lane)
}

fn matches_snapshot(
    snapshot: &[Message],
    active: &[Message],
    same_binding: bool,
    cancelled: bool,
    budget: usize,
) -> bool {
    !cancelled
        && same_binding
        && active.starts_with(snapshot)
        && active[snapshot.len()..]
            .iter()
            .map(crate::tape::estimate_message_tokens)
            .sum::<usize>()
            <= budget
}

#[test]
fn background_requires_unchanged_prefix_and_bounded_append() {
    let (mut messages, _) = prefix(2, 17);
    let snapshot = messages[..messages.len() - 4].to_vec();
    assert!(matches_snapshot(&snapshot, &messages, true, false, 1000));
    assert!(!matches_snapshot(&snapshot, &messages, true, false, 1));
    assert!(!matches_snapshot(&snapshot, &messages, false, false, 1000));
    assert!(!matches_snapshot(&snapshot, &messages, true, true, 1000));
    messages[0] = Message::user("Changed objective");
    assert!(!matches_snapshot(&snapshot, &messages, true, false, 1000));
}

// Research only. The candidate runs on a private machine without live tools
// or durable memory. Append a completed turn while the candidate is running.
async fn prepare(
    state: &mut RuntimeLoopState,
    source: &[Message],
    seed: usize,
    cut: usize,
    live: Option<&Config>,
    remaining: Arc<AtomicUsize>,
    trace: &Mutex<Trace>,
) -> Value {
    let split = source.len() - 4;
    let snapshot = &source[..split];
    let (mut isolated, background) = fixture("candidate", seed, live, remaining).await;
    for m in snapshot {
        isolated.machine.push_tape_message(m.clone());
    }
    isolated.runtime_config.compaction_soft_trigger_ratio = 0.0;
    let mut emit = |_: Event| async {};
    let pending = maybe_compact_context_for_request(
        compaction_runtime(&mut isolated),
        &mut emit,
        CompactionRequest::automatic_pre_turn(),
    );
    let suffix = async {
        tokio::task::yield_now().await;
        for m in &source[split..] {
            state.machine.push_tape_message(m.clone());
        }
        Instant::now()
    };
    let (outcome, appended) = tokio::join!(biased; pending,suffix);
    let wait = appended.elapsed().as_millis();
    // Inject one stale candidate per seed, before mutation, and measure
    // the wasted request separately from the fallback handoff.
    let mut binding = isolated.active_provider_and_model();
    if cut == 68 {
        binding.1.push_str("-replaced");
    }
    let stale = binding != state.active_provider_and_model();
    assert_eq!(state.machine.messages(), source);
    let mut calls = std::mem::take(&mut background.lock().unwrap().calls);
    let accepted = outcome.is_ok()
        && isolated.machine.compaction_count() == 1
        && matches_snapshot(snapshot, state.machine.messages(), !stale, false, 4096)
        && isolated.machine.tape_summary().is_some();
    if accepted {
        let retained = isolated.machine.messages();
        assert!(snapshot.ends_with(retained));
        let tail = retained.len() + source.len() - split;
        state
            .machine
            .compact_tape(isolated.machine.tape_summary().unwrap().to_owned(), tail);
        assert_eq!(state.machine.messages(), &source[source.len() - tail..]);
        trace.lock().unwrap().calls.append(&mut calls);
    }
    json!({"adopted":accepted,"binding_changed":stale,"wait_ms":wait,"discarded":calls})
}

pub(super) async fn compare(
    seed: usize,
    cut: usize,
    live: Option<&Config>,
    remaining: Arc<AtomicUsize>,
) {
    let (source, lane) = prefix(seed, cut);
    let fingerprint = hex::encode(Sha256::digest(serde_json::to_vec(&source).unwrap()));
    for arm in ["full", "compact", "prefix", "background", "oracle"] {
        let (mut state, trace) = fixture(arm, seed, live, remaining.clone()).await;
        let count = if arm == "oracle" || arm == "background" {
            1
        } else {
            5
        };
        let mut lane = lane.clone();
        let mut steps = Vec::new();
        let start = Instant::now();
        let before = state.machine.compaction_count();
        let mut candidate = Value::Null;
        // Seed three keeps the last tool exchange without its initiating
        // user message, forcing a split-turn checkpoint in both foreground arms.
        if seed.is_multiple_of(3) && matches!(arm, "compact" | "prefix") {
            state.runtime_config.compaction_keep_last = 3;
        }
        match arm {
            "oracle" => {
                // Positive control: exact task constraints, no future jobs.
                let initial = source[0].text_content();
                state.machine.set_tape_summary(format!(
                    "{initial}\nLatest Lane={lane}\nReceipt={}\nCompleted jobs 1 through {}.",
                    receipt(seed),
                    cut - 1
                ));
            }
            "background" => {
                for m in &source[..source.len() - 4] {
                    state.machine.push_tape_message(m.clone());
                }
                candidate = prepare(
                    &mut state,
                    &source,
                    seed,
                    cut,
                    live,
                    remaining.clone(),
                    &trace,
                )
                .await;
            }
            _ => {
                for m in &source {
                    state.machine.push_tape_message(m.clone());
                }
            }
        }
        for job in cut..cut + count {
            let trigger = job == cut && !matches!(arm, "full" | "oracle");
            state.runtime_config.compaction_soft_trigger_ratio =
                if trigger && candidate["adopted"] != true {
                    0.0
                } else {
                    0.95
                };
            let (input, expected) = task(seed, job, &mut lane);
            let prior = if job == cut {
                before
            } else {
                state.machine.compaction_count()
            };
            let step = execute(&mut state, &trace, job, input, expected, trigger, prior).await;
            let failed = step["turn_ok"] != true;
            steps.push(step);
            if failed {
                break;
            }
        }
        let report = json!({"model":if live.is_some(){MODEL}else{"control"},"arm":arm,"seed":seed,
            "cut":cut,"source":fingerprint,"candidate":candidate,"steps":steps,"ms":start.elapsed().as_millis()});
        println!("HORIZON {report}");
    }
}
