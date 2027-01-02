//! A consumer supplies an ordered subset of typed values. Commands, navigation
//! and access handles never enter the evaluator or durable source.
pub(crate) use super::SiteScope;
use super::{
    Plan, is_path_or_uri,
    program::{Budget, Kind, Program},
    validate_site_key,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, VecDeque},
};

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
#[serde(untagged, deny_unknown_fields)]
enum FollowTarget {
    Legacy(String),
    Definition {
        name: String,
        #[serde(default)]
        site_scope: SiteScope,
    },
    Site {
        site: String,
        #[serde(default)]
        site_scope: SiteScope,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum PinTarget {
    Scoped {
        site_scope: SiteScope,
        program: Program,
    },
    Legacy(Program),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Link {
    Follow(FollowTarget),
    Command {
        name: String,
        project: Option<String>,
    },
    Pin(PinTarget),
    Fork {
        site_scope: SiteScope,
        origin_revision: String,
        origin_name: String,
        program: Program,
    },
}

impl Link {
    fn standalone(&self) -> Option<&Program> {
        match self {
            Self::Pin(PinTarget::Legacy(p) | PinTarget::Scoped { program: p, .. })
            | Self::Fork { program: p, .. } => Some(p),
            _ => None,
        }
    }
    fn shared_def(&self) -> Option<&str> {
        match self {
            Self::Follow(FollowTarget::Legacy(n) | FollowTarget::Definition { name: n, .. })
            | Self::Command { name: n, .. } => Some(n),
            _ => None,
        }
    }
    fn upstream(&self) -> Option<&str> {
        match self {
            Self::Follow(FollowTarget::Site { site, .. }) => Some(site),
            _ => None,
        }
    }
    fn scope_ref(&self) -> Option<&SiteScope> {
        match self {
            Self::Follow(
                FollowTarget::Definition { site_scope: s, .. }
                | FollowTarget::Site { site_scope: s, .. },
            )
            | Self::Pin(PinTarget::Scoped { site_scope: s, .. })
            | Self::Fork { site_scope: s, .. } => Some(s),
            _ => None,
        }
    }
    fn scope(&self, site: &str) -> SiteScope {
        if let Some(s) = self.scope_ref() {
            s.clone()
        } else if let Self::Command {
            project: Some(p), ..
        } = self
        {
            SiteScope::Project(p.clone())
        } else if matches!(self, Self::Pin(_)) && site.starts_with("input/") {
            SiteScope::ExplicitInput
        } else {
            SiteScope::Device
        }
    }
}

fn validate_fork_origin(rev: &str, name: &str) -> Result<(), &'static str> {
    let hex = rev.strip_prefix("sha256:").unwrap_or(rev);
    if hex.len() != 64
        || !hex
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err("Invalid origin revision");
    }
    let ok = !name.trim().is_empty() && name.len() <= 128 && !name.chars().any(char::is_control);
    (ok && !is_path_or_uri(name))
        .then_some(())
        .ok_or("Invalid origin name")
}

fn collect_calls(v: &Value, out: &mut BTreeSet<String>) {
    let Some(m) = v.as_object() else { return };
    if let Some(c) = m.get("call").and_then(Value::as_str) {
        out.insert(c.to_owned());
    } else if let Some(imp) = m.get("imports").and_then(Value::as_object) {
        out.extend(imp.values().filter_map(Value::as_str).map(str::to_owned));
    } else if !["value", "field", "rust", "rust_fn"]
        .iter()
        .any(|k| m.contains_key(*k))
    {
        for (k, c) in m {
            match (k.as_str(), c) {
                ("record", Value::Object(f)) => f.values().for_each(|e| collect_calls(e, out)),
                (_, Value::Array(xs)) => xs.iter().for_each(|e| collect_calls(e, out)),
                _ => collect_calls(c, out),
            }
        }
    }
}

fn bfs_closure(edges: &BTreeMap<String, BTreeSet<String>>, seeds: &mut BTreeSet<String>) {
    let mut q: VecDeque<String> = seeds.iter().cloned().collect();
    while let Some(node) = q.pop_front() {
        for next in edges.get(&node).into_iter().flatten() {
            if seeds.insert(next.clone()) {
                q.push_back(next.clone());
            }
        }
    }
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
        let mut ids = BTreeSet::new();
        for p in self
            .source
            .iter()
            .chain(self.links.values().filter_map(Link::standalone))
        {
            ids.extend(p.sources().map(super::rust::Source::id));
        }
        self.builds.retain(|id, _| ids.contains(id));
    }
    fn prune_broken_followers(&mut self) {
        let drop: BTreeSet<String> = self
            .links
            .iter()
            .filter(|(s, l)| l.upstream().is_some() && self.resolve_terminal(s).is_err())
            .map(|(s, _)| s.clone())
            .collect();
        self.links.retain(|s, _| !drop.contains(s));
    }
    pub fn revoke(&mut self) {
        self.builds.clear();
        if let Some(p) = &mut self.source
            && !p.remove_rust()
        {
            self.source = None;
        }
        self.links.retain(|_, link| match link {
            Link::Pin(PinTarget::Legacy(p) | PinTarget::Scoped { program: p, .. })
            | Link::Fork { program: p, .. } => {
                let entry = p.run.clone();
                p.remove_rust() && p.run == entry
            }
            l if l.upstream().is_some() => true,
            l => l.shared_def().is_some_and(|n| {
                self.source
                    .as_ref()
                    .is_some_and(|p| p.definitions.contains_key(n))
            }),
        });
        self.prune_broken_followers();
    }
    fn terminal_link(&self, site: &str) -> Result<&Link, &'static str> {
        let (mut seen, mut cur) = (BTreeSet::new(), site);
        loop {
            if !seen.insert(cur) {
                return Err("Follower cycle");
            }
            let link = self.links.get(cur).ok_or("Broken follower chain")?;
            match link.upstream() {
                Some(next) => cur = next,
                None => return Ok(link),
            }
        }
    }
    fn resolve_terminal(&self, site: &str) -> Result<Program, &'static str> {
        let link = self.terminal_link(site)?;
        let mut p = if let Some(prog) = link.standalone() {
            prog.definitions
                .contains_key(&prog.run)
                .then(|| prog.clone())
                .ok_or("Missing method")?
        } else {
            let name = link.shared_def().ok_or("Broken follower chain")?;
            let mut prog = self.source.clone().ok_or("Broken follower chain")?;
            if !prog.definitions.contains_key(name) {
                return Err("Broken follower chain");
            }
            prog.run = name.to_owned();
            prog
        };
        self.hydrate(&mut p);
        Ok(p)
    }
    pub fn resolve(&self, site: &str) -> Option<Program> {
        self.resolve_terminal(site).ok()
    }
    pub fn detach(&mut self, site: &str) {
        self.links.remove(site);
        self.prune_broken_followers();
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
    pub(crate) fn validate(
        &self,
        mut seen: Option<&mut BTreeSet<String>>,
    ) -> Result<(), &'static str> {
        let mut check = |p: Program| -> Result<(), &'static str> {
            if let Some(s) = seen.as_deref_mut()
                && (!p.builds.is_empty() || s.insert(p.revision()?))
            {
                p.check()?;
            }
            Ok(())
        };
        if let Some(src) = &self.source {
            if !src.definitions.contains_key(&src.run) {
                return Err("Missing method");
            }
            let mut p = src.clone();
            self.hydrate(&mut p);
            check(p)?;
        }
        for (site, link) in &self.links {
            validate_site_key(site)?;
            link.scope(site).validate()?;
            if let Some(t) = link.upstream() {
                validate_site_key(t)?;
            }
            if let Link::Fork {
                origin_revision: r,
                origin_name: n,
                ..
            } = link
            {
                validate_fork_origin(r, n)?;
            }
            check(self.resolve_terminal(site)?)?;
        }
        Ok(())
    }
    fn commit(&mut self, mutate: impl FnOnce(&mut Self)) -> Result<(), &'static str> {
        let mut next = self.clone();
        mutate(&mut next);
        next.compact();
        next.validate(Some(&mut BTreeSet::new()))?;
        *self = next;
        Ok(())
    }
    pub fn bind(&mut self, site: &str, p: Program, pin: bool) -> Result<(), &'static str> {
        self.bind_scoped(site, p, SiteScope::Device, pin)
    }
    pub(crate) fn bind_scoped(
        &mut self,
        site: &str,
        mut p: Program,
        scope: SiteScope,
        pin: bool,
    ) -> Result<(), &'static str> {
        self.prepare(&mut p, pin);
        self.commit(|next| {
            next.builds.append(&mut p.builds);
            let link = match (pin, scope) {
                (true, SiteScope::Device) => Link::Pin(PinTarget::Legacy(p)),
                (true, site_scope) => Link::Pin(PinTarget::Scoped {
                    site_scope,
                    program: p,
                }),
                (false, site_scope) => {
                    let name = p.run.clone();
                    next.source = Some(p);
                    Link::Follow(if site_scope == SiteScope::Device {
                        FollowTarget::Legacy(name)
                    } else {
                        FollowTarget::Definition { name, site_scope }
                    })
                }
            };
            next.links.insert(site.into(), link);
        })
    }
    pub fn pin_input(&mut self, label: &str, program: Program) -> Result<(), &'static str> {
        let label = label.trim();
        let bad = label.is_empty() || label.len() > 80 || label.contains('/');
        if bad || label.chars().any(char::is_control) {
            return Err("Choose a short name without slashes");
        }
        if self.commands().any(|(_, name, _)| name == label) {
            return Err("A command already has that name");
        }
        self.bind_scoped(
            &format!("input/{label}"),
            program,
            SiteScope::ExplicitInput,
            true,
        )
    }
    pub fn commands(&self) -> impl Iterator<Item = (&str, &str, Option<&str>)> {
        self.links.iter().filter_map(|(site, link)| {
            if let Link::Command { name, project } = link {
                return Some((site.as_str(), name.as_str(), project.as_deref()));
            }
            let (s, proj) = (site.as_str(), link.scope_ref().and_then(SiteScope::project));
            if let Some(p) = link.standalone() {
                let by_in = s.strip_prefix("input/").map(|l| (s, l, proj));
                by_in.or_else(|| {
                    s.strip_prefix("command/")
                        .map(|_| (s, p.run.as_str(), proj))
                })
            } else {
                s.strip_prefix("command/").map(|l| (s, l, proj))
            }
        })
    }
    pub fn command(
        &mut self,
        mut p: Program,
        project: Option<String>,
    ) -> Result<String, &'static str> {
        let (name, site) = (p.run.clone(), format!("command/{}", p.run));
        self.prepare(&mut p, false);
        self.commit(|next| {
            next.builds.append(&mut p.builds);
            next.source = Some(p);
            next.links
                .insert(site.clone(), Link::Command { name, project });
        })?;
        Ok(site)
    }
    pub fn status(&self, site: &str) -> &'static str {
        match self.links.get(site) {
            None => "Default",
            Some(Link::Pin(_)) => "Pinned",
            Some(Link::Follow(_)) => "Following",
            Some(Link::Command { .. }) => "Command",
            Some(Link::Fork { .. }) => "Forked",
        }
    }
}

