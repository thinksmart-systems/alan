//! One-way source generation for simple old entries. Keep the original
//! evaluator for pinned copies and for expressions without a faithful recipe.
use super::*;

impl Program {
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

    pub(crate) fn as_javascript(&self) -> Option<Self> {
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
        let (javascript, input) = match expr {
            Expr::It => ("x => x".to_owned(), sample(def.input)),
            Expr::Count => ("xs => xs.length".to_owned(), json!([1, 2])),
            Expr::Field(key) => (
                format!(
                    "x => Object.hasOwn(x, {0}) ? x[{0}] : undefined",
                    json!(key)
                ),
                json!({(key):sample(def.output)}),
            ),
            Expr::Call(name) => {
                imports.insert("f".into(), name.clone());
                ("(x, call) => call('f', x)".to_owned(), sample(def.input))
            }
            Expr::Map(inner) | Expr::Filter(inner) => {
                let Expr::Call(name) = inner.as_ref() else {
                    return None;
                };
                imports.insert("f".into(), name.clone());
                let method = if matches!(expr, Expr::Map(_)) {
                    "map"
                } else {
                    "filter"
                };
                (
                    format!("(xs, call) => xs.{method}(x => call('f', x))"),
                    json!([]),
                )
            }
            _ => return None,
        };
        def.body = Body::Script {
            javascript,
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
