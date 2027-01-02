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
    fn upstream_site(&self) -> Option<&str> {
        match self {
            Self::Follow(FollowTarget::Site { site, .. }) => Some(site),
            _ => None,
        }
    }
    fn project(&self) -> Option<&str> {
        match self {
            Self::Command { project, .. } => project.as_deref(),
            Self::Pin(PinTarget::Scoped { site_scope: s, .. })
            | Self::Fork { site_scope: s, .. }
            | Self::Follow(
                FollowTarget::Definition { site_scope: s, .. }
                | FollowTarget::Site { site_scope: s, .. },
            ) => s.project(),
            _ => None,
        }
    }
    fn scope(&self, site: &str) -> SiteScope {
        match self {
            Self::Follow(
                FollowTarget::Definition { site_scope: s, .. }
                | FollowTarget::Site { site_scope: s, .. },
            )
            | Self::Pin(PinTarget::Scoped { site_scope: s, .. })
            | Self::Fork { site_scope: s, .. } => s.clone(),
            Self::Pin(PinTarget::Legacy(_)) if site.starts_with("input/") => {
                SiteScope::ExplicitInput
            }
            Self::Command {
                project: Some(p), ..
            } => SiteScope::Project(p.clone()),
            _ => SiteScope::Device,
        }
    }
}