#[allow(
    dead_code,
    reason = "Consumed by Phase 7 Slice 4 (P0.2b) live adoption wiring"
)]
impl Library {
    pub(crate) fn follow_site(
        &mut self,
        site: &str,
        target: &str,
        scope: SiteScope,
    ) -> Result<(), &'static str> {
        let link = Link::Follow(FollowTarget::Site {
            site: target.into(),
            site_scope: scope,
        });
        self.commit(|n| {
            n.links.insert(site.into(), link);
        })
    }
    pub(crate) fn fork(
        &mut self,
        site: &str,
        rev: String,
        name: String,
        mut program: Program,
        scope: SiteScope,
    ) -> Result<(), &'static str> {
        self.hydrate(&mut program);
        self.commit(|n| {
            n.builds.append(&mut program.builds);
            n.links.insert(
                site.into(),
                Link::Fork {
                    site_scope: scope,
                    origin_revision: rev,
                    origin_name: name,
                    program,
                },
            );
        })
    }
    pub(crate) fn site_scope(&self, site: &str) -> Option<SiteScope> {
        self.links.get(site).map(|l| l.scope(site))
    }
    pub(crate) fn fork_origin(&self, site: &str) -> Option<(&str, &str)> {
        match self.links.get(site)? {
            Link::Fork {
                origin_revision: r,
                origin_name: n,
                ..
            } => Some((r, n)),
            _ => None,
        }
    }
    pub(crate) fn affected_sites(&self, target_site: &str) -> Vec<String> {
        self.affected_sites_for_edit(target_site, true, None)
    }
    /// Compute affected sites for a local (`shared_update = false`) or shared
    /// (`shared_update = true`, optional `candidate`) edit; cycle-safe, excludes pins/forks.
    pub(crate) fn affected_sites_for_edit(
        &self,
        target_site: &str,
        shared_update: bool,
        candidate: Option<&Program>,
    ) -> Vec<String> {
        let mut seeds = BTreeSet::from([target_site.to_owned()]);
        let mut impacted: BTreeSet<String> = match (shared_update, candidate) {
            (false, _) => BTreeSet::new(),
            (true, Some(cand)) => cand
                .definitions
                .iter()
                .filter(|(k, d)| {
                    self.source.as_ref().and_then(|s| s.definitions.get(*k)) != Some(*d)
                })
                .map(|(k, _)| k.clone())
                .collect(),
            (true, None) => self
                .terminal_link(target_site)
                .ok()
                .and_then(Link::shared_def)
                .map(str::to_owned)
                .into_iter()
                .collect(),
        };
        if !impacted.is_empty() {
            let mut rev_deps = BTreeMap::<String, BTreeSet<String>>::new();
            for (name, def) in self
                .source
                .iter()
                .chain(candidate)
                .flat_map(|s| &s.definitions)
            {
                if let Ok(doc) = serde_json::to_value(def) {
                    let mut deps = BTreeSet::new();
                    collect_calls(&doc["body"], &mut deps);
                    for d in deps {
                        rev_deps.entry(d).or_default().insert(name.clone());
                    }
                }
            }
            bfs_closure(&rev_deps, &mut impacted);
            for (s, l) in &self.links {
                if l.shared_def().is_some_and(|n| impacted.contains(n)) {
                    seeds.insert(s.clone());
                }
            }
        }
        let mut followers = BTreeMap::<String, BTreeSet<String>>::new();
        for (s, l) in &self.links {
            if let Some(up) = l.upstream() {
                followers
                    .entry(up.to_owned())
                    .or_default()
                    .insert(s.clone());
            }
        }
        bfs_closure(&followers, &mut seeds);
        if !self.links.contains_key(target_site) {
            seeds.remove(target_site);
        }
        seeds.into_iter().collect()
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn prog(n: i64, run: &str) -> Program {
        let d = json!({"run":run,"definitions":{
            "loud":{"input":"record","output":"bool","body":{"gt":[{"field":"v"},{"value":n}]}},
            "selected":{"input":"list","output":"list","body":{"filter":{"call":"loud"}}},
            "population":{"input":"list","output":"int","body":{"pipe":[{"call":"selected"},"count"]}},
            "idle":{"input":"list","output":"int","body":"count"}
        },"examples":[{"run":"loud","input":{"v":10},"want":true}]});
        serde_json::from_value(d).unwrap()
    }

    #[test]
    fn follow_pin_fork_affected_sites_detach_and_cycles() {
        let dev = SiteScope::Device;
        let (a, b) = (
            SiteScope::Project("Alpha".into()),
            SiteScope::Project("Beta".into()),
        );
        let mut lib = Library::default();
        lib.bind("Monitor", prog(4, "loud"), false).unwrap();
        lib.bind("meter", prog(4, "population"), false).unwrap();
        lib.bind("Idle", prog(4, "idle"), false).unwrap();
        lib.follow_site("Quick", "Monitor", dev.clone()).unwrap();
        lib.follow_site("Sum", "Quick", a.clone()).unwrap();
        lib.follow_site("Dash", "meter", b.clone()).unwrap();
        lib.bind_scoped("Pin", prog(4, "population"), a.clone(), true)
            .unwrap();
        let rev = lib.resolve("Monitor").unwrap().revision().unwrap();
        lib.fork("Fork", rev.clone(), "loud".into(), prog(9, "loud"), b)
            .unwrap();
        lib.follow_site("ForkSub", "Fork", dev.clone()).unwrap();

        let all = ["Dash", "Monitor", "Quick", "Sum", "meter"];
        assert_eq!(lib.fork_origin("Fork"), Some((rev.as_str(), "loud")));
        assert_eq!(lib.site_scope("Sum"), Some(a));
        assert_eq!(lib.affected_sites("Monitor"), all);
        assert_eq!(lib.affected_sites("Quick"), all);
        assert_eq!(
            lib.affected_sites_for_edit("Quick", false, None),
            ["Quick", "Sum"]
        );
        let cand = prog(6, "loud");
        assert_eq!(lib.affected_sites_for_edit("Quick", true, Some(&cand)), all);
        assert_eq!(lib.affected_sites("Fork"), ["Fork", "ForkSub"]);

        lib.bind("Monitor", cand, false).unwrap();
        let rows = [5, 7].map(|v| Sample {
            class: false,
            witness: v.to_string(),
            value: json!({"v": v}),
        });
        let out = |s| project(&lib.resolve(s).unwrap(), &rows).unwrap();
        assert_eq!(out("Sum"), Output::Priority(vec![false, true]));
        assert_eq!(out("Dash"), Output::Report(json!(1)));
        assert_eq!(out("Pin"), Output::Report(json!(2)));
        assert_eq!(out("ForkSub"), Output::Priority(vec![false, false]));
        assert_eq!(
            lib.follow_site("Monitor", "Sum", dev),
            Err("Follower cycle")
        );

        lib.detach("Monitor");
        assert!(lib.validate(None).is_ok());
        assert_eq!(
            (lib.status("Quick"), lib.status("Sum")),
            ("Default", "Default")
        );

        let cyc_doc = json!({"source":null,"links":{"A":{"Follow":{"site":"B"}},"B":{"Follow":{"site":"A"}}}});
        let cyc: Library = serde_json::from_value(cyc_doc).unwrap();
        assert_eq!(cyc.validate(None), Err("Follower cycle"));
        assert!(cyc.resolve("A").is_none() && cyc.affected_sites("A") == ["A", "B"]);
    }

    #[test]
    fn legacy_serde_and_zero_grant_invariants() {
        let p = json!({"run":"next","definitions":{"next":{"input":"int","output":"bool","body":{"gt":["it",{"value":0}]}}},"examples":[{"run":"next","input":1,"want":true}]});
        let doc = json!({"source":p,"links":{"M":{"Follow":"next"},"Q":{"Pin":p},"command/next":{"Command":{"name":"next","project":"Alpha"}},"input/T":{"Pin":p}}});
        let legacy: Library = serde_json::from_value(doc).unwrap();
        assert!(legacy.validate(None).is_ok());
        assert_eq!(
            legacy.site_scope("command/next"),
            Some(SiteScope::Project("Alpha".into()))
        );
        assert_eq!(legacy.site_scope("input/T"), Some(SiteScope::ExplicitInput));
        assert_eq!(legacy.affected_sites("M"), ["M", "command/next"]);

        let rev = legacy.resolve("M").unwrap().revision().unwrap();
        let bads = [
            json!({"source":null,"links":{},"grant_ref":"g1"}),
            json!({"source":p,"links":{"M":{"Follow":{"site":"X","grant_token":"t"}}}}),
            json!({"source":p,"links":{"M":{"Pin":{"site_scope":"Device","program":p,"mount_path":"/mnt/a"}}}}),
            json!({"source":p,"links":{"M":{"Fork":{"site_scope":"Device","origin_revision":rev,"origin_name":"next","program":p,"grant_ref":"g"}}}}),
        ];
        assert!(
            bads.into_iter()
                .all(|b| serde_json::from_value::<Library>(b).is_err())
        );
        let (mut lib, vp, dev) = (
            legacy.clone(),
            legacy.resolve("M").unwrap(),
            SiteScope::Device,
        );
        for k in [
            "",
            "/Users/a",
            "/mnt/p",
            "~/r",
            "../x",
            "ro:/mnt/a",
            "Bearer t",
        ] {
            assert!(
                lib.bind_scoped("P", vp.clone(), SiteScope::Project(k.into()), true)
                    .is_err()
            );
            assert!(lib.command(vp.clone(), Some(k.into())).is_err());
        }
        assert!(
            lib.bind_scoped("/Users/a", vp.clone(), dev.clone(), true)
                .is_err()
        );
        assert!(
            lib.fork("F", "bad".into(), "next".into(), vp.clone(), dev.clone())
                .is_err()
        );
        assert!(lib.fork("F", rev, "/etc/passwd".into(), vp, dev).is_err());
        assert_eq!(lib, legacy);
    }
}
