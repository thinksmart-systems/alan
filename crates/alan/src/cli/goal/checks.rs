use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Check {
    ObjectKeys {
        pointer: String,
        required: Vec<String>,
        allowed: Vec<String>,
    },
    JsonEquals {
        pointer: String,
        value: Value,
    },
}

pub(super) fn validate(checks: &[Check]) -> Result<()> {
    ensure!(
        !checks.is_empty() && checks.len() <= 32,
        "check count must be 1..=32"
    );
    for c in checks {
        let p = match c {
            Check::ObjectKeys { pointer, .. } | Check::JsonEquals { pointer, .. } => pointer,
        };
        let ok = p.is_empty()
            || (p.starts_with('/')
                && p.split('/').skip(1).all(|t| {
                    let mut it = t.chars();
                    while let Some(ch) = it.next() {
                        if ch == '~' && !matches!(it.next(), Some('0') | Some('1')) {
                            return false;
                        }
                    }
                    true
                }));
        ensure!(ok, "invalid JSON pointer");
        if let Check::ObjectKeys {
            required, allowed, ..
        } = c
        {
            ensure!(
                required.iter().all(|k| allowed.contains(k)),
                "required must be subset of allowed"
            );
        }
    }
    Ok(())
}

pub(super) fn compare(checks: &[Check], document: &Value) -> Vec<String> {
    let mut failures = Vec::new();
    for (i, rule) in checks.iter().enumerate() {
        let (ok, reason) = match rule {
            Check::ObjectKeys {
                pointer,
                required,
                allowed,
            } => (
                document
                    .pointer(pointer)
                    .and_then(Value::as_object)
                    .is_some_and(|m| {
                        required.iter().all(|key| m.contains_key(key))
                            && m.keys().all(|key| allowed.contains(key))
                    }),
                "object_keys",
            ),
            Check::JsonEquals { pointer, value } => {
                (document.pointer(pointer) == Some(value), "json_equals")
            }
        };
        if !ok {
            failures.push(format!("{i}:{reason}"));
        }
    }
    failures
}

// serde_json::Value alone silently keeps the last duplicate key. Do not
// certify an artifact whose meaning depends on the consumer's parser.
pub(super) fn parse(bytes: &[u8]) -> serde_json::Result<Value> {
    use serde::de::{Error, MapAccess, SeqAccess, Visitor};
    struct Unique(Value);
    struct Document;
    impl<'de> Deserialize<'de> for Unique {
        fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
            d.deserialize_any(Document)
        }
    }
    impl<'de> Visitor<'de> for Document {
        type Value = Unique;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("JSON without duplicate keys")
        }
        fn visit_unit<E: Error>(self) -> Result<Unique, E> {
            Ok(Unique(Value::Null))
        }
        fn visit_bool<E: Error>(self, v: bool) -> Result<Unique, E> {
            Ok(Unique(v.into()))
        }
        fn visit_i64<E: Error>(self, v: i64) -> Result<Unique, E> {
            Ok(Unique(v.into()))
        }
        fn visit_u64<E: Error>(self, v: u64) -> Result<Unique, E> {
            Ok(Unique(v.into()))
        }
        fn visit_f64<E: Error>(self, v: f64) -> Result<Unique, E> {
            Ok(Unique(v.into()))
        }
        fn visit_str<E: Error>(self, v: &str) -> Result<Unique, E> {
            Ok(Unique(v.into()))
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Unique, A::Error> {
            let mut values = Vec::new();
            while let Some(Unique(item)) = seq.next_element()? {
                values.push(item);
            }
            Ok(Unique(Value::Array(values)))
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Unique, A::Error> {
            let mut values = serde_json::Map::new();
            while let Some(key) = map.next_key::<String>()? {
                if values.contains_key(&key) {
                    return Err(A::Error::custom("duplicate key"));
                }
                values.insert(key, map.next_value::<Unique>()?.0);
            }
            Ok(Unique(Value::Object(values)))
        }
    }
    Ok(serde_json::from_slice::<Unique>(bytes)?.0)
}

pub(super) fn violations(checks: &[Check], bytes: &[u8]) -> Vec<String> {
    match parse(bytes) {
        Ok(document) => compare(checks, &document),
        Err(_) => vec!["invalid_json".to_owned()],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn location_type_and_duplicate_keys_matter() {
        let rules = [
            Check::ObjectKeys {
                pointer: String::new(),
                required: vec!["data".into()],
                allowed: vec!["data".into()],
            },
            Check::JsonEquals {
                pointer: "/data/a~1b/~0".into(),
                value: json!(1),
            },
        ];
        assert!(validate(&rules).is_ok());
        assert!(violations(&rules, br#"{"data":{"a/b":{"~":1}}}"#).is_empty());
        for wrong in [
            r#"{"data":{},"a/b":{"~":1}}"#,
            r#"{"data":{"a/b":{"~":true}}}"#,
            r#"{"data":{"a/b":{"~":0,"~":1}}}"#,
            r#"{"data":{"a/b":{"~":1}},"secret":"private"}"#,
        ] {
            let failures = violations(&rules, wrong.as_bytes());
            assert!(!failures.is_empty());
            assert!(!failures.join("").contains("private"));
        }
        assert!(parse(br#"[{"a":1,"\u0061":2}]"#).is_err());
    }
    #[test]
    fn invalid_requirements_are_rejected() {
        assert!(
            validate(&[Check::ObjectKeys {
                pointer: "a".to_string(),
                required: vec![],
                allowed: vec![],
            }])
            .is_err()
        );

        assert!(
            validate(&[Check::ObjectKeys {
                pointer: "/~".to_string(),
                required: vec![],
                allowed: vec![],
            }])
            .is_err()
        );

        assert!(
            validate(&[Check::ObjectKeys {
                pointer: "/~2".to_string(),
                required: vec![],
                allowed: vec![],
            }])
            .is_err()
        );

        assert!(
            validate(&[Check::ObjectKeys {
                pointer: String::new(),
                required: vec!["required".to_string()],
                allowed: vec!["allowed".to_string()],
            }])
            .is_err()
        );

        assert!(
            validate(&[Check::ObjectKeys {
                pointer: String::new(),
                required: vec![],
                allowed: vec![],
            }])
            .is_ok()
        );
    }
}