fn validate_fork_origin(rev: &str, name: &str) -> Result<(), &'static str> {
    let hex = rev.strip_prefix("sha256:").unwrap_or(rev);
    if hex.len() != 64 || !hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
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
        for (k, child) in m {
            match (k.as_str(), child) {
                ("record", Value::Object(f)) => f.values().for_each(|e| collect_calls(e, out)),
                (_, Value::Array(xs)) => xs.iter().for_each(|e| collect_calls(e, out)),
                _ => collect_calls(child, out),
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
            l if l.upstream_site().is_some() => true,
            l => l.shared_def().is_some_and(|n| {
                self.source
                    .as_ref()
                    .is_some_and(|p| p.definitions.contains_key(n))
            }),
        });
        while {
            let before = self.links.len();
            let valid: BTreeSet<_> = self.links.keys().cloned().collect();
            self.links
                .retain(|_, l| l.upstream_site().is_none_or(|t| valid.contains(t)));
            self.links.len() != before
        } {}
    }
    fn resolve_terminal(&self, site: &str) -> Result<Program, &'static str> {
        let (mut visited, mut cur) = (BTreeSet::new(), site);
        let mut p = loop {
            if !visited.insert(cur) {
                return Err("Follower cycle");
            }
            let link = self.links.get(cur).ok_or("Broken follower chain")?;
            if let Some(next) = link.upstream_site() {
                cur = next;
            } else if let Some(prog) = link.standalone() {
                if !prog.definitions.contains_key(&prog.run) {
                    return Err("Missing method");
                }
                break prog.clone();
            } else {
                let name = link.shared_def().ok_or("Broken follower chain")?;
                let mut prog = self.source.clone().ok_or("Broken follower chain")?;
                if !prog.definitions.contains_key(name) {
                    return Err("Broken follower chain");
                }
                prog.run = name.to_owned();
                break prog;
            }
        };
        self.hydrate(&mut p);
        Ok(p)
    }
    pub fn resolve(&self, site: &str) -> Option<Program> {
        self.resolve_terminal(site).ok()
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
    pub(crate) fn validate(
        &self,
        check_programs: bool,
        seen: &mut BTreeSet<String>,
    ) -> Result<(), &'static str> {
        let mut check = |p: Program| -> Result<(), &'static str> {
            if check_programs && (!p.builds.is_empty() || seen.insert(p.revision()?)) {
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
            if let Some(target) = link.upstream_site() {
                validate_site_key(target)?;
            }
            if let Link::Fork {
                origin_revision,
                origin_name,
                ..
            } = link
            {
                validate_fork_origin(origin_revision, origin_name)?;
            }
            check(self.resolve_terminal(site)?)?;
        }
        Ok(())
    }
    fn commit(&mut self, mutate: impl FnOnce(&mut Self)) -> Result<(), &'static str> {
        let mut next = self.clone();
        mutate(&mut next);
        next.compact();
        next.validate(true, &mut BTreeSet::new())?;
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
            let proj = link.project();
            if let Some(p) = link.standalone() {
                site.strip_prefix("input/")
                    .map(|l| (site.as_str(), l, proj))
                    .or_else(|| {
                        site.strip_prefix("command/")
                            .map(|_| (site.as_str(), p.run.as_str(), proj))
                    })
            } else {
                site.strip_prefix("command/")
                    .map(|l| (site.as_str(), l, proj))
            }
        })
    }
    pub fn command(
        &mut self,
        mut p: Program,
        project: Option<String>,
    ) -> Result<String, &'static str> {
        let name = p.run.clone();
        let site = format!("command/{name}");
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
    pub fn sites(&self) -> impl Iterator<Item = &str> {
        self.links.keys().map(String::as_str)
    }
    pub(crate) fn follow_site(
        &mut self,
        site: &str,
        target: &str,
        site_scope: SiteScope,
    ) -> Result<(), &'static str> {
        self.commit(|next| {
            let link = Link::Follow(FollowTarget::Site {
                site: target.into(),
                site_scope,
            });
            next.links.insert(site.into(), link);
        })
    }
    pub(crate) fn fork(
        &mut self,
        site: &str,
        origin_revision: String,
        origin_name: String,
        mut program: Program,
        site_scope: SiteScope,
    ) -> Result<(), &'static str> {
        self.hydrate(&mut program);
        self.commit(|next| {
            next.builds.append(&mut program.builds);
            let link = Link::Fork {
                site_scope,
                origin_revision,
                origin_name,
                program,
            };
            next.links.insert(site.into(), link);
        })
    }
    pub(crate) fn site_scope(&self, site: &str) -> Option<SiteScope> {
        self.links.get(site).map(|l| l.scope(site))
    }
    pub(crate) fn fork_origin(&self, site: &str) -> Option<(&str, &str)> {
        match self.links.get(site)? {
            Link::Fork {
                origin_revision,
                origin_name,
                ..
            } => Some((origin_revision, origin_name)),
            _ => None,
        }
    }
    /// Deterministically compute directly and transitively affected sites
    /// (followers over shared definitions and site chains, excluding pins/forks, cycle-safe).
    pub(crate) fn affected_sites(&self, target_site: &str) -> Vec<String> {
        let mut affected = BTreeSet::new();
        let mut visited = BTreeSet::from([target_site]);
        let mut queue = VecDeque::from([target_site]);
        if self.links.contains_key(target_site) {
            affected.insert(target_site.to_owned());
        }
        if let Some(root_def) = self.links.get(target_site).and_then(Link::shared_def) {
            let mut reverse = BTreeMap::<String, BTreeSet<String>>::new();
            for (name, def) in self.source.iter().flat_map(|s| &s.definitions) {
                if let Some(body) = serde_json::to_value(def)
                    .ok()
                    .and_then(|mut d| d.get_mut("body").map(Value::take))
                {
                    let mut deps = BTreeSet::new();
                    collect_calls(&body, &mut deps);
                    for dep in deps {
                        reverse.entry(dep).or_default().insert(name.clone());
                    }
                }
            }
            let (mut impacted, mut defs) = (
                BTreeSet::from([root_def.to_owned()]),
                VecDeque::from([root_def.to_owned()]),
            );
            while let Some(def) = defs.pop_front() {
                for dep in reverse.get(&def).into_iter().flatten() {
                    if impacted.insert(dep.clone()) {
                        defs.push_back(dep.clone());
                    }
                }
            }
            for (site, link) in &self.links {
                if link.shared_def().is_some_and(|n| impacted.contains(n)) {
                    affected.insert(site.clone());
                    if visited.insert(site.as_str()) {
                        queue.push_back(site.as_str());
                    }
                }
            }
        }
        let mut followers = BTreeMap::<&str, Vec<&str>>::new();
        for (site, link) in &self.links {
            if let Some(up) = link.upstream_site() {
                followers.entry(up).or_default().push(site.as_str());
            }
        }
        while let Some(site) = queue.pop_front() {
            for &next in followers.get(site).into_iter().flatten() {
                if visited.insert(next) {
                    affected.insert(next.to_owned());
                    queue.push_back(next);
                }
            }
        }
        affected.into_iter().collect()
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
    fn follow_pin_fork_resolution_and_transitive_affected_sites() {
        let (dev, a, b) = (
            SiteScope::Device,
            SiteScope::Project("Alpha".into()),
            SiteScope::Project("Beta".into()),
        );
        let mut lib = Library::default();
        lib.bind("Monitor", prog(4, "loud"), false).unwrap();
        lib.bind("meter", prog(4, "population"), false).unwrap();
        lib.bind("Unrelated", prog(4, "idle"), false).unwrap();
        lib.follow_site("Quick Open", "Monitor", dev.clone())
            .unwrap();
        lib.follow_site("Summary", "Quick Open", a.clone()).unwrap();
        lib.follow_site("Dashboard", "meter", b.clone()).unwrap();
        lib.bind_scoped("Archive", prog(4, "population"), a.clone(), true)
            .unwrap();
        let rev = lib.resolve("Monitor").unwrap().revision().unwrap();
        lib.fork("Branch", rev.clone(), "loud".into(), prog(9, "loud"), b)
            .unwrap();
        lib.follow_site("BranchChild", "Branch", dev.clone())
            .unwrap();

        assert_eq!(
            (lib.status("Branch"), lib.fork_origin("Branch")),
            ("Forked", Some((rev.as_str(), "loud")))
        );
        assert_eq!(lib.site_scope("Summary"), Some(a));
        assert_eq!(
            lib.affected_sites("Monitor"),
            ["Dashboard", "Monitor", "Quick Open", "Summary", "meter"]
        );
        assert_eq!(lib.affected_sites("Branch"), ["Branch", "BranchChild"]);

        lib.bind("Monitor", prog(6, "loud"), false).unwrap();
        let rows = [5, 7].map(|v| Sample {
            class: false,
            witness: v.to_string(),
            value: json!({"v": v}),
        });
        let eval = |s| project(&lib.resolve(s).unwrap(), &rows).unwrap();
        assert_eq!(eval("Summary"), Output::Priority(vec![false, true]));
        assert_eq!(eval("Dashboard"), Output::Report(json!(1)));
        assert_eq!(eval("Archive"), Output::Report(json!(2)));
        assert_eq!(eval("BranchChild"), Output::Priority(vec![false, false]));

        let snap = lib.clone();
        assert_eq!(
            lib.follow_site("Monitor", "Summary", dev),
            Err("Follower cycle")
        );
        assert_eq!(lib, snap);
        let cyc: Library = serde_json::from_value(json!({"source":null,"links":{"A":{"Follow":{"site":"B"}},"B":{"Follow":{"site":"A"}}}})).unwrap();
        assert_eq!(
            cyc.validate(false, &mut BTreeSet::new()),
            Err("Follower cycle")
        );
        assert!(cyc.resolve("A").is_none());
        assert_eq!(cyc.affected_sites("A"), ["A", "B"]);
    }

    #[test]
    fn legacy_serde_and_zero_grant_invariants() {
        let p = json!({"run":"next","definitions":{"next":{"input":"int","output":"bool","body":{"gt":["it",{"value":0}]}}},"examples":[{"run":"next","input":1,"want":true}]});
        let legacy: Library = serde_json::from_value(json!({"source":p,"links":{
            "Monitor":{"Follow":"next"},"Quick Open":{"Pin":p},
            "command/next":{"Command":{"name":"next","project":"Alpha"}},"input/Triple":{"Pin":p}
        }}))
        .unwrap();
        assert!(legacy.validate(false, &mut BTreeSet::new()).is_ok());
        assert_eq!(
            legacy.site_scope("command/next"),
            Some(SiteScope::Project("Alpha".into()))
        );
        assert_eq!(
            legacy.site_scope("input/Triple"),
            Some(SiteScope::ExplicitInput)
        );
        assert_eq!(
            legacy.affected_sites("Monitor"),
            ["Monitor", "command/next"]
        );

        let rev = legacy.resolve("Monitor").unwrap().revision().unwrap();
        for bad in [
            json!({"source":null,"links":{},"grant_ref":"g1"}),
            json!({"source":p,"links":{"M":{"Follow":{"site":"X","grant_token":"t"}}}}),
            json!({"source":p,"links":{"M":{"Pin":{"site_scope":"Device","program":p,"mount_path":"/mnt/a"}}}}),
            json!({"source":p,"links":{"M":{"Fork":{"site_scope":"Device","origin_revision":rev,"origin_name":"next","program":p,"grant_ref":"g"}}}}),
        ] {
            assert!(serde_json::from_value::<Library>(bad).is_err());
        }
        let (mut lib, vp) = (legacy.clone(), legacy.resolve("Monitor").unwrap());
        for bad in [
            "",
            "/Users/a",
            "/mnt/p",
            "~/r",
            "../x",
            "ro:/mnt/a",
            "Bearer t",
        ] {
            assert!(
                lib.bind_scoped("P", vp.clone(), SiteScope::Project(bad.into()), true)
                    .is_err()
            );
            assert!(lib.command(vp.clone(), Some(bad.into())).is_err());
        }
        assert!(
            lib.bind_scoped("/Users/a", vp.clone(), SiteScope::Device, true)
                .is_err()
        );
        assert!(
            lib.fork(
                "F",
                "bad".into(),
                "next".into(),
                vp.clone(),
                SiteScope::Device
            )
            .is_err()
        );
        assert!(
            lib.fork("F", rev, "/etc/passwd".into(), vp, SiteScope::Device)
                .is_err()
        );
        assert_eq!(lib, legacy);
    }
}
