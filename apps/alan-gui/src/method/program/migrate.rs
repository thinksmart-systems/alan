//! One-way source generation for simple old entries. Keep the original
//! evaluator for pinned copies and for expressions without a faithful recipe.
use super::*;

// Field lookup is defined only on records. Arrays expose `length` and strings
// expose properties in TypeScript, so check the record shape and own key.
const FIELD: &str = "const field = (v: any, k: string) => { if (v === null || typeof v !== \"object\" || Array.isArray(v) || !Object.hasOwn(v, k)) throw new TypeError(\"missing_field\"); return v[k]; };";

impl Program {
    // A projection is a field or a pipe of fields, e.g. x.a.b.
    fn path(expr: &Expr) -> Option<Vec<&str>> {
        match expr {
            Expr::Field(key) => Some(vec![key.as_str()]),
            Expr::Pipe(steps) if !steps.is_empty() => steps
                .iter()
                .map(|step| match step {
                    Expr::Field(key) => Some(key.as_str()),
                    _ => None,
                })
                .collect(),
            _ => None,
        }
    }

    fn read(keys: &[&str], var: &str) -> String {
        keys.iter().fold(var.to_owned(), |v, key| {
            format!("field({v}, {})", json!(key))
        })
    }

    fn nested(keys: &[&str], value: Value) -> Value {
        keys.iter().rev().fold(value, |v, key| json!({(*key): v}))
    }

    pub(crate) fn migrating_to(&self, next: &Self) -> bool {
        self.run == next.run
            && self.definitions.iter().any(|(name, old)| {
                matches!(old.body, Body::Legacy(_))
                    && old.body.source().is_none()
                    && next
                        .definitions
                        .get(name)
                        .is_some_and(|d| !matches!(d.body, Body::Legacy(_)))
            })
    }

