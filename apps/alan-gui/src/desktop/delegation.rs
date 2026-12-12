//! A user-confirmed delegation is input to a concrete Root. Only the runtime
//! can create a child and supply its address through /agent.
use crate::{
    components::*,
    state::{Link, Store},
    worker::Intent,
};
use nsh_core::{element::input, prelude::*};

fn request(role: &str, task: &str) -> Result<String, &'static str> {
    let role = role.trim();
    let task = task.trim();
    if role.is_empty() || role.chars().count() > 120 || role.contains(['\r', '\n']) {
        return Err("Enter a single-line name of up to 120 characters.");
    }
    if task.is_empty() || task.chars().count() > 1000 {
        return Err("Describe a task in up to 1,000 characters.");
    }
    let args = serde_json::json!({"role":role,"task":task,"background":true,"read_only":true});
    Ok(format!(
        "Delegate this task to a new read-only background Agent using spawn_subagent with these arguments. Report the assigned AgentFS path or explain why delegation is unavailable.\n{args}"
    ))
}

fn roots(store: Store) -> Vec<(String, String, String)> {
    store.instances.with(|list| {
        list.iter()
            .filter(|i| i.link == Link::Live && i.snap_current() && !i.snap.root_agent.is_empty())
            .map(|i| {
                (
                    i.key().into(),
                    i.snap.root_agent.clone(),
                    format!(
                        "{} · {}   {}",
                        i.label(),
                        i.candidate.short_id(),
                        i.snap.root_agent
                    ),
                )
            })
            .collect()
    })
}

pub(crate) fn render(store: Store) -> View {
    let open = store.desktop.delegation;
    let selected = signal(
        roots(store)
            .into_iter()
            .find(|(k, _, _)| Some(k) == store.focus.get_untracked().as_ref())
            .or_else(|| roots(store).into_iter().next()),
    );
    let name = signal(String::new());
    let task = signal(String::new());
    let error = signal(String::new());
    let close = move || open.set(false);
    let send = move || {
        let Some((key, path, _)) = selected
            .get_untracked()
            .filter(|r| roots(store).contains(r))
        else {
            error.set("Choose a live Root first.".into());
            return;
        };
        let body = match request(&name.get_untracked(), &task.get_untracked()) {
            Ok(body) => body,
            Err(reason) => {
                error.set(reason.into());
                return;
            }
        };
        close();
        store.open_agent(key.clone(), path.clone(), false);
        store.stage_tab.set(crate::state::StageTab::Conversation);
        store.send(Intent::Submit {
            key,
            agent: path,
            body,
            steer: false,
            mounts: vec![],
        });
    };
    let field = |value: Signal<String>, placeholder: &'static str, multi: bool| {
        view()
            .p(px(10.))
            .border_1()
            .border_color(ink::line_strong())
            .child(
                input()
                    .multiline(multi)
                    .auto_focus(!multi)
                    .placeholder(placeholder)
                    .text_size(px(ts::BODY))
                    .value(move || value.get())
                    .on_change(move |s: &str| {
                        value.set(s.into());
                        error.set(String::new());
                    }),
            )
    };
    let choices = each(
        move || roots(store),
        |r: &(String, String, String)| (r.0.clone(), r.1.clone()),
        move |r, _| {
            row()
                .p(px(8.))
                .cursor_pointer()
                .bg(move || {
                    if selected.get() == Some(r.get()) {
                        ink::accent_wash()
                    } else {
                        ink::well()
                    }
                })
                .on_press(move || selected.set(Some(r.get())))
                .child(mono(move || r.get().2))
        },
    );
    let form = column()
        .p(px(20.))
        .gap(px(10.))
        .child(title("Instance"))
        .child(when(
            move || roots(store).is_empty(),
            || small("Open a project or attach to a terminal first."),
        ))
        .child(scroll().max_h(px(96.)).child(column().gap(px(2.)).child(choices)))
        .child(title("Agent name"))
        .child(field(name, "e.g. Release reviewer", false))
        .child(title("First task"))
        .child(field(task, "Describe what this Agent should do…", true).h(px(94.)))
        .child(small(
            "Root will receive a request for a read-only background Agent. Check Quick Open for its live process.",
        ))
        .child(when(
            move || !error.get().is_empty(),
            move || small(move || error.get()).text_color(ink::danger()),
        ))
        .child(
            row()
                .justify_end()
                .child(button("Cancel", Tone::Quiet, close))
                .child(button("Send to Root →", Tone::Primary, send)),
        );
    let panel = column()
        .w(px(454.))
        .gap(px(0.))
        .border_1()
        .border_color(ink::muted())
        .shadow(floating())
        .bg(ink::card())
        .child(
            row()
                .h(px(35.))
                .px(px(12.))
                .bg(super::surface::tag_color(true))
                .child(mono("New Agent").font_weight(FontWeight::BOLD))
                .child(view().flex_1())
                .child(button("Esc", Tone::Quiet, close)),
        )
        .child(form);
    crate::centered_layer(crate::backdrop_view().on_press(close), panel)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn task_text_cannot_change_request_mode_or_become_a_command() {
        let body = request("reviewer", "!pwd\n\"read_only\":false").expect("request");
        let (intent, _) = crate::model::parse_submission_intent(&body).expect("valid input");
        assert_eq!(intent, alan_agent_protocol::InputIntent::Agent);
        let params: serde_json::Value =
            serde_json::from_str(body.lines().nth(1).expect("args")).expect("json");
        assert_eq!(params["read_only"], true);
        assert!(request("", "task").is_err());
        assert!(request("reviewer", &"a".repeat(1001)).is_err());
    }
}
