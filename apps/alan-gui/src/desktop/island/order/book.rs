//! Store rule parameters, binding choices and consented examples only.
//! The evaluator digest covers pinned and forked choices too.
use super::{ORDER_REVISION, Rule, method::Binding};
use crate::method::uses::Library;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Example {
    pub unknown: [bool; 2],
    pub reverse: bool,
}

impl Example {
    fn passes(self, personal: bool) -> bool {
        let [a, b] = self.unknown.map(|u| Rule::from_active(personal).key(u));
        (a > b) == self.reverse
    }
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Rules {
    evaluator: String,
    pub generation: u64,
    pub active: bool,
    pub prior: Option<bool>,
    pub saved: Option<bool>,
    #[serde(default)]
    pub quick: Binding<Rule>,
    #[serde(default)]
    pub previous_quick: Option<Binding<Rule>>,
    pub examples: Vec<Example>,
    #[serde(default)]
    pub library: Library,
    #[serde(default)]
    pub undo: Option<Library>,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            evaluator: ORDER_REVISION.clone(),
            generation: 0,
            active: false,
            prior: None,
            saved: None,
            quick: Binding::Off,
            previous_quick: None,
            examples: vec![],
            library: Library::default(),
            undo: None,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Change {
    Teach(Example),
    Forget,
    Save(bool),
    Use(bool),
    Undo,
    Bind(Binding<Rule>),
    UndoBinding,
}

impl Rules {
    pub fn failures(&self, personal: bool) -> usize {
        self.examples.iter().filter(|e| !e.passes(personal)).count()
    }
    fn change(&mut self, change: Change) -> Option<()> {
        match change {
            Change::Teach(e) => {
                self.examples.retain(|v| v.unknown != e.unknown);
                self.examples.push(e);
            }
            Change::Forget => {
                self.examples.pop()?;
            }
            Change::Save(v) => self.saved = Some(v),
            Change::Use(v)
                if self.saved == Some(v) && self.active != v && self.failures(v) == 0 =>
            {
                self.prior = Some(self.active);
                self.active = v;
            }
            Change::Bind(binding) if binding != self.quick => {
                self.previous_quick = Some(self.quick);
                self.quick = binding;
            }
            Change::UndoBinding => self.quick = self.previous_quick.take()?,
            Change::Undo => self.active = self.prior.take()?,
            _ => return None,
        }
        self.generation = self.generation.checked_add(1)?;
        Some(())
    }
}

#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Book {
    path: Option<PathBuf>,
    pub(super) rules: Rules,
    pub(super) unavailable: bool,
}

// Each revision has its own budget, including base64 images and pins.
// Leave independent space for the previous revision and fixed rule fields.
const REVISION_BYTES: usize = 1024 * 1024;
const BOOK_BYTES: usize = 2 * REVISION_BYTES + 4096;

pub(super) fn check_size(lib: &Library) -> Result<(), &'static str> {
    if serde_json::to_vec(lib)
        .map_err(|_| "Cannot encode methods")?
        .len()
        > REVISION_BYTES
    {
        return Err("Methods exceed 1 MiB. Remove pinned copies or use a smaller build.");
    }
    Ok(())
}

mod transition;

fn bytes(path: &Path) -> Option<Vec<u8>> {
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(BOOK_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() <= BOOK_BYTES).then_some(bytes)
}

fn read(path: &Path) -> Option<Rules> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(Rules::default()),
        _ => transition::load(path, &bytes(path)?),
    }
}

fn validate(rules: Rules) -> Option<Rules> {
    if rules.evaluator != *ORDER_REVISION || rules.examples.len() > 4 || rules.generation == 0 {
        return None;
    }
    // One open can resolve the same source through multiple bindings and undo.
    // A revision covers the entire program including its examples, but skips
    // admitted Rust images. Always check hydrated images independently.
    let mut seen = std::collections::BTreeSet::new();
    for lib in std::iter::once(&rules.library).chain(&rules.undo) {
        check_size(lib).ok()?;
        lib.validate(true, &mut seen).ok()?;
    }
    Some(rules)
}

fn encode(rules: &Rules) -> Option<Vec<u8>> {
    let bytes = serde_json::to_vec(rules).ok()?;
    (bytes.len() <= BOOK_BYTES).then_some(bytes)
}

fn publish(path: &Path, encoded: &[u8], expected: Option<&[u8]>) -> Option<()> {
    let mut temp = tempfile::NamedTempFile::new_in(path.parent()?).ok()?;
    temp.write_all(encoded).ok()?;
    temp.as_file().sync_all().ok()?;
    if let Some(original) = expected
        && bytes(path)? != original
    {
        return None;
    }
    temp.persist(path).ok()?;
    Some(())
}

struct WriteLock(File);

