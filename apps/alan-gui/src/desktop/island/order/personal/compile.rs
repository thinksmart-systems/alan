//! Compile only on explicit request. Do not block rendering or replace the
//! active library while the toolchain works.
use super::*;

pub(super) fn controls(
    store: Store,
    base: std::rc::Rc<Book>,
    source: Signal<String>,
    built: Signal<Option<(String, Program)>>,
    message: Signal<String>,
) -> View {
    // The button disappears as soon as the build starts. Tie completion
    // to the editor so changing the button cannot cancel delivery.
    let editor = Owner::current();
    let busy = signal(false);
    let current = base.clone();
    let mut body = column().child(dynamic(move || {
        let text = source.get();
        if text.len() > LIMIT {
            return view();
        }
        let Ok(mut program) = serde_json::from_str::<Program>(&text) else {
            return view();
        };
        if program.sources().next().is_none() {
            return view();
        }
        if busy.get() {
            return view().child(caption("Building Rust and checking examples…"));
        }
        // Never add shared definitions or examples to the candidate itself.
        current.rules.library.hydrate(&mut program);
        if let Some((s, p)) = built.get()
            && s == text
        {
            program = p;
        }
        if let Ok(catalog) = current.rules.library.check_candidate(&program) {
            let details = catalog
                .iter()
                .filter_map(|(n, v)| {
                    v.get("build")
                        .map(|b| format!("{n} · {} · {}", b["compiler"], b["sha256"]))
                })
                .collect::<Vec<_>>()
                .join("\n");
            return view().child(
                scroll()
                    .max_h(px(70.))
                    .child(mono_small(details).selectable(true)),
            );
        }
        let context = current.clone();
        view().child(button_sized(
            "Build Rust and check examples",
            Tone::Plain,
            BtnSize::Xs,
            move || {
                if busy.get_untracked() || source.get_untracked() != text {
                    return;
                }
                busy.set(true);
                message.set(String::new());
                let mut p = program.clone();
                let lib = context.rules.library.clone();
                let original = text.clone();
                editor.run(|| {
                    drop(spawn(async move {
                        let result = blocking(move || {
                            builtins::imports(&lib, &mut p, false);
                            p.build()?;
                            lib.check_candidate(&p).map_err(str::to_owned)?;
                            Ok::<_, String>(p)
                        })
                        .await;
                        busy.set(false);
                        if original != source.get_untracked() {
                            return;
                        }
                        match result {
                            Ok(Ok(p)) => {
                                built.set(Some((original, p)));
                                message.set("Examples passed. Try it on your work.".into());
                            }
                            Ok(Err(e)) => message.set(e),
                            Err(_) => message.set("Build stopped. Try again.".into()),
                        }
                    }))
                });
            },
        ))
    }));
    if base.rules.library.has_builds() || base.rules.undo.as_ref().is_some_and(Library::has_builds)
    {
        let confirm = signal(false);
        body=body.child(dynamic(move||{
            if !confirm.get(){
                return view().child(button_sized("Remove Rust commands…",Tone::Plain,BtnSize::Xs,move||confirm.set(true)))
            }
            let base=base.clone();
            column().child(caption("Removes Rust commands, dependent commands, their copies and the undo history on this device."))
                .child(button_sized("Remove permanently",Tone::Plain,BtnSize::Xs,move||{
                    if store.desktop.monitor_rules.with_untracked(|b|b==base.as_ref())
                        && let Some(next)=base.revoke(){
                        store.desktop.monitor_rules.set(next);
                        store.desktop.monitor_order.set(None);
                        store.desktop.method_request.set(None);
                        store.close_palette();
                    }else{message.set("Settings changed. Reopen to review.".into());}
                }))
        }));
    }
    body
}
