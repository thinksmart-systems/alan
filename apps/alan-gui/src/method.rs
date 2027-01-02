//! A consumer supplies eligible slots, equivalence classes and a typed key.
//! The plan contains only indices. No labels, access handles or callbacks.
pub(crate) mod program;
pub(crate) mod requests;
pub(crate) mod rust;
pub(crate) mod script;
pub(crate) mod typescript;
pub(crate) mod uses;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Explicit consumer scope for a bound method (logical identifiers only).
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) enum SiteScope {
    #[default]
    Device,
    Project(String),
    ExplicitInput,
}

impl SiteScope {
    pub(crate) fn validate(&self) -> Result<(), &'static str> {
        match self {
            Self::Project(k) => validate_project_key(k),
            _ => Ok(()),
        }
    }
    pub(crate) fn project(&self) -> Option<&str> {
        match self {
            Self::Project(k) => Some(k),
            _ => None,
        }
    }
}

pub(crate) fn is_path_or_uri(s: &str) -> bool {
    s.starts_with(['/', '~', '.']) || ["//", "..", "\\", "://"].iter().any(|p| s.contains(p))
}

fn validate_project_key(key: &str) -> Result<(), &'static str> {
    let b = key.as_bytes();
    let ok = !b.is_empty() && b.len() <= 128 && b[0].is_ascii_alphanumeric();
    (ok && b
        .iter()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')))
    .then_some(())
    .ok_or("Invalid project key")
}

pub(crate) fn validate_site_key(site: &str) -> Result<(), &'static str> {
    let ok = !site.is_empty() && site.len() <= 128 && site.trim() == site;
    (ok && !site.chars().any(char::is_control) && !is_path_or_uri(site))
        .then_some(())
        .ok_or("Invalid site key")
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) enum Binding<D> {
    #[default]
    Off,
    Follow,
    Pin(D),
    Fork {
        origin: D,
        current: D,
    },
}

impl<D: Copy> Binding<D> {
    pub fn resolve(self, source: D) -> Option<D> {
        match self {
            Self::Off => None,
            Self::Follow => Some(source),
            Self::Pin(d) | Self::Fork { current: d, .. } => Some(d),
        }
    }

    pub fn fork(self, source: D) -> Self {
        let origin = self.resolve(source).unwrap_or(source);
        Self::Fork {
            origin,
            current: origin,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Plan(Vec<(usize, usize)>);

impl Plan {
    // Input order is the final tie breaker. Missing keys reject the whole plan.
    pub fn build<I, G: Ord, K: Ord>(
        inputs: &[I],
        mut group: impl FnMut(&I) -> Option<G>,
        mut key: impl FnMut(&I) -> Option<K>,
    ) -> Option<Self> {
        let mut groups = BTreeMap::<G, Vec<_>>::new();
        for (slot, input) in inputs.iter().enumerate() {
            if let Some(group) = group(input) {
                groups.entry(group).or_default().push((slot, key(input)?));
            }
        }
        let mut moves = Vec::new();
        for mut rows in groups.into_values() {
            let slots = rows.iter().map(|r| r.0).collect::<Vec<_>>();
            rows.sort_by(|a, b| a.1.cmp(&b.1));
            for (to, (from, _)) in slots.into_iter().zip(rows) {
                if to != from {
                    moves.push((to, from));
                }
            }
        }
        Some(Self(moves))
    }

    pub fn apply<T: Clone>(&self, rows: &mut [T]) {
        let changed: Vec<_> = self
            .0
            .iter()
            .map(|&(to, from)| (to, rows[from].clone()))
            .collect();
        for (to, row) in changed {
            rows[to] = row;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arbitrary_keys_keep_fixed_slots_and_stable_ties_within_each_class() {
        let names = ["cc", "a", "fixed", "dd", "b", "aa", "c"];
        let mut ids = [0, 1, 2, 3, 4, 5, 6];
        Plan::build(&names, |s| (*s != "fixed").then_some(s.len()), |s| Some(*s))
            .unwrap()
            .apply(&mut ids);
        assert_eq!(ids, [5, 1, 2, 0, 4, 3, 6]);
    }
}

#[test]
fn compose_two_unrelated_keys_against_a_stable_reference_order() {
    for mask in 0..256u16 {
        let key = |i: &usize| (mask >> *i) & 1;
        let mut ids: Vec<_> = (0usize..8).collect();
        let mut expected = ids.clone();
        expected.sort_by_key(|i| (i % 3, key(i)));
        for sort in [false, true] {
            Plan::build(
                &ids,
                |_| Some(()),
                |i| Some(if sort { (i % 3) as u16 } else { key(i) }),
            )
            .unwrap()
            .apply(&mut ids);
        }
        assert_eq!(ids, expected);
        assert!(Plan::build(&ids, |_| Some(()), |i| (*i != 3).then_some(key(i))).is_none());
    }
}
