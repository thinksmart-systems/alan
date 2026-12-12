use super::{Target, instance};
use crate::{
    model::Role,
    state::{Store, preview},
};
fn project(store: Store, target: &Target) -> String {
    if let Some(key) = target.boot() {
        instance(store, key).map(|i| i.label()).unwrap_or_default()
    } else if let Target::Project(key) = target {
        store.projects.with(|p| {
            p.iter()
                .find(|p| &p.project_key == key)
                .map(|p| p.display_name())
                .unwrap_or_default()
        })
    } else {
        "Alan".into()
    }
}
fn path(_store: Store, target: &Target) -> String {
    match target {
        Target::Agent(_, p) => p.clone(),
        _ => String::new(),
    }
}
fn topic(store: Store, t: &Target) -> String {
    match t {
        Target::Agent(k, p) => instance(store, k)
            .and_then(|i| {
                let messages = if i.snap.agent == *p {
                    &i.snap.messages
                } else {
                    &i.snap.peers.iter().find(|peer| peer.path == *p)?.messages
                };
                messages
                    .iter()
                    .find(|m| matches!(m.role, Role::User | Role::Command))
                    .map(|m| preview(&m.text, 52).replace('\n', " "))
            })
            .unwrap_or_else(|| "Alan Agent".into()),
        Target::Project(_) => "Project".into(),
        Target::Home => "Activity".into(),
    }
}
pub(super) fn description(store: Store, t: &Target) -> String {
    let boot = t
        .boot()
        .and_then(|k| instance(store, k))
        .map(|i| i.candidate.short_id())
        .unwrap_or_default();
    format!(
        "{}   ·   {}   {}   {}",
        topic(store, t),
        project(store, t),
        path(store, t),
        boot
    )
}
