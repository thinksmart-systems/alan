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
            "definitions":{(self.name):{"input":"record","output":self.kind,"body":{"typescript":self.source}}},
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::agents_monitor::build_entry;
    use crate::method::requests::discover;
    use serde_json::json;

    fn row(outcome: &str) -> AgentEntry {
        let mut inst =
            crate::agent_bridge::tests::mock_live_instance("Alpha", "/agent/2", "/agent/1");
        inst.snap.census_complete = true;
        inst.snap.observed = Some(std::time::Instant::now());
        inst.snap.requests_complete = true;
        let data = json!({
            "version":1,
            "runtime":{"boot_id":"Alpha","pid":2,"backend":"local","recovered":false,
                "effects":{"revision":2,"count":1,"operations":[{"id":"ef-00000000-0000-4000-8000-000000000001","outcome":outcome}]}},
            "completed":0,"failed":0,"unresolved":0,"has_work":false,"pending":[],
            "observed_at":std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()
        });
        inst.snap.continuity = alan_agent_protocol::continuity::Observation::parse(
            data.to_string().as_bytes(),
            "Alpha",
            "/agent/2",
        );
        let mut row = build_entry(&inst, "/agent/2", "");
        crate::desktop::island::order::modify::observe(&mut row, &inst);
        row
    }

    fn keys(value: &Value) -> Vec<&str> {
        let mut keys = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>();
        keys.sort();
        keys
    }

    fn program(input: &str, output: &str, body: Value) -> Program {
        serde_json::from_value(json!({
            "definitions":{"test":{"input":input,"output":output,"body":body}},
            "run":"test"
        }))
        .unwrap()
    }

    fn rows() -> Vec<Sample> {
        [
            json!({"state":"Running","unknown":true}),
            json!({"state":"Idle","unknown":false}),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, value)| Sample {
            class: false,
            witness: i.to_string(),
            value,
        })
        .collect()
    }

    #[test]
    fn discover_work_contract_matches_real_projections() {
        let manual = discover();
        assert!(
            manual["work"].is_string(),
            "work must stay a string for existing clients"
        );
        let contract = &manual["work_contract"];
        let fields = contract["fields"].as_object().unwrap();
        let documented = |value: &Value| {
            for key in keys(value) {
                assert!(fields.contains_key(key), "undocumented work field {key}");
            }
        };

        let mut entry = row("failed");
        entry.stream = Some(("Workstream", "Alpha".into(), "release".into()));
        let sample = super::super::sample(&entry, false).unwrap().value;
        documented(&sample);
        assert_eq!(keys(&sample), ["pending", "project", "state", "unknown"]);

        let builtin = inputs(&[entry.clone()]).unwrap();
        let builtin_value = &builtin[0].value;
        documented(builtin_value);
        assert_eq!(
            keys(builtin_value),
            ["pending", "project", "source", "state", "unknown"]
        );

        entry.evidence.complete = false;
        let incomplete = super::super::sample(&entry, false).unwrap().value;
        documented(&incomplete);
        assert!(!incomplete.as_object().unwrap().contains_key("pending"));

        entry.stream = None;
        let no_project = super::super::sample(&entry, false).unwrap().value;
        documented(&no_project);
        assert!(!no_project.as_object().unwrap().contains_key("project"));

        entry.effects = None;
        assert!(super::super::sample(&entry, false).is_none());
        let fallback = inputs(&[entry]).unwrap();
        let fallback_value = &fallback[0].value;
        documented(fallback_value);
        assert_eq!(keys(fallback_value), ["source", "state"]);

        let rows = rows();
        let bool_record = program("record", "bool", json!({"field":"unknown"}));
        assert_eq!(
            super::super::output(&bool_record, &rows, true).unwrap(),
            Output::Report(json!([true, false]))
        );
        assert_eq!(
            super::super::output(&bool_record, &rows, false).unwrap(),
            Output::Priority(vec![true, false])
        );
        let text_record = program("record", "text", json!({"field":"state"}));
        assert_eq!(
            super::super::output(&text_record, &rows, true).unwrap(),
            Output::Report(json!(["Running", "Idle"]))
        );
        assert!(super::super::output(&text_record, &rows, false).is_err());
        let bool_list = program("list", "bool", json!({"gt":["count",{"value":0}]}));
        assert_eq!(
            super::super::output(&bool_list, &rows, true).unwrap(),
            Output::Report(json!(true))
        );
        assert_eq!(
            project(&bool_list, &rows).unwrap(),
            Output::Report(json!(true))
        );

        let outputs = contract["outputs"].as_object().unwrap();
        assert!(
            outputs["monitor_and_quick_open"]
                .as_str()
                .unwrap()
                .contains("priority")
        );
        let saved = outputs["saved_commands"].as_str().unwrap();
        assert!(saved.contains("per-row report"));
        assert!(saved.contains("including bool"));
        let builtins_text = outputs["builtins"].as_str().unwrap();
        for phrase in [
            "record input",
            "bool or text",
            "non-blank",
            "160 bytes",
            "control characters",
        ] {
            assert!(
                builtins_text.contains(phrase),
                "builtins contract missing {phrase}"
            );
        }

        for cmd in ALL {
            let p = cmd.default_program().unwrap();
            let def = p.definitions.get(&p.run).unwrap();
            assert_eq!(def.input, Kind::Record);
            assert!(matches!(def.output, Kind::Bool | Kind::Text));
            let example = serde_json::to_value(&p).unwrap();
            let input = &example["examples"][0]["input"];
            assert!(input.get("state").is_some());
            assert!(input.get("source").is_some());
            let want = &example["examples"][0]["want"];
            match def.output {
                Kind::Bool => assert!(want.is_boolean()),
                Kind::Text => assert!(want.is_string()),
                _ => unreachable!(),
            }
            let rows = inputs(&[row("failed")]).unwrap();
            let values = rows
                .iter()
                .map(|_| match def.output {
                    Kind::Bool => json!(true),
                    Kind::Text => json!("Running"),
                    _ => unreachable!(),
                })
                .collect::<Vec<_>>();
            assert_eq!(values.len(), rows.len());
            validate(cmd.site, &p, &Output::Report(Value::Array(values))).unwrap();
        }

        if cfg!(target_os = "macos") {
            let text = ALL.iter().find(|c| c.kind == Kind::Text).unwrap();
            let p = text.default_program().unwrap();
            let report = |values: Vec<Value>| Output::Report(Value::Array(values));
            assert!(validate(text.site, &p, &report(vec![json!("ok")])).is_ok());
            assert!(validate(text.site, &p, &report(vec![json!("")])).is_err());
            assert!(validate(text.site, &p, &report(vec![json!("   ")])).is_err());
            assert!(validate(text.site, &p, &report(vec![json!("a".repeat(160))])).is_ok());
            assert!(validate(text.site, &p, &report(vec![json!("a".repeat(161))])).is_err());
            assert!(validate(text.site, &p, &report(vec![json!("a\nb")])).is_err());
            assert!(validate(text.site, &p, &report(vec![json!("a\u{7}b")])).is_err());
        }
    }
}
