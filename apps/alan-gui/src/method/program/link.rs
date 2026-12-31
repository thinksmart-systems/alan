//! Resolve a source against its own private names before joining documents.
//! Only the binding table changes. No source-text search and replace.
use super::{Body, Expr, Program, Result};
use std::collections::{BTreeMap, btree_map::Entry};

type Names = BTreeMap<String, String>;

fn rename(name: &mut String, names: &Names) -> Result<()> {
    *name = names.get(name).ok_or("missing_method")?.clone();
    Ok(())
}

impl Expr {
    fn rename(&mut self, names: &Names) -> Result<()> {
        match self {
            Self::Call(name) => rename(name, names)?,
            Self::All(items) | Self::Pipe(items) => {
                for item in items {
                    item.rename(names)?;
                }
            }
            Self::Eq(items) | Self::Gt(items) => {
                for item in items.iter_mut() {
                    item.rename(names)?;
                }
            }
            Self::Record(fields) => {
                for field in fields.values_mut() {
                    field.rename(names)?;
                }
            }
            Self::Map(e) | Self::Filter(e) | Self::Group(e) | Self::Sort(e) | Self::Not(e) => {
                e.rename(names)?
            }
            Self::It | Self::Count | Self::Field(_) | Self::Value(_) | Self::Rust(_) => {}
        }
        Ok(())
    }
}

impl Program {
    pub(crate) fn link(&mut self, modules: BTreeMap<String, Program>) -> Result<()> {
        for (alias, module) in modules {
            if alias.is_empty() || !module.definitions.contains_key(&module.run) {
                return Err("missing_method");
            }
            let names = module
                .definitions
                .keys()
                .map(|name| {
                    let target = if *name == module.run {
                        alias.clone()
                    } else {
                        format!("{alias}/{name}")
                    };
                    (name.clone(), target)
                })
                .collect::<Names>();
            for (name, mut def) in module.definitions {
                match &mut def.body {
                    Body::Script { imports, .. } => {
                        for target in imports.values_mut() {
                            rename(target, &names)?;
                        }
                    }
                    Body::Legacy(expr) => expr.rename(&names)?,
                    Body::Function { .. } => {}
                }
                let Entry::Vacant(entry) = self.definitions.entry(names[&name].clone()) else {
                    return Err("collision");
                };
                entry.insert(def);
            }
            for mut e in module.examples {
                rename(&mut e.run, &names)?;
                self.examples.push(e);
            }
        }
        Ok(())
    }
}
