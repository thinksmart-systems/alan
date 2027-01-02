//! A trial belongs to the open calculation. Neither rendering nor restoring a
//! version executes the program. Only Compare starts the bounded local worker.
use super::*;
mod keep;
use crate::method::program::Budget;
pub(super) use keep::reuse;
use serde_json::Value;

#[derive(Clone, PartialEq)]
struct Version {
    program: Program,
    value: Value,
}

impl Version {
    fn compare(&self, data: &Value, code: &str, want: &str) -> Result<Self, String> {
        let mut previous = self.program.clone();
        previous.build()?;
        previous.check()?;
        if previous.evaluate(data, &mut Budget::new())? != self.value {
            return Err("Could not reproduce this result. Open a fresh calculation.".into());
        }
        if code.len() > LIMIT || want.len() > LIMIT {
            return Err("Change too large".into());
        }
        let (mut doc, name, key) =
            commands::function(&json!(previous).to_string()).ok_or("No editable function")?;
        doc["definitions"][&name]["body"][key] = json!(code);
        let expected: Value =
            serde_json::from_str(want).map_err(|_| "Enter an expected JSON value")?;
        // Replace only the expectation the person saw and explicitly edited.
        // Never learn an expectation from the candidate's answer.
        if let Some(examples) = doc["examples"].as_array_mut() {
            for example in examples {
                if example["run"] == name
                    && example["input"] == *data
                    && example["want"] == self.value
                {
                    example["want"] = expected.clone();
                }
            }
        }
        let mut program: Program = serde_json::from_value(doc).map_err(|_| "Invalid change")?;
        program.build()?;
        let value = program.evaluate(data, &mut Budget::new())?;
        if value != expected {
            return Err(format!(
                "Changed result · {value}\nExpected {expected}. Review the difference before changing the expectation."
            ));
        }
        program.check()?;
        Ok(Self { program, value })
    }
}

pub(super) fn from_action(store: Store, request: Request) -> Option<View> {
    let selected = request.selected.clone()?;
    let Some((data, value)) = selected
        .observation
        .clone()
        .filter(|_| commands::function(&selected.source).is_some())
    else {
        return Some(column().p(px(16.)).gap(px(8.))
            .child(small("Recorded program"))
            .child(caption("This result has no captured input or editable function. Run a fresh check to compare changes."))
            .child(scroll().max_h(px(310.)).child(mono_small(selected.source.clone()).selectable(true)))
            .child(button_sized("Close",Tone::Plain,BtnSize::Xs,move ||store.close_palette())));
    };
    let label = selected.action.clone();
    let text = selected.source.clone();
    panel(store, label, &text, data, value, move || {
        request.observed(store, &selected)
    })
}