impl WriteLock {
    fn acquire(path: &Path) -> Option<Self> {
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)
            .ok()?;
        lock.try_lock().ok()?;
        Some(Self(lock))
    }
}

impl Drop for WriteLock {
    fn drop(&mut self) {
        // A concurrently forked compiler can still hold a duplicate until exec.
        // Closing just our descriptor would leave the next edit locked out.
        let _ = self.0.unlock();
    }
}

impl Book {
    pub(crate) fn load() -> Self {
        let path = if cfg!(test) {
            None
        } else {
            crate::prefs::prefs_path().map(|p| p.with_file_name("monitor-order.json"))
        };
        Self::open(path)
    }

    pub(crate) fn open(path: Option<PathBuf>) -> Self {
        let rules = path.as_deref().and_then(read);
        Self {
            path,
            unavailable: rules.is_none(),
            rules: rules.unwrap_or_default(),
        }
    }

    pub(super) fn write(&self, change: Change) -> Option<Self> {
        let mut next = self.clone();
        next.rules.change(change)?;
        self.replace(next)
    }

    pub(super) fn revoke(&self) -> Option<Self> {
        let mut next = self.clone();
        next.rules.library.revoke();
        next.rules.undo = None;
        next.rules.generation = next.rules.generation.checked_add(1)?;
        self.replace(next)
    }

    pub(super) fn methods(&self, library: Option<Library>) -> Option<Self> {
        let mut next = self.clone();
        let rules = &mut next.rules;
        rules.library = if let Some(lib) = library {
            rules.undo = Some(self.rules.library.clone());
            lib
        } else {
            rules.undo.take()?
        };
        rules
            .library
            .validate(true, &mut std::collections::BTreeSet::new())
            .ok()?;
        rules.generation = rules.generation.checked_add(1)?;
        self.replace(next)
    }

