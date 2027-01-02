//! Upgrade only a complete historical book. Script source is never executed
//! as JavaScript. Verification runs the new compiler and the saved examples.
use super::*;
use serde_json::Value;

pub(super) fn load(path: &Path, original: &[u8]) -> Option<Rules> {
    // A duplicate pin, example field or definition could hide an incompatible
    // entry from a normal JSON map. Check before normalizing any object.
    let mut doc = serde_json::from_slice::<Unique>(original).ok()?.0;
    let mut old = false;
    let mut new = false;
    for key in ["library", "undo"] {
        let Some(lib) = doc.get_mut(key) else {
            continue;
        };
        if let Some(source) = lib.get_mut("source") {
            convert(source, &mut old, &mut new)?;
        }
        if let Some(links) = lib.get_mut("links").and_then(Value::as_object_mut) {
            for link in links.values_mut() {
                if let Some(pin) = link.get_mut("Pin") {
                    let target = if pin.get("program").is_some() {
                        pin.get_mut("program")?
                    } else {
                        pin
                    };
                    convert(target, &mut old, &mut new)?;
                } else if let Some(fork) = link.get_mut("Fork") {
                    convert(fork.get_mut("program")?, &mut old, &mut new)?;
                }
            }
        }
    }
    if !old {
        return validate(serde_json::from_value(doc).ok()?);
    }
    if new {
        return None;
    }
    let _lock = WriteLock::acquire(&path.with_extension("lock"))?;
    if bytes(path)? != original {
        return None;
    }
    let mut candidate = validate(serde_json::from_value(doc).ok()?)?;
    candidate.generation = candidate.generation.checked_add(1)?;
    let encoded = encode(&candidate)?;
    preserve(path, original)?;
    publish(path, &encoded, Some(original))?;
    Some(candidate)
}

fn convert(program: &mut Value, old: &mut bool, new: &mut bool) -> Option<()> {
    if program.is_null() {
        return Some(());
    }
    for def in program
        .get_mut("definitions")?
        .as_object_mut()?
        .values_mut()
    {
        let Some(body) = def.get_mut("body")?.as_object_mut() else {
            continue;
        };
        *new |= body.contains_key("typescript");
        if let Some(source) = body.remove("javascript") {
            *old = true;
            body.insert("typescript".into(), source);
        }
    }
    Some(())
}

fn preserve(path: &Path, original: &[u8]) -> Option<()> {
    let backup = path.with_extension("pre-typescript.json");
    let parent = path.parent()?;
    if !backup.try_exists().ok()? {
        let mut temp = tempfile::NamedTempFile::new_in(parent).ok()?;
        temp.write_all(original).ok()?;
        temp.as_file().sync_all().ok()?;
        temp.persist_noclobber(&backup).ok()?;
    }
    // Resume after saving a backup only if it is exactly this input.
    if bytes(&backup)? != original {
        return None;
    }
    File::open(parent).ok()?.sync_all().ok()
}

struct Unique(Value);

impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::{Error, MapAccess, SeqAccess, Visitor};
        struct Check;
        impl<'de> Visitor<'de> for Check {
            type Value = Unique;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a command book with unique JSON keys")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<Unique, A::Error> {
                let mut values = serde_json::Map::new();
                while let Some((key, value)) = m.next_entry::<String, Unique>()? {
                    if values.insert(key, value.0).is_some() {
                        return Err(A::Error::custom("duplicate key"));
                    }
                }
                Ok(Unique(values.into()))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<Unique, A::Error> {
                let mut values = Vec::new();
                while let Some(value) = a.next_element::<Unique>()? {
                    values.push(value.0);
                }
                Ok(Unique(Value::Array(values)))
            }
            fn visit_unit<E>(self) -> Result<Unique, E> {
                Ok(Unique(Value::Null))
            }
            fn visit_str<E>(self, v: &str) -> Result<Unique, E> {
                Ok(Unique(v.into()))
            }
            fn visit_bool<E>(self, v: bool) -> Result<Unique, E> {
                Ok(Unique(v.into()))
            }
            fn visit_u64<E>(self, v: u64) -> Result<Unique, E> {
                Ok(Unique(v.into()))
            }
            fn visit_f64<E>(self, v: f64) -> Result<Unique, E> {
                Ok(Unique(v.into()))
            }
            fn visit_i64<E>(self, v: i64) -> Result<Unique, E> {
                Ok(Unique(v.into()))
            }
        }
        d.deserialize_any(Check)
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn duplicate_check_preserves_json_before_command_type_checks() {
        let raw = r#"{"ratio":0.5,"series":[1.25,2]}"#;
        let parsed = serde_json::from_str::<Unique>(raw).unwrap().0;
        assert_eq!(parsed, json!({"ratio":0.5,"series":[1.25,2]}));
    }
    fn legacy() -> Value {
        let p = json!({
            "definitions":{"next":{"input":"int","output":"int","body":{"javascript":"x => x+1"}}},
            "examples":[{"run":"next","input":5,"want":6}],"run":"next"
        });
        let mut book = json!(Rules {
            generation: 8,
            ..Rules::default()
        });
        book["library"] = json!({"source":p,"links":{
            "private":{"Pin":p},"dynamic":{"Follow":"next"},
            "workspace":{"Command":{"name":"next","project":"project-2"}}}});
        book["undo"] = book["library"].clone();
        book
    }

    #[test]
    fn complete_switch_preserves_original_links_and_undo_and_is_repeatable() {
        let dir = tempfile::tempdir().unwrap();
        for interrupted in [false, true] {
            let path = dir.path().join(format!("{interrupted}.json"));
            let backup = path.with_extension("pre-typescript.json");
            let original = serde_json::to_vec_pretty(&legacy()).unwrap();
            fs::write(&path, &original).unwrap();
            if interrupted {
                fs::write(&backup, &original).unwrap();
            }
            let open = || Book::open(Some(path.clone()));
            let book = open();
            assert!(!book.unavailable);
            assert_eq!(book.rules.generation, 9);
            let mut expected = legacy();
            expected["generation"] = json!(9);
            let expected: Value = serde_json::from_str(
                &expected
                    .to_string()
                    .replace("\"javascript\":", "\"typescript\":"),
            )
            .unwrap();
            let published = fs::read(&path).unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&published).unwrap(),
                expected
            );
            assert_eq!(open(), book);
            assert_eq!(fs::read(&path).unwrap(), published);
            let undone = book.methods(None).unwrap();
            assert_eq!(undone.rules.generation, 10);
            assert!(book.write(Change::Save(true)).is_none());
            assert_eq!(open(), undone);
            assert_eq!(fs::read(backup).unwrap(), original);
        }
    }

    #[test]
    fn historical_failure_stops_everything() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("book.json");
        let backup = path.with_extension("pre-typescript.json");
        let verify = |original: &[u8]| {
            fs::write(&path, original).unwrap();
            let book = Book::open(Some(path.clone()));
            assert!(book.unavailable);
            assert!(book.write(Change::Save(true)).is_none());
            assert_eq!(fs::read(&path).unwrap(), original);
        };
        for (pointer, value) in [
            (
                "/undo/links/private/Pin/definitions/next/body/javascript",
                json!("x => false"),
            ),
            ("/library/links/private/Pin/examples/0/want", json!(7)),
            (
                "/undo/source/definitions/next/body/javascript",
                json!("x => {"),
            ),
            ("/library/links/dynamic/Follow", json!("gone")),
            ("/generation", json!(u64::MAX)),
        ] {
            let mut bad = legacy();
            *bad.pointer_mut(pointer).unwrap() = value;
            verify(&serde_json::to_vec(&bad).unwrap());
        }
        let mut future = legacy();
        future["undo"]["links"]["workspace"]["Command"]["unknown"] = json!(1);
        verify(&serde_json::to_vec(&future).unwrap());
        let mut bad_fork = legacy();
        bad_fork["library"]["links"]["f"] = json!({"Fork": {"site_scope": "Device", "origin_revision": "bad", "origin_name": "next"}});
        verify(&serde_json::to_vec(&bad_fork).unwrap());
        let mut grant_leak = legacy();
        grant_leak["library"]["links"]["g"] = json!({"Pin": {"site_scope": "Device", "program": legacy()["library"]["source"], "grant_ref": "g1"}});
        verify(&serde_json::to_vec(&grant_leak).unwrap());
        let mut mixed = legacy();
        mixed["undo"]["source"]["definitions"]["next"]["body"] = json!({"typescript":"x => x+1"});
        verify(&serde_json::to_vec(&mixed).unwrap());
        let raw = legacy().to_string();
        verify(
            raw.replacen("\"next\":", "\"next\":{},\"next\":", 1)
                .as_bytes(),
        );
        let lock = WriteLock::acquire(&path.with_extension("lock")).unwrap();
        verify(raw.as_bytes());
        drop(lock);
        assert!(!backup.exists());
        fs::write(&backup, "another book").unwrap();
        verify(raw.as_bytes());
        assert_eq!(fs::read(&backup).unwrap(), b"another book");
        assert!(publish(&path, b"never published", Some(b"stale")).is_none());
        assert_eq!(fs::read(&path).unwrap(), raw.as_bytes());
    }
}
