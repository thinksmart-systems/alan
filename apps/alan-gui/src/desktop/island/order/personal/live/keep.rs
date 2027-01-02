//! A named copy is pinned to the reviewed source. Only the caller can supply
//! the next argument. No monitor snapshot or project access is inferred.
use super::*;
use std::rc::Rc;

pub(super) fn controls(
    store: Store,
    trial: Signal<Option<Version>>,
    candidate: Version,
    current: impl Fn() -> bool + Clone + 'static,
    message: Signal<String>,
) -> View {
    let base = store.desktop.monitor_rules.get_untracked();
    if base.unavailable {
        return view().child(caption(
            "Storage unavailable. You can still try this change here.",
        ));
    }
    let label = signal(String::new());
    let busy = signal(false);
    let owner = Owner::current();
    column().gap(px(5.))
        .child(caption("Save the checked source and its examples on this device. Choose a name for Quick Open."))
        .child(input().w_full().value(move ||label.get()).on_change(move |s:&str|label.set(s.into())))
        .child(button_sized("Save a copy",Tone::Plain,BtnSize::Sm,move ||{
            if nsh_ui_sdk::is_agent_action_in_progress() || busy.get_untracked() {return;}
            let version=candidate.clone();
            let ok=current.clone();
            let base=base.clone();
            let name=label.get_untracked();
            let fresh=move |expected:&Version| untracked(&ok) && trial.with_untracked(|v|v.as_ref()==Some(expected));
            if !fresh(&version) {
                message.set("Work changed. Reopen this calculation.".into());
                return;
            }
            let mut library=base.rules.library.clone();
            let program=version.program.clone();
            let copy=name.clone();
            busy.set(true);
            message.set("Checking the saved copy…".into());
            owner.run(||drop(spawn(async move {
                let result=blocking(move || {
                    library.pin_input(&copy,program)?;
                    book::check_size(&library)?;
                    Ok::<_,&'static str>(library)
                }).await;
                busy.set(false);
                if label.get_untracked()!=name || !fresh(&version) {
                    message.set("Work changed. Compare again.".into());
                    return;
                }
                match result {
                    Ok(Ok(lib))=>if !save(store,&base,Some(lib)) {
                        message.set("Commands changed or could not be saved. Reopen Quick Open.".into());
                    },
                    Ok(Err(e))=>message.set(e.into()),
                    Err(_)=>message.set("Check stopped. Try again.".into()),
                }
            })));
        }))
}

