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

pub(super) const ALL: &[Command] = if !cfg!(target_os = "macos") {
    &[]
} else {
    &[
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
    ]
};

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

pub(in crate::desktop) fn imports(lib: &Library, p: &mut Program, pin: bool) {
    for cmd in ALL {
        if !pin
            && lib
                .source
                .as_ref()
                .is_some_and(|s| s.definitions.contains_key(cmd.name))
        {
            continue;
        }
        if let Some(default) = cmd.default_program() {
            p.import_default(&default);
        }
    }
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
                sample(row, false)
                    .map(|mut s| {
                        s.value["source"] = json!(row.source.label());
                        s
                    })
                    .unwrap_or_else(|| Sample {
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

    #[cfg(all(test, target_os = "macos"))]
    pub(in crate::desktop) fn run(lib: &Library, entries: &[AgentEntry]) -> Self {
        Self::evaluate(lib, &snapshot(entries))
    }

    fn evaluate(lib: &Library, data: &Snapshot) -> Self {
        let rows = data
            .iter()
            .map(|(key, value)| Sample {
                witness: key.1.clone(),
                value: value.clone(),
                class: false,
            })
            .collect::<Vec<_>>();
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
                    data.iter()
                        .map(|(key, _)| key.clone())
                        .zip(result)
                        .collect(),
                );
            }
        }
        Self(values)
    }
}

type Snapshot = Vec<((String, String), Value)>;
fn snapshot(entries: &[AgentEntry]) -> Snapshot {
    let Some(rows) = inputs(entries) else {
        return vec![];
    };
    entries
        .iter()
        .zip(rows)
        .map(|(e, s)| ((e.instance_key.clone(), e.agent_path.clone()), s.value))
        .collect()
}

// Coalesce refreshes while a worker runs. Changes to preview text alone
// don't affect these commands. Only an exact input and binding match can
// replace the native fallback.
pub(crate) fn observe(store: Store, entries: Memo<Vec<AgentEntry>>) -> Memo<Results> {
    let key = computed(move || {
        (
            store.desktop.monitor_rules.with(|b| b.rules.generation),
            entries.with(|e| snapshot(e)),
        )
    });
    let results = signal(None::<((u64, Snapshot), Results)>);
    let busy = signal(false);
    effect(move || {
        let next = key.get();
        if ALL.is_empty()
            || next.1.is_empty()
            || busy.get()
            || results.with_untracked(|r| r.as_ref().is_some_and(|(k, _)| k == &next))
        {
            return;
        }
        let lib = store
            .desktop
            .monitor_rules
            .with_untracked(|b| b.rules.library.clone());
        busy.set(true);
        drop(spawn(async move {
            let rows = next.1.clone();
            let output = blocking(move || Results::evaluate(&lib, &rows))
                .await
                .unwrap_or_default();
            results.set(Some((next, output)));
            busy.set(false);
        }));
    });
    computed(move || {
        results.with(|r| match r {
            Some((k, out)) if key.with(|current| current == k) => out.clone(),
            _ => Results::default(),
        })
    })
}
