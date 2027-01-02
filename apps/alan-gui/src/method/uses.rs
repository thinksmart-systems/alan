//! A consumer supplies an ordered subset of typed values. Commands, navigation
//! and access handles never enter the evaluator or durable source.
use super::{
    Plan,
    program::{Budget, Kind, Program},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{cmp::Reverse, collections::BTreeMap};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Library {
    // Portable source never supplies its own executable. Images arrive only
    // through a local build and are saved once per source in this snapshot.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    builds: super::rust::Builds,
    pub source: Option<Program>,
    links: BTreeMap<String, Link>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Link {
    Follow(String),
    Command {
        name: String,
        project: Option<String>,
    },
    Pin(Program),
}

impl Library {
    pub fn hydrate(&self, p: &mut Program) {
        for id in p.sources().map(super::rust::Source::id).collect::<Vec<_>>() {
            if let Some(b) = self.builds.get(&id).filter(|b| b.matches(&id)) {
                p.builds.insert(id, b.clone());
            }
        }
    }
    pub fn has_builds(&self) -> bool {
        !self.builds.is_empty()
    }
    fn compact(&mut self) {
        let mut ids = std::collections::BTreeSet::new();
        for p in self
            .source
            .iter()
            .chain(self.links.values().filter_map(|l| match l {
                Link::Pin(p) => Some(p),
                _ => None,
            }))
        {
            ids.extend(p.sources().map(super::rust::Source::id));
        }
        self.builds.retain(|id, _| ids.contains(id));
    }
    pub fn revoke(&mut self) {
        self.builds.clear();
        if let Some(p) = &mut self.source
            && !p.remove_rust()
        {
            self.source = None;
        }
        self.links.retain(|_, link| match link {
            Link::Follow(n) | Link::Command { name: n, .. } => self
                .source
                .as_ref()
                .is_some_and(|p| p.definitions.contains_key(n)),
            Link::Pin(p) => {
                let entry = p.run.clone();
                p.remove_rust() && p.run == entry
            }
        });
    }
    pub fn resolve(&self, site: &str) -> Option<Program> {
        let mut p = match self.links.get(site)? {
            Link::Pin(p) => p.clone(),
            Link::Follow(name) | Link::Command { name, .. } => {
                let mut program = self.source.clone()?;
                program.run = name.clone();
                program
            }
        };
        self.hydrate(&mut p);
        Some(p)
    }
    pub fn sites(&self) -> impl Iterator<Item = &str> {
        self.links.keys().map(String::as_str)
    }
    pub fn detach(&mut self, site: &str) {
        self.links.remove(site);
        self.compact();
    }
    // Before a destination is chosen, a build may be valid as a standalone
    // copy or as a shared edit. Only bind checks the selected context.
    pub fn check_candidate(&self, p: &Program) -> Result<BTreeMap<String, Value>, &'static str> {
        p.check().or_else(|_| {
            let mut shared = p.clone();
            self.prepare(&mut shared, false);
            shared.check()
        })
    }
    fn prepare(&self, p: &mut Program, pin: bool) {
        if !pin && let Some(base) = &self.source {
            p.extend_from(base);
        }
        self.hydrate(p);
    }
    pub fn bind(&mut self, site: &str, mut p: Program, pin: bool) -> Result<(), &'static str> {
        self.prepare(&mut p, pin);
        p.check()?;
        let mut next = self.clone();
        next.builds.append(&mut p.builds);
        let link = if pin {
            Link::Pin(p)
        } else {
            let name = p.run.clone();
            next.source = Some(p);
            Link::Follow(name)
        };
        next.links.insert(site.into(), link);
        next.compact();
        for site in next.sites() {
            next.resolve(site).ok_or("Missing method")?.check()?;
        }
        *self = next;
        Ok(())
    }
    pub fn pin_input(&mut self, label: &str, program: Program) -> Result<(), &'static str> {
        let label = label.trim();
        if label.is_empty()
            || label.len() > 80
            || label.contains('/')
            || label.chars().any(char::is_control)
        {
            return Err("Choose a short name without slashes");
        }
        if self.commands().any(|(_, name, _)| name == label) {
            return Err("A command already has that name");
        }
        self.bind(&format!("input/{label}"), program, true)
    }

    pub fn commands(&self) -> impl Iterator<Item = (&str, &str, Option<&str>)> {
        self.links.iter().filter_map(|(site, link)| match link {
            Link::Command { name, project } => {
                Some((site.as_str(), name.as_str(), project.as_deref()))
            }
            Link::Pin(_) => site
                .strip_prefix("input/")
                .map(|label| (site.as_str(), label, None)),
            _ => None,
        })
    }
    pub fn command(&mut self, p: Program, project: Option<String>) -> Result<String, &'static str> {
        let name = p.run.clone();
        let site = format!("command/{name}");
        self.bind(&site, p, false)?;
        self.links
            .insert(site.clone(), Link::Command { name, project });
        Ok(site)
    }
    pub fn status(&self, site: &str) -> &'static str {
        match self.links.get(site) {
            None => "Default",
            Some(Link::Pin(_)) => "Pinned",
            Some(Link::Follow(_)) => "Following",
            Some(Link::Command { .. }) => "Command",
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Sample {
    // Identity and observation version for preview invalidation only.
    pub witness: String,
    pub value: Value,
    pub class: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Output {
    Priority(Vec<bool>),
    Report(Value),
}

pub(crate) fn project(program: &Program, rows: &[Sample]) -> Result<Output, &'static str> {
    let def = program
        .definitions
        .get(&program.run)
        .ok_or("missing_method")?;
    let mut budget = Budget::new();
    match (def.input, def.output) {
        (Kind::Record, Kind::Bool) => {
            let mut keys = vec![];
            for row in rows {
                keys.push(
                    program
                        .evaluate(&row.value, &mut budget)?
                        .as_bool()
                        .ok_or("type")?,
                );
            }
            Ok(Output::Priority(keys))
        }
        (Kind::List, _) => {
            let input = Value::Array(rows.iter().map(|r| r.value.clone()).collect());
            let result = program.evaluate(&input, &mut budget)?;
            if result.to_string().len() > super::program::LIMIT {
                return Err("limit");
            }
            Ok(Output::Report(result))
        }
        _ => Err("Use a list method or a yes/no test on records"),
    }
}

impl Output {
    // Only the owner's eligible slots may move. A report is purely additive.
    pub fn apply<T: Clone>(&self, rows: &[Sample], items: &mut [T], eligible: impl Fn(&T) -> bool) {
        if let Self::Priority(keys) = self {
            if items.iter().filter(|item| eligible(item)).count() != rows.len()
                || keys.len() != rows.len()
            {
                return;
            }
            let mut classes = rows.iter();
            let mut keys = keys.iter();
            if let Some(plan) = Plan::build(
                items,
                |item| {
                    if eligible(item) {
                        classes.next().map(|r| r.class)
                    } else {
                        None
                    }
                },
                |_| keys.next().map(|k| Reverse(*k)),
            ) {
                plan.apply(items);
            }
        }
    }
}

#[test]
fn unfamiliar_values_can_feed_a_second_binding_and_a_fork_without_a_new_consumer_type() {
    use serde_json::json;
    let rows = [8, 5, 2]
        .into_iter()
        .map(|v| Sample {
            class: false,
            witness: v.to_string(),
            value: json!({"amplitude":v}),
        })
        .collect::<Vec<_>>();
    let p = |n, name| {
        serde_json::from_value::<Program>(json!({"run":name,"definitions":{
        "loud":{"input":"record","output":"bool","body":{"gt":[{"field":"amplitude"},{"value":n}]}},
        "selected":{"input":"list","output":"list","body":{"filter":{"call":"loud"}}},
        "population":{"input":"list","output":"int","body":{"pipe":[{"call":"selected"},"count"]}}
    }})).unwrap()
    };
    let mut lib = Library::default();
    lib.bind("meter", p(4, "population"), false).unwrap();
    lib.bind("archive", p(4, "population"), true).unwrap();
    lib.bind("scope", p(6, "loud"), false).unwrap();
    let output = |site| project(&lib.resolve(site).unwrap(), &rows).unwrap();
    assert_eq!(output("meter"), Output::Report(json!(1)));
    assert_eq!(output("archive"), Output::Report(json!(2)));
    assert_eq!(output("scope"), Output::Priority(vec![true, false, false]));
    let extra = |expected| {
        serde_json::from_value::<Program>(json!({
            "run":"empty","definitions":{"empty":{"input":"list","output":"bool",
              "body":{"eq":[{"call":"population"},{"value":0}]}}},
            "examples":[{"run":"empty","input":[],"want":expected}]
        }))
        .unwrap()
    };
    lib.bind("new", extra(true), false).unwrap();
    let prior = lib.clone();
    assert!(lib.bind("new", extra(false), false).is_err());
    assert_eq!(lib, prior);
    assert_eq!(
        project(&lib.resolve("new").unwrap(), &rows).unwrap(),
        Output::Report(json!(false))
    );
}
