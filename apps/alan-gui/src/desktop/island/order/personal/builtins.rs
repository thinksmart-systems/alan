//! Shipped commands have explicit use sites. A matching name in an older
//! personal library never authorizes it to take over a desktop behavior.
use super::*;
use crate::method::program::Kind;
use serde_json::Value;
use std::collections::BTreeMap;

pub(crate) const RUNNING: &str = "desktop/running";
pub(crate) const EXTERNAL: &str = "desktop/external";
pub(crate) const ACTIVITY: &str = "desktop/activity";

pub(super) struct Command {
    pub site: &'static str,
    pub name: &'static str,
    kind: Kind,
    source: &'static str,
    want: fn() -> Value,
}

pub(super) const ALL: &[Command] = &[
    Command {
        site: RUNNING,
        name: "Running filter",
        kind: Kind::Bool,
        source: "x => x.state === 'Running'",
        want: || json!(true),
    },
    Command {
        site: EXTERNAL,
        name: "External filter",
        kind: Kind::Bool,
        source: "x => x.source === 'External'",
        want: || json!(false),
    },
    Command {
        site: ACTIVITY,
        name: "Activity label",
        kind: Kind::Text,
        source: "x => x.source === 'Managed' || x.state === 'Client connected' ? x.state : x.state + ' · ' + x.source",
        want: || json!("Running · Terminal"),
    },
];

pub(super) fn command(site: &str) -> Option<&'static Command> {
    ALL.iter().find(|c| c.site == site)
}

impl Command {
    fn default_program(&self) -> Option<Program> {
        serde_json::from_value(json!({
            "definitions":{(self.name):{"input":"record","output":self.kind,"body":{"javascript":self.source}}},
            "run":self.name,"examples":[{"run":self.name,"input":{"state":"Running","source":"Terminal","unknown":false,"pending":0},"want":(self.want)()}]
        })).ok()
    }
}

pub(super) fn resolve(lib: &Library, site: &str) -> Option<Program> {
    lib.resolve(site)
        .or_else(|| command(site)?.default_program())
}

pub(super) fn validate(site: &str, p: &Program, out: &Output) -> Result<(), &'static str> {
    let Some(slot) = command(site) else {
        return Ok(());
    };
    let def = &p.definitions[&p.run];
    if def.input != Kind::Record || def.output != slot.kind {
        return Err("Keep the command input and output types");
    }
    if let Output::Report(Value::Array(values)) = out
        && slot.kind == Kind::Text
        && values.iter().any(|v| {
            v.as_str().is_none_or(|s| {
                s.trim().is_empty() || s.len() > 160 || s.chars().any(char::is_control)
            })
        })
    {
        return Err("Use a short single-line label");
    }
    Ok(())
}

// Display facts still exist on a disconnected row. Do not fabricate an
// outcome, pending count or a project when their evidence is unavailable.
pub(super) fn inputs(rows: &[AgentEntry]) -> Option<Vec<Sample>> {
    if rows.is_empty() || rows.len() > modify::LIMIT {
        return None;
    }
    Some(
        rows.iter()
            .map(|row| {
                sample(row, false).unwrap_or_else(|| Sample {
                    class: false,
                    witness: row.row_key(),
                    value: json!({"state":row.state.label(),"source":row.source.label()}),
                })
            })
            .collect(),
    )
}

#[derive(Clone, PartialEq, Default)]
pub(crate) struct Results(BTreeMap<&'static str, BTreeMap<(String, String), Value>>);

impl Results {
    pub(crate) fn get(&self, site: &str, e: &AgentEntry) -> Option<&Value> {
        self.0
            .get(site)?
            .get(&(e.instance_key.clone(), e.agent_path.clone()))
    }

    pub(in crate::desktop) fn run(lib: &Library, entries: &[AgentEntry]) -> Self {
        let Some(rows) = inputs(entries) else {
            return Self::default();
        };
        let mut values = BTreeMap::new();
        for cmd in ALL {
            let Some(p) = resolve(lib, cmd.site) else {
                continue;
            };
            let Ok(out) = output(&p, &rows, true) else {
                continue;
            };
            if validate(cmd.site, &p, &out).is_err() {
                continue;
            }
            if let Output::Report(Value::Array(result)) = out {
                values.insert(
                    cmd.site,
                    entries
                        .iter()
                        .map(|e| (e.instance_key.clone(), e.agent_path.clone()))
                        .zip(result)
                        .collect(),
                );
            }
        }
        Self(values)
    }
}

// Keep native fallbacks visible while a worker runs. The current snapshot
// must match both the reviewed bindings and the exact consumer input.
pub(crate) fn observe(store: Store, entries: Memo<Vec<AgentEntry>>) -> Memo<Results> {
    let generation = computed(move || store.desktop.monitor_rules.with(|b| b.rules.generation));
    let results = signal(None::<(u64, Vec<AgentEntry>, Results)>);
    effect(move || {
        let id = generation.get();
        let rows = entries.get();
        if rows.is_empty() || !cfg!(target_os = "macos") {
            return;
        }
        let lib = store
            .desktop
            .monitor_rules
            .with_untracked(|b| b.rules.library.clone());
        drop(spawn(async move {
            if let Ok((rows, output)) = blocking(move || {
                let output = Results::run(&lib, &rows);
                (rows, output)
            })
            .await
                && generation.get_untracked() == id
                && entries.with_untracked(|current| *current == rows)
            {
                results.set(Some((id, rows, output)));
            }
        }));
    });
    computed(move || {
        results.with(|r| match r {
            Some((id, rows, out))
                if *id == generation.get() && entries.with(|list| list == rows) =>
            {
                out.clone()
            }
            _ => Results::default(),
        })
    })
}