pub(in super::super) fn reuse(
    store: Store,
    base: Rc<Book>,
    label: String,
    site: String,
    program: Program,
) -> View {
    let text = signal(String::new());
    let result = signal(None::<(Value, Value)>);
    let message = signal(String::new());
    let busy = signal(false);
    let owner = Owner::current();
    let previous = base.clone();
    let source = json!(program).to_string();
    let check = base.clone();
    let run = button_sized("Run on this input", Tone::Plain, BtnSize::Sm, move || {
        if nsh_ui_sdk::is_agent_action_in_progress() || busy.get_untracked() {
            return;
        }
        let argument = text.get_untracked();
        if argument.len() > LIMIT
            || !store
                .desktop
                .monitor_rules
                .with_untracked(|b| b == check.as_ref())
        {
            message.set("Input too large or commands changed.".into());
            return;
        }
        let Ok(data) = serde_json::from_str::<Value>(&argument) else {
            message.set("Enter one JSON value.".into());
            return;
        };
        let snapshot = data.clone();
        let p = program.clone();
        let old = check.clone();
        busy.set(true);
        message.set("Running…".into());
        owner.run(|| {
            drop(spawn(async move {
                let output = blocking(move || p.evaluate(&data, &mut Budget::new())).await;
                busy.set(false);
                if argument != text.get_untracked() {
                    return;
                }
                if !store
                    .desktop
                    .monitor_rules
                    .with_untracked(|b| b == old.as_ref())
                {
                    message.set("Command changed. Reopen Quick Open.".into());
                    return;
                }
                match output {
                    Ok(Ok(v)) => result.set(Some((snapshot, v))),
                    Ok(Err(e)) => message.set(e.into()),
                    Err(_) => message.set("Run stopped.".into()),
                }
            }))
        });
    });
    let valid = move || {
        store
            .desktop
            .monitor_rules
            .with_untracked(|b| b == previous.as_ref())
    };
    let title = label.clone();
    let mut controls = row().gap(px(6.)).child(run);
    if base
        .rules
        .undo
        .as_ref()
        .is_some_and(|lib| lib.resolve(&site).is_none())
    {
        let base = base.clone();
        controls = controls.child(button_sized(
            "Undo save",
            Tone::Plain,
            BtnSize::Xs,
            move || {
                if !save(store, &base, None) {
                    message.set("Commands changed. Reopen Quick Open.".into());
                }
            },
        ));
    }
    let form=column().p(px(16.)).gap(px(8.))
        .child(small(format!("{title} · pinned copy")))
        .child(scroll().max_h(px(120.)).child(mono_small(source.clone()).selectable(true)))
        .child(caption("Enter a new input as one JSON value. This command has no access to the current project."))
        .child(input().w_full().multiline(true).h(px(90.)).value(move ||text.get()).on_change(move |v:&str|{
            text.set(v.to_owned());message.set(String::new());
        }))
        .child(dynamic(move ||small(message.get())))
        .child(controls.child(button_sized("Remove",Tone::Plain,BtnSize::Xs,move ||{
            let mut lib=base.rules.library.clone();
            lib.detach(&site);
            if !save(store,&base,Some(lib)){message.set("Commands changed. Reopen Quick Open.".into());}
        })).child(button_sized("Close",Tone::Plain,BtnSize::Xs,move ||store.close_palette())));
    let first = std::cell::RefCell::new(Some(form));
    view().child(dynamic(move || {
        if let Some((data, value)) = result.get() {
            return panel(store, label.clone(), &source, data, value, valid.clone())
                .unwrap_or_else(|| view().child(caption("Unsupported source")));
        }
        first.borrow_mut().take().unwrap_or_else(view)
    }))
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn live_trial_pinned_copy_reopens_on_new_input_and_undo_refuses_a_stale_writer() {
    let dir = tempfile::tempdir().unwrap();
    let open = || Book::open(Some(dir.path().join("commands.json")));
    let initial = open();
    let mut library = initial.rules.library.clone();
    let program:Program=serde_json::from_value(json!({
        "run":"scale","definitions":{"scale":{"input":"int","output":"int","body":{"typescript":"(x: number) => x * 3"}}},
        "examples":[{"run":"scale","input":4,"want":12}]
    })).unwrap();
    library.pin_input("Triple", program.clone()).unwrap();
    assert!(library.pin_input("Triple", program).is_err());
    initial.methods(Some(library)).unwrap();
    let saved = open();
    let lib = &saved.rules.library;
    let (site, label, scope) = lib.commands().next().unwrap();
    assert_eq!((label, scope), ("Triple", None));
    assert_eq!(
        lib.resolve(site)
            .unwrap()
            .evaluate(&json!(7), &mut Budget::new())
            .unwrap(),
        21
    );
    assert!(initial.methods(Some(Library::default())).is_none());
    saved.methods(None).unwrap();
    assert_eq!(open().rules.library, initial.rules.library);
}

#[cfg(all(test, target_os = "macos"))]
#[test]
#[ignore = "requires an independent synthetic Action and withheld cases in ALAN_LIVE_EVIDENCE"]
fn live_held_out_reopen_the_checked_action_without_transcribing_its_program() {
    use crate::model::ActionReceipt;
    let folder = std::path::PathBuf::from(std::env::var_os("ALAN_LIVE_EVIDENCE").unwrap());
    let read = |name: &str| std::fs::read_to_string(folder.join(name)).unwrap();
    let receipt = read("result");
    let action = ActionReceipt::from_files(
        "sample",
        read("name").trim(),
        read("status").trim(),
        &receipt,
    );
    let evidence = action
        .checked_output(&receipt, read("output").as_bytes())
        .expect("checked, complete and unmodified Action");
    let (data, answer) = evidence.observation.as_ref().unwrap();
    let program: Program = serde_json::from_str(&evidence.source).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let open = || Book::open(Some(dir.path().join("methods.json")));
    let before = open();
    let mut next = before.rules.library.clone();
    let trace = std::time::Instant::now();
    next.pin_input("Revisit", program).unwrap();
    before.methods(Some(next)).unwrap();
    let saved = open();
    let lib = &saved.rules.library;
    let command = lib.resolve(lib.commands().next().unwrap().0).unwrap();
    assert_eq!(command.evaluate(data, &mut Budget::new()).unwrap(), *answer);
    eprintln!("Pin, reopen and reproduce: {:?}", trace.elapsed());
    let withheld: Vec<(Value, Value)> = serde_json::from_str(&read("held.json")).unwrap();
    assert!(!withheld.is_empty());
    for (input, want) in &withheld {
        assert_ne!(input, data);
        assert_eq!(command.evaluate(input, &mut Budget::new()).unwrap(), *want);
    }
    eprintln!("Verified {} held-out cases", withheld.len());
    saved.methods(None).unwrap();
    assert_eq!(open().rules.library, before.rules.library);
}