fn panel(
    store: Store,
    label: String,
    text: &str,
    data: Value,
    value: Value,
    valid: impl Fn() -> bool + Clone + 'static,
) -> Option<View> {
    let (doc, name, key) = commands::function(text)?;
    let initial = Version {
        program: serde_json::from_value(doc).ok()?,
        value,
    };
    let current = signal(initial.clone());
    let undo = signal(None::<Version>);
    let original = format!(
        "{} · {name} · {}\nInput · {data}\nObserved · {}",
        label,
        if key == "rust_fn" {
            "Rust"
        } else {
            "TypeScript"
        },
        initial.value
    );
    let panel = column()
        .gap(px(8.))
        .p(px(16.))
        .child(
            row()
                .child(small("Try a change"))
                .child(view().flex_1())
                .child(button_sized("Close", Tone::Plain, BtnSize::Xs, move || {
                    store.close_palette()
                })),
        )
        .child(mono_small(original).selectable(true))
        .child(caption(
            "Changes last until you close. Save a copy to use it with new input.",
        ))
        .child(dynamic(move || {
            let active = current.get();
            let source = json!(active.program);
            let code = signal(
                source["definitions"][&name]["body"][key]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
            );
            let want = signal(active.value.to_string());
            let trial = signal(None::<Version>);
            let message = signal(String::new());
            let busy = signal(false);
            let edit = move |s: Signal<String>| {
                input()
                    .w_full()
                    .multiline(true)
                    .text_size(px(ts::SMALL))
                    .value(move || s.get())
                    .on_change(move |v: &str| {
                        s.set(v.into());
                        trial.set(None);
                        message.set(String::new());
                    })
            };
            let owner = Owner::current();
            let valid_now = valid.clone();
            let original_input = data.clone();
            let mut body = column()
                .gap(px(6.))
                .child(small(format!("Current result · {}", active.value)))
                .child(edit(code).h(px(100.)))
                .child(caption("Expected result on this input"))
                .child(edit(want).h(px(48.)))
                .child(scroll().max_h(px(80.)).child(
                    mono_small(format!("Current program and examples\n{source}")).selectable(true),
                ));
            if let Some(last) = undo.get_untracked() {
                body = body.child(button_sized("Undo", Tone::Plain, BtnSize::Xs, move || {
                    if nsh_ui_sdk::is_agent_action_in_progress() {
                        return;
                    }
                    undo.set(None);
                    current.set(last.clone());
                }));
            }
            let before = active.clone();
            let compare = button_sized("Compare", Tone::Plain, BtnSize::Sm, move || {
                if nsh_ui_sdk::is_agent_action_in_progress() || busy.get_untracked() {
                    return;
                }
                if !untracked(&valid_now) {
                    message.set("Work changed. Reopen the result.".into());
                    return;
                }
                trial.set(None);
                busy.set(true);
                message.set("Checking both versions…".into());
                let data = original_input.clone();
                let base = before.clone();
                let draft = code.get_untracked();
                let expected = want.get_untracked();
                let snapshot = (draft.clone(), expected.clone());
                owner.run(|| {
                    drop(spawn(async move {
                        let result = blocking(move || base.compare(&data, &draft, &expected)).await;
                        busy.set(false);
                        if snapshot != (code.get_untracked(), want.get_untracked()) {
                            return;
                        }
                        match result {
                            Ok(Ok(v)) => {
                                message.set(format!(
                                    "Before · {}\nAfter · {}\nExamples passed.",
                                    current.get_untracked().value,
                                    v.value
                                ));
                                trial.set(Some(v));
                            }
                            Ok(Err(e)) => message.set(e),
                            Err(_) => message.set("Check stopped. Try again.".into()),
                        }
                    }))
                });
            });
            let valid_now = valid.clone();
            body.child(compare)
                .child(dynamic(move || small(message.get()).selectable(true)))
                .child(dynamic(move || {
                    let Some(next) = trial.get() else {
                        return view();
                    };
                    let save_copy =
                        keep::controls(store, trial, next.clone(), valid_now.clone(), message);
                    if next == active {
                        return save_copy;
                    }
                    let previous = active.clone();
                    let valid_now = valid_now.clone();
                    column().gap(px(6.)).child(save_copy).child(button_sized(
                        "Use here",
                        Tone::Plain,
                        BtnSize::Sm,
                        move || {
                            if nsh_ui_sdk::is_agent_action_in_progress() {
                                return;
                            }
                            if !untracked(&valid_now)
                                || current.get_untracked() != previous
                                || trial.get_untracked().as_ref() != Some(&next)
                            {
                                trial.set(None);
                                message.set("Work changed. Compare again.".into());
                                return;
                            }
                            undo.set(Some(previous.clone()));
                            current.set(next.clone());
                        },
                    ))
                }))
        }));
    Some(view().child(scroll().max_h(px(540.)).child(panel)))
}

#[cfg(test)]
#[cfg(target_os = "macos")]
mod tests {
    use super::*;

    fn plus_one(key: &str, source: &str) -> Version {
        let program = serde_json::from_value(json!({
           "run":"inc","definitions":{"inc":{"input":"int","output":"int","body":{(key):source}}},
           "examples":[{"run":"inc","input":4,"want":5},{"run":"inc","input":0,"want":1}]
        }))
        .unwrap();
        Version {
            program,
            value: json!(5),
        }
    }

    #[test]
    fn live_trial_reproduces_the_input_preserves_other_examples_and_rejects_self_grading() {
        let initial = plus_one("typescript", "(x: number) => x + 1");
        let data = json!(4);
        let edit = "(x: number) => x * 2 + 1";
        assert!(
            initial
                .compare(&data, edit, "5")
                .err()
                .unwrap()
                .contains("Changed result")
        );
        assert!(initial.compare(&json!(2), edit, "5").is_err());
        assert!(initial.compare(&data, "(x: number) => x + 5", "9").is_err());
        assert!(
            initial
                .compare(&data, "(x: number) => missing", "9")
                .is_err()
        );
        let next = initial.compare(&data, edit, "9").unwrap();
        assert_eq!(next.value, 9);
        assert_eq!(
            initial.program.evaluate(&data, &mut Budget::new()).unwrap(),
            5
        );
        assert_eq!(
            next.program
                .evaluate(&json!(3), &mut Budget::new())
                .unwrap(),
            7
        );
    }

    #[test]
    #[ignore = "needs rustup stable with wasm32-unknown-unknown and a real macOS sandbox"]
    fn live_trial_compiles_typed_rust_and_rejects_a_broken_change() {
        let initial = plus_one("rust_fn", "fn apply(x: i64) -> i64 { x + 1 }");
        let data = json!(4);
        assert!(
            initial
                .compare(&data, "fn apply(x: i64) -> i64 { x + }", "9")
                .is_err()
        );
        let next = initial
            .compare(&data, "fn apply(x: i64) -> i64 { x * 2 + 1 }", "9")
            .unwrap();
        assert_eq!(next.value, 9);
        assert_eq!(
            next.program
                .evaluate(&json!(3), &mut Budget::new())
                .unwrap(),
            7
        );
    }
}