    #[allow(
        dead_code,
        reason = "Consumed by Phase 7 Slice 4 (P0.2b) live adoption wiring"
    )]
    pub(super) fn methods_at_generation(
        &self,
        expected_generation: u64,
        library: Option<Library>,
    ) -> Option<Self> {
        (self.rules.generation == expected_generation)
            .then(|| self.methods(library))
            .flatten()
    }

    fn replace(&self, next: Self) -> Option<Self> {
        check_size(&next.rules.library).ok()?;
        next.rules
            .library
            .validate(false, &mut std::collections::BTreeSet::new())
            .ok()?;
        let path = self.path.as_ref()?;
        fs::create_dir_all(path.parent()?).ok()?;
        let _lock = WriteLock::acquire(&path.with_extension("lock"))?;
        if self.unavailable {
            return None;
        }
        let current = read(path)?;
        if current.generation != self.rules.generation || current != self.rules {
            return None;
        }
        publish(path, &encode(&next.rules)?, None)?;
        Some(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn next_edit_does_not_wait_for_a_forked_child_to_exec() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("book.lock");
        let writer = WriteLock::acquire(&path).unwrap();
        let inherited = writer.0.try_clone().unwrap();
        assert!(WriteLock::acquire(&path).is_none());
        drop(writer);
        let _next = WriteLock::acquire(&path).unwrap();
        drop(inherited);
    }

    #[test]
    fn a_full_library_fails_before_replacing_the_previous_revision() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("book.json");
        let initial = Book::open(Some(path.clone()));
        let saved = initial.methods(Some(Library::default())).unwrap();
        let mut large = Library::default();
        let p: crate::method::program::Program = serde_json::from_value(serde_json::json!({
            "run":"label","definitions":{"label":{"input":"list","output":"text",
                "body":{"value":"A".repeat(30000)}}}
        }))
        .unwrap();
        for i in 0..36 {
            large.bind(&format!("pin-{i}"), p.clone(), true).unwrap();
        }
        assert!(check_size(&large).unwrap_err().contains("1 MiB"));
        assert!(saved.methods(Some(large)).is_none());
        assert_eq!(Book::open(Some(path)), saved);
    }

    #[test]
    fn examples_gate_activation_and_old_writers_cannot_replace_a_newer_binding() {
        let dir = std::env::temp_dir().join(format!("alan-order-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("test.json");
        let open = || Book::open(Some(path.clone()));
        let initial = open();
        let draft = initial.write(Change::Save(true)).unwrap();
        assert!(!open().rules.active);
        assert!(initial.write(Change::Use(true)).is_none());
        let lesson = |reverse| {
            Change::Teach(Example {
                unknown: [false, true],
                reverse,
            })
        };
        let blocked = draft.write(lesson(false)).unwrap();
        assert!(blocked.write(Change::Use(true)).is_none());
        let taught = blocked.write(lesson(true)).unwrap();
        assert_eq!(taught.rules.failures(false), 1);
        let active = taught.write(Change::Use(true)).unwrap();
        assert_eq!(active, open());
        assert!(open().rules.active);
        open().write(Change::Undo).unwrap();
        assert!(!open().rules.active);
        assert!(active.write(Change::Undo).is_none());
        let mut legacy = serde_json::to_value(&open().rules).unwrap();
        let fields = legacy.as_object_mut().unwrap();
        fields.remove("quick");
        fields.remove("previous_quick");
        fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        let original = open();
        assert!(!original.unavailable);
        assert_eq!(original.rules.quick, Binding::Off);
        let linked = original.write(Change::Bind(Binding::Follow)).unwrap();
        assert!(
            original
                .write(Change::Bind(Binding::Pin(Rule::Original)))
                .is_none()
        );
        assert_eq!(linked, open());
        legacy["quick"] = serde_json::json!({"Pin":"FutureRule"});
        fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        assert!(open().unavailable);
        assert!(linked.write(Change::UndoBinding).is_none());
        fs::write(&path, "future").unwrap();
        assert!(open().unavailable);
        assert!(open().write(Change::Save(false)).is_none());
        assert_eq!(fs::read_to_string(&path).unwrap(), "future");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn restart_preserves_follow_pin_fork_undo_enforces_cas_and_blocks_grants_or_broken_chains() {
        use crate::method::{SiteScope, program::Program};
        use serde_json::json;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("monitor-order.json");
        let open = || Book::open(Some(path.clone()));
        let (dev, alpha, beta) = (
            SiteScope::Device,
            SiteScope::Project("Alpha".into()),
            SiteScope::Project("Beta".into()),
        );
        let make = |n: i64| -> Program {
            let d = json!({"run":"check","definitions":{"check":{"input":"int","output":"bool","body":{"gt":["it",{"value":n}]}}},"examples":[{"run":"check","input":10,"want":true}]});
            serde_json::from_value(d).unwrap()
        };
        let ex = Example {
            unknown: [false, true],
            reverse: true,
        };
        let taught = open().write(Change::Teach(ex)).unwrap();
        let mut lib1 = Library::default();
        lib1.bind("Monitor", make(1), false).unwrap();
        lib1.follow_site("Quick Open", "Monitor", dev).unwrap();
        lib1.bind_scoped("Pinned", make(1), alpha, true).unwrap();
        lib1.pin_input("Manual", make(1)).unwrap();
        let rev = lib1.resolve("Monitor").unwrap().revision().unwrap();
        lib1.fork("Forked", rev.clone(), "check".into(), make(5), beta)
            .unwrap();

        let saved1 = taught.methods(Some(lib1.clone())).unwrap();
        let re = open();
        assert_eq!(re, saved1);
        assert_eq!(
            re.rules.library.fork_origin("Forked"),
            Some((rev.as_str(), "check"))
        );
        assert_eq!(
            re.rules.library.site_scope("input/Manual"),
            Some(SiteScope::ExplicitInput)
        );
        assert_eq!(
            re.rules.library.affected_sites("Monitor"),
            ["Monitor", "Quick Open"]
        );

        let mut lib2 = re.rules.library.clone();
        lib2.bind("Monitor", make(3), false).unwrap();
        let saved2 = re
            .methods_at_generation(re.rules.generation, Some(lib2))
            .unwrap();
        assert!(saved1.methods(Some(Library::default())).is_none());
        assert!(
            saved2
                .methods_at_generation(saved1.rules.generation, Some(Library::default()))
                .is_none()
        );
        assert_eq!(open(), saved2);

        let mut broken = saved2.rules.library.clone();
        broken.detach("Monitor");
        assert!(saved2.methods(Some(broken)).is_none());
        let bad_doc = json!({"source":null,"links":{"F":{"Fork":{"site_scope":{"Project":"/Users/x"},"origin_revision":"bad","origin_name":"check","program":make(1)}}}});
        let bad: Library = serde_json::from_value(bad_doc).unwrap();
        assert!(saved2.methods(Some(bad)).is_none());
        assert_eq!(open(), saved2);

        let raw = fs::read_to_string(&path).unwrap();
        for s in [
            "grant_ref",
            "grant_id",
            "grant_token",
            "mount_path",
            "canonical_root_path",
            "/Users/",
        ] {
            assert!(!raw.contains(s), "unexpected `{s}`");
        }
        let undone = saved2.methods(None).unwrap();
        assert_eq!(undone.rules.generation, saved2.rules.generation + 1);
        assert_eq!(undone.rules.library, lib1);
        assert_eq!(undone.rules.examples, taught.rules.examples);
        assert_eq!(open(), undone);

        let mut tampered: serde_json::Value = serde_json::from_str(&raw).unwrap();
        tampered["library"]["links"]["Bad"] = json!({"Follow":{"site":"Bad"}});
        let bytes = serde_json::to_vec(&tampered).unwrap();
        fs::write(&path, &bytes).unwrap();
        assert!(open().unavailable);
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
}