    pub(crate) fn as_typescript(&self) -> Option<Self> {
        let mut p = self.clone();
        let def = p.definitions.get_mut(&p.run)?;
        let Body::Legacy(expr) = &def.body else {
            return None;
        };
        let sample = |kind| match kind {
            Kind::Int => json!(1),
            Kind::Bool => json!(true),
            Kind::List => json!([]),
            Kind::Record => json!({}),
            Kind::Text => json!("sample"),
        };
        let mut imports = BTreeMap::new();
        let (typescript, input) = match expr {
            Expr::It => ("x => x".to_owned(), sample(def.input)),
            Expr::Count => ("xs => xs.length".to_owned(), json!([1, 2])),
            Expr::Field(key) => (
                format!("x => {{ {FIELD} return field(x, {}); }}", json!(key)),
                json!({(key):sample(def.output)}),
            ),
            Expr::Call(name) => {
                imports.insert("f".into(), name.clone());
                ("(x, call) => call('f', x)".to_owned(), sample(def.input))
            }
            Expr::Map(inner) | Expr::Filter(inner) => {
                let method = if matches!(expr, Expr::Map(_)) {
                    "map"
                } else {
                    "filter"
                };
                if let Expr::Call(name) = inner.as_ref() {
                    imports.insert("f".into(), name.clone());
                    (
                        format!("(xs, call) => xs.{method}(x => call('f', x))"),
                        json!([]),
                    )
                } else {
                    let keys = Self::path(inner)?;
                    let read = Self::read(&keys, "x");
                    let typescript = if matches!(expr, Expr::Filter(_)) {
                        format!(
                            "xs => {{ {FIELD} return xs.filter(x => {{ const v = {read}; if (typeof v !== \"boolean\") throw new TypeError(\"type\"); return v; }}); }}"
                        )
                    } else {
                        format!("xs => {{ {FIELD} return xs.map(x => {read}); }}")
                    };
                    (
                        typescript,
                        json!([
                            Self::nested(&keys, json!(true)),
                            Self::nested(&keys, json!(false))
                        ]),
                    )
                }
            }
            Expr::Pipe(_) => {
                let keys = Self::path(expr)?;
                (
                    format!("x => {{ {FIELD} return {}; }}", Self::read(&keys, "x")),
                    Self::nested(&keys, sample(def.output)),
                )
            }
            _ => return None,
        };
        def.body = Body::Script {
            typescript,
            imports,
        };
        if !p.examples.iter().any(|e| e.run == p.run) {
            // Never copy private work into saved examples.
            p.examples.push(Example {
                run: p.run.clone(),
                want: self.evaluate(&input, &mut Budget::new()).ok()?,
                input,
            });
        }
        Some(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn legacy(body: Value, input: Kind, output: Kind) -> Program {
        serde_json::from_value(json!({
            "run": "selected",
            "definitions": {"selected": {"input": input, "output": output, "body": body}}
        }))
        .unwrap()
    }

    fn script(p: &Program) -> &str {
        let Body::Script { typescript, .. } = &p.definitions["selected"].body else {
            panic!("expected a script body");
        };
        typescript
    }

    #[test]
    fn field_migration_checks_records_and_keeps_a_synthetic_example() {
        let old = legacy(json!({"field": "unknown"}), Kind::Record, Kind::Bool);
        let new = old.as_typescript().unwrap();
        let ts = script(&new);
        assert!(ts.contains("Array.isArray"));
        assert!(ts.contains("Object.hasOwn"));
        assert_eq!(
            json!(new)["examples"],
            json!([{"run": "selected", "input": {"unknown": true}, "want": true}])
        );
        // Legacy lookup is defined only on records and fails closed elsewhere.
        let mut budget = Budget::new();
        assert_eq!(
            old.evaluate(&json!({"unknown": true}), &mut budget)
                .unwrap(),
            json!(true)
        );
        let proto = legacy(json!({"field": "__proto__"}), Kind::Record, Kind::Bool);
        assert_eq!(
            proto
                .evaluate(&json!({"__proto__": true}), &mut budget)
                .unwrap(),
            json!(true)
        );
        assert!(proto.evaluate(&json!({}), &mut budget).is_err());
        assert!(
            old.evaluate(&json!({"__proto__": true}), &mut budget)
                .is_err()
        );
        for input in [json!([1, 2]), json!("abc"), json!({}), json!(null)] {
            assert!(old.evaluate(&input, &mut budget).is_err(), "{input}");
        }
    }

    #[test]
    fn list_projections_migrate_fields_and_nested_pipes() {
        let filter = legacy(
            json!({"filter": {"field": "unknown"}}),
            Kind::List,
            Kind::List,
        );
        let new = filter.as_typescript().unwrap();
        assert_eq!(
            json!(new)["examples"],
            json!([{
                "run": "selected",
                "input": [{"unknown": true}, {"unknown": false}],
                "want": [{"unknown": true}]
            }])
        );

        let map = legacy(json!({"map": {"field": "unknown"}}), Kind::List, Kind::List);
        let new = map.as_typescript().unwrap();
        assert_eq!(json!(new)["examples"][0]["want"], json!([true, false]));

        let nested = json!({"pipe": [{"field": "a"}, {"field": "b"}]});
        let filter = legacy(json!({"filter": nested}), Kind::List, Kind::List);
        let new = filter.as_typescript().unwrap();
        assert!(script(&new).contains("field(field(x, \"a\"), \"b\")"));
        assert_eq!(
            json!(new)["examples"],
            json!([{
                "run": "selected",
                "input": [{"a": {"b": true}}, {"a": {"b": false}}],
                "want": [{"a": {"b": true}}]
            }])
        );

        let top = legacy(nested, Kind::Record, Kind::Bool);
        let new = top.as_typescript().unwrap();
        assert_eq!(
            json!(new)["examples"],
            json!([{"run": "selected", "input": {"a": {"b": true}}, "want": true}])
        );
    }

    #[test]
    fn unsupported_expressions_fail_closed() {
        for (body, input, output) in [
            (
                json!({"record": {"a": {"field": "x"}}}),
                Kind::Record,
                Kind::Record,
            ),
            (
                json!({"eq": [{"field": "x"}, {"value": true}]}),
                Kind::Record,
                Kind::Bool,
            ),
            (
                json!({"gt": [{"field": "x"}, {"value": 0}]}),
                Kind::Record,
                Kind::Bool,
            ),
            (json!({"not": {"field": "x"}}), Kind::Record, Kind::Bool),
            (json!({"all": [{"field": "x"}]}), Kind::Record, Kind::Bool),
            (json!({"group": {"field": "x"}}), Kind::List, Kind::List),
            (json!({"sort": {"field": "x"}}), Kind::List, Kind::List),
            (json!({"map": "it"}), Kind::List, Kind::List),
            (
                json!({"filter": {"not": {"field": "x"}}}),
                Kind::List,
                Kind::List,
            ),
            (
                json!({"pipe": [{"field": "x"}, {"call": "other"}]}),
                Kind::Record,
                Kind::Bool,
            ),
        ] {
            assert!(legacy(body, input, output).as_typescript().is_none());
        }
    }
}
