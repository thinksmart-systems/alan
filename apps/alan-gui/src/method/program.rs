//! Portable pure methods. No ambient catalog, service handles or evaluator callbacks.
mod link;
mod migrate;
use super::{rust, script::Worker};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

pub const LIMIT: usize = 32768;
// Desktop lists are bounded to 128 rows. Allow nested helper calls per row
// while still bounding total work and wall time for an interactive user.
const ROWS: usize = 128;
const CALLS: usize = ROWS * 4;
const DEADLINE: Duration = Duration::from_secs(3);
type Result<T> = std::result::Result<T, &'static str>;
type Checked<T> = std::result::Result<T, Failure>;

// Names, positions and kinds only. Never inputs, expected values, source or compiler text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Failure {
    pub code: &'static str,
    pub failure: &'static str,
    pub definition: Option<String>,
    /// Zero-based index into the program's examples.
    pub example: Option<usize>,
    pub case: Option<u16>,
    pub mismatch: Option<(&'static str, Kind, Kind)>,
    pub position: Option<(u32, u32)>,
}

impl Failure {
    pub(crate) fn new(code: &'static str, failure: &'static str) -> Self {
        Self {
            code,
            failure,
            definition: None,
            example: None,
            case: None,
            mismatch: None,
            position: None,
        }
    }
    fn at(mut self, name: &str) -> Self {
        if self.definition.is_none() {
            self.definition = Some(name.to_owned());
        }
        self
    }
    fn in_example(mut self, index: usize) -> Self {
        self.example = Some(index);
        self
    }
    pub(crate) fn in_case(mut self, index: usize) -> Self {
        self.case = u16::try_from(index).ok();
        self
    }
}

fn fail(code: &'static str) -> Failure {
    Failure::new(
        code,
        match code {
            "type" => "type",
            "limit" => "budget",
            "example" => "example",
            "cycle" | "missing_method" | "collision" => "graph",
            _ => "definition",
        },
    )
}

#[derive(Default)]
pub(crate) struct BuildFailure {
    /// Sanitized, host-path-free compiler diagnostic.
    pub message: String,
    pub definition: Option<String>,
    pub rustc_code: Option<String>,
    pub position: Option<(u32, u32)>,
    pub entry_mismatch: bool,
    pub typed: bool,
    /// Whether `message` is safe to echo in a structured reply.
    pub safe: bool,
}

impl BuildFailure {
    fn from_compile(message: String, definition: Option<String>, typed: bool) -> Self {
        let first = message.split("; ").next().unwrap_or(&message);
        let rustc_code = first
            .strip_prefix("error[")
            .and_then(|r| r.split_once(']'))
            .map(|(c, _)| c.to_owned())
            .filter(|c| !c.is_empty() && c.bytes().all(|b| b.is_ascii_alphanumeric()));
        let position = first.split_once(" at line ").and_then(|(_, r)| {
            let (l, rest) = r.split_once(", column ")?;
            Some((l.parse().ok()?, rest.split_once(':')?.0.parse().ok()?))
        });
        let entry_mismatch = first.contains("missing entry function `fn apply`")
            || first.contains("`fn apply` signature mismatch");
        Self {
            message,
            definition,
            rustc_code,
            position,
            entry_mismatch,
            typed,
            safe: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Bool,
    Int,
    Text,
    Record,
    List,
}

impl Kind {
    fn require(self, value: &Value, name: &str, boundary: &'static str) -> Checked<()> {
        let received = Self::of(value).map_err(|c| fail(c).at(name))?;
        if received == self {
            return Ok(());
        }
        let mut failure = fail("type").at(name);
        failure.mismatch = Some((boundary, self, received));
        Err(failure)
    }

    fn of(value: &Value) -> Result<Self> {
        match value {
            Value::Bool(_) => Ok(Self::Bool),
            Value::Number(n) if n.is_i64() => Ok(Self::Int),
            Value::String(_) => Ok(Self::Text),
            Value::Object(_) => Ok(Self::Record),
            Value::Array(_) => Ok(Self::List),
            _ => Err("type"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Definition {
    pub input: Kind,
    pub output: Kind,
    body: Body,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Body {
    Script {
        typescript: String,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        imports: BTreeMap<String, String>,
    },
    Function {
        rust_fn: String,
    },
    Legacy(Expr),
}

impl Body {
    fn references<'a>(&'a self, out: &mut BTreeSet<&'a str>) -> Result<()> {
        match self {
            Self::Legacy(expr) => expr.references(out),
            Self::Function { .. } => Err("rust_definition"),
            Self::Script { imports, .. } => {
                out.extend(imports.values().map(String::as_str));
                Ok(())
            }
        }
    }
    fn source(&self) -> Option<rust::Source<'_>> {
        match self {
            Self::Function { rust_fn } => Some(rust::Source {
                code: rust_fn,
                typed: true,
            }),
            Self::Legacy(Expr::Rust(code)) => Some(rust::Source { code, typed: false }),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Expr {
    Rust(String),
    It,
    Count,
    Field(String),
    Value(Value),
    Call(String),
    Pipe(Vec<Expr>),
    Record(BTreeMap<String, Expr>),
    Eq(Box<[Expr; 2]>),
    Gt(Box<[Expr; 2]>),
    Not(Box<Expr>),
    All(Vec<Expr>),
    Filter(Box<Expr>),
    Map(Box<Expr>),
    Group(Box<Expr>),
    Sort(Box<Expr>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Example {
    run: String,
    input: Value,
    want: Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Program {
    #[serde(skip)]
    pub(crate) builds: rust::Builds,
    pub definitions: BTreeMap<String, Definition>,
    #[serde(default)]
    examples: Vec<Example>,
    pub run: String,
}

fn digest(v: impl Serialize) -> Result<String> {
    let bytes = serde_json::to_vec(&v).map_err(|_| "format")?;
    if bytes.len() > LIMIT {
        return Err("limit");
    }
    Ok(sha256(&bytes))
}

pub(super) fn sha256(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

impl Expr {
    fn references<'a>(&'a self, out: &mut BTreeSet<&'a str>) -> Result<()> {
        use Expr::*;
        match self {
            Call(name) => {
                out.insert(name);
            }
            Pipe(list) | All(list) => {
                if list.is_empty() {
                    return Err("format");
                }
                for e in list {
                    e.references(out)?;
                }
            }
            Eq(pair) | Gt(pair) => {
                for e in pair.iter() {
                    e.references(out)?;
                }
            }
            Not(e) | Filter(e) | Map(e) | Group(e) | Sort(e) => e.references(out)?,
            Record(fields) => {
                for e in fields.values() {
                    e.references(out)?;
                }
            }
            Value(v) => {
                measure(v, 0)?;
            }
            Rust(_) => return Err("rust_definition"),
            Field(_) | It | Count => {}
        }
        Ok(())
    }
}

// Resolve every edge, including calls hidden behind empty collections. Revisions
// include the language version and the entire dependency closure, independent of input.
impl Program {
    // Check what follows from the declarations even on empty inputs.
    // Field types and heterogeneous elements are checked at the point of use.
    fn infer(&self, expr: &Expr, input: Option<Kind>) -> Result<Option<Kind>> {
        use Kind::*;
        let require = |got: Option<Kind>, want| {
            if got.is_some_and(|k| k != want) {
                Err("type")
            } else {
                Ok(())
            }
        };
        let infer = |e: &Expr| self.infer(e, input);
        Ok(Some(match expr {
            Expr::Rust(_) => return Err("rust_definition"),
            Expr::It => return Ok(input),
            Expr::Value(v) => Kind::of(v)?,
            Expr::Count => {
                require(input, List)?;
                Int
            }
            Expr::Field(_) => {
                require(input, Record)?;
                return Ok(None);
            }
            Expr::Call(name) => {
                let def = self.definitions.get(name).ok_or("missing_method")?;
                require(input, def.input)?;
                def.output
            }
            Expr::Not(e) => {
                require(infer(e)?, Bool)?;
                Bool
            }
            Expr::All(es) => {
                for e in es {
                    require(infer(e)?, Bool)?;
                }
                Bool
            }
            Expr::Pipe(es) => return es.iter().try_fold(input, |ty, e| self.infer(e, ty)),
            Expr::Record(map) => {
                for e in map.values() {
                    infer(e)?;
                }
                Record
            }
            Expr::Eq(pair) | Expr::Gt(pair) => {
                let a = infer(&pair[0])?;
                let b = infer(&pair[1])?;
                if let Some(k) = a {
                    require(b, k)?;
                }
                if matches!(expr, Expr::Gt(_)) && matches!(a.or(b), Some(List | Record)) {
                    return Err("type");
                }
                Bool
            }
            Expr::Filter(e) | Expr::Map(e) | Expr::Sort(e) | Expr::Group(e) => {
                require(input, List)?;
                let ty = self.infer(e, None)?;
                if matches!(expr, Expr::Filter(_)) {
                    require(ty, Bool)?;
                }
                if matches!(expr, Expr::Sort(_) | Expr::Group(_))
                    && matches!(ty, Some(List | Record))
                {
                    return Err("type");
                }
                List
            }
        }))
    }

    fn resolve(
        &self,
        name: &str,
        path: &mut Vec<String>,
        catalog: &mut BTreeMap<String, Value>,
    ) -> Checked<()> {
        if catalog.contains_key(name) {
            return Ok(());
        }
        if path.iter().any(|n| n == name) {
            return Err(fail("cycle").at(name));
        }
        if path.len() >= 32 {
            return Err(Failure::new("limit", "graph").at(name));
        }
        let def = self
            .definitions
            .get(name)
            .ok_or_else(|| fail("missing_method").at(name))?;
        if name.is_empty() || name.len() > 64 || name.chars().any(char::is_control) {
            return Err(fail("format").at(name));
        }
        let mut deps = BTreeSet::new();
        let build = if let Some(source) = def.body.source() {
            if !self.examples.iter().any(|e| e.run == name) {
                return Err(fail("rust_example").at(name));
            }
            Some(
                self.builds
                    .get(&source.id())
                    .ok_or_else(|| fail("unbuilt").at(name))?
                    .receipt(),
            )
        } else {
            if let Body::Script { .. } = &def.body
                && !self.examples.iter().any(|e| e.run == name)
            {
                return Err(fail("ts_example").at(name));
            }
            if let Body::Legacy(expr) = &def.body
                && self
                    .infer(expr, Some(def.input))
                    .map_err(|c| fail(c).at(name))?
                    .is_some_and(|ty| ty != def.output)
            {
                return Err(fail("type").at(name));
            }
            def.body
                .references(&mut deps)
                .map_err(|c| fail(c).at(name))?;
            None
        };
        path.push(name.into());
        let mut hashes = BTreeMap::new();
        for dep in deps {
            self.resolve(dep, path, catalog)?;
            hashes.insert(dep, catalog[dep]["revision"].clone());
        }
        let revision = if let Some(b) = &build {
            digest((
                def.body
                    .source()
                    .ok_or_else(|| fail("format").at(name))?
                    .abi(),
                name,
                def,
                &hashes,
                b,
            ))
            .map_err(|c| fail(c).at(name))?
        } else {
            let version = if matches!(def.body, Body::Script { .. }) {
                "codemode-typescript/1"
            } else {
                "alan-method/1"
            };
            digest((version, name, def, &hashes)).map_err(|c| fail(c).at(name))?
        };
        catalog.insert(
            name.into(),
            json!({"input":def.input,"output":def.output,
            "revision":revision,"calls":hashes.keys().collect::<Vec<_>>()}),
        );
        if let Some(b) = build {
            catalog
                .get_mut(name)
                .ok_or_else(|| fail("missing_method").at(name))?["build"] = b;
        }
        path.pop();
        Ok(())
    }

    // Pasting a new entry can refer to existing methods by name. Keep the
    // rest of the library and its regression examples, then check the union.
    pub(super) fn extend_from(&mut self, base: &Self) {
        for (name, def) in &base.definitions {
            self.definitions
                .entry(name.clone())
                .or_insert_with(|| def.clone());
        }
        for e in &base.examples {
            if !self.examples.contains(e) {
                self.examples.push(e.clone());
            }
        }
    }

    // Resolve only explicitly imported definitions. A local name always
    // wins over a shipped one, and importing never binds a desktop site.
    pub(crate) fn import_default(&mut self, default: &Self) {
        if !self.definitions.contains_key(&default.run)
            && self.definitions.values().any(|d| {
                matches!(&d.body,
                Body::Script{imports,..} if imports.values().any(|name|name==&default.run))
            })
        {
            self.extend_from(default);
        }
    }

    // Drop the reverse dependency closure, including examples. Keep every
    // unrelated definition, even in a pinned copy.
    pub(super) fn remove_rust(&mut self) -> bool {
        loop {
            let known = self.definitions.keys().cloned().collect::<BTreeSet<_>>();
            self.definitions.retain(|_, d| {
                let mut deps = BTreeSet::new();
                d.body.references(&mut deps).is_ok() && deps.iter().all(|n| known.contains(*n))
            });
            if known.len() == self.definitions.len() {
                break;
            }
        }
        self.examples
            .retain(|e| self.definitions.contains_key(&e.run));
        if !self.definitions.contains_key(&self.run) {
            let Some(first) = self.definitions.keys().next() else {
                return false;
            };
            self.run = first.clone();
        }
        true
    }

    pub(crate) fn sources(&self) -> impl Iterator<Item = rust::Source<'_>> {
        self.definitions.values().filter_map(|d| d.body.source())
    }
    pub(crate) fn reuse_builds_from(&mut self, other: &Self) {
        for id in self.sources().map(rust::Source::id).collect::<Vec<_>>() {
            if let Some(build) = other.builds.get(&id) {
                self.builds.insert(id, build.clone());
            }
        }
    }
    pub(crate) fn build(&mut self) -> std::result::Result<(), String> {
        self.building().map_err(|f| f.message)
    }
    pub(crate) fn building(&mut self) -> std::result::Result<(), BuildFailure> {
        self.revision().map_err(|c| BuildFailure {
            message: c.into(),
            safe: true,
            ..Default::default()
        })?;
        let sources = self
            .definitions
            .values()
            .filter_map(|d| d.body.source())
            .collect::<BTreeSet<_>>();
        if sources.len() > 4 {
            return Err(BuildFailure {
                message: "At most four distinct Rust sources".into(),
                safe: true,
                ..Default::default()
            });
        }
        for source in sources {
            if self.builds.contains_key(&source.id()) {
                continue;
            }
            let definition = self.definitions.iter().find_map(|(name, d)| {
                d.body
                    .source()
                    .filter(|s| s.id() == source.id())
                    .map(|_| name.clone())
            });
            let build = rust::Build::compile(source)
                .map_err(|m| BuildFailure::from_compile(m, definition, source.typed))?;
            self.builds.insert(source.id(), build);
        }
        Ok(())
    }

    pub fn retains(&self, base: &Self) -> bool {
        base.examples.iter().all(|e| self.examples.contains(e))
    }
    pub fn revision(&self) -> Result<String> {
        digest(("alan-method/1", self))
    }

    pub(crate) fn entry_revision(&self) -> Result<Value> {
        let mut catalog = BTreeMap::new();
        self.resolve(&self.run, &mut vec![], &mut catalog)
            .map_err(|f| f.code)?;
        Ok(catalog[&self.run]["revision"].clone())
    }
    pub fn check(&self) -> Result<BTreeMap<String, Value>> {
        self.checking().map_err(|f| f.code)
    }
    pub(crate) fn checking(&self) -> Checked<BTreeMap<String, Value>> {
        self.revision().map_err(fail)?;
        if self.definitions.len() > 64 || self.examples.len() > 32 {
            return Err(Failure::new("limit", "graph"));
        }
        let mut catalog = BTreeMap::new();
        self.resolve(&self.run, &mut vec![], &mut catalog)?;
        for name in self.definitions.keys() {
            self.resolve(name, &mut vec![], &mut catalog)?;
        }
        let mut budget = Budget::new();
        for (index, e) in self.examples.iter().enumerate() {
            let value = self
                .call(&e.run, &e.input, 0, &mut budget)
                .map_err(|f| f.in_example(index))?;
            if value != e.want {
                return Err(Failure::new("example", "example")
                    .at(&e.run)
                    .in_example(index));
            }
        }
        Ok(catalog)
    }

    fn call(&self, name: &str, input: &Value, depth: usize, budget: &mut Budget) -> Checked<Value> {
        let d = self
            .definitions
            .get(name)
            .ok_or_else(|| fail("missing_method").at(name))?;
        d.input.require(input, name, "input")?;
        let output = if let Some(source) = d.body.source() {
            if depth >= 32 {
                return Err(fail("limit").at(name));
            }
            budget.spend(input).map_err(|c| fail(c).at(name))?;
            budget.calls = budget
                .calls
                .checked_sub(1)
                .ok_or_else(|| fail("limit").at(name))?;
            let value = self
                .builds
                .get(&source.id())
                .ok_or_else(|| fail("unbuilt").at(name))?
                .eval(input, source.typed)
                .map_err(|c| fail(c).at(name))?;
            budget.spend(&value).map_err(|c| fail(c).at(name))?;
            value
        } else if let Body::Script {
            typescript,
            imports,
        } = &d.body
        {
            if depth >= 32 {
                return Err(fail("limit").at(name));
            }
            budget.spend(input).map_err(|c| fail(c).at(name))?;
            budget.calls = budget
                .calls
                .checked_sub(1)
                .ok_or_else(|| fail("limit").at(name))?;
            // The aggregate deadline includes the confined script compiler.
            let end = *budget
                .deadline
                .get_or_insert_with(|| Instant::now() + DEADLINE);
            if Instant::now() >= end {
                return Err(fail("limit").at(name));
            }
            // A caller keeps its worker busy while waiting for an import.
            // Reserve the leaf worker so enclosing examples cannot evict
            // a helper's compiled module. Every run still gets a fresh VM.
            let idle = if imports.is_empty() {
                budget.leaf.take()
            } else {
                budget.workers.pop()
            };
            let mut worker = match idle {
                Some(w) => w,
                None => Worker::start().map_err(|_| fail("typescript").at(name))?,
            };
            let mut nested = None;
            let value = worker.run(typescript, (d.input, d.output), input, end, |alias, x| {
                let target = imports.get(alias).ok_or("missing_method")?;
                match self.call(target, x, depth + 1, budget) {
                    Ok(value) => Ok(value),
                    Err(f) => {
                        nested = Some(f);
                        Err("nested")
                    }
                }
            });
            let value = match value {
                Ok(value) => value,
                Err(code) => {
                    return Err(nested.unwrap_or_else(|| {
                        let mut error = fail(code).at(name);
                        error.position = worker.position();
                        error
                    }));
                }
            };
            if imports.is_empty() {
                budget.leaf = Some(worker);
            } else {
                budget.workers.push(worker);
            }
            budget.spend(&value).map_err(|c| fail(c).at(name))?;
            value
        } else {
            let Body::Legacy(expr) = &d.body else {
                return Err(fail("format").at(name));
            };
            self.eval(expr, input, depth, budget)
                .map_err(|f| f.at(name))?
        };
        d.output.require(&output, name, "output")?;
        Ok(output)
    }
}

fn measure(v: &Value, depth: usize) -> Result<usize> {
    if depth > 24 {
        return Err("limit");
    }
    let mut n = 8;
    match v {
        Value::Object(map) => {
            for (k, v) in map {
                n += k.len() + measure(v, depth + 1)?;
            }
        }
        Value::Array(a) => {
            for v in a {
                n += measure(v, depth + 1)?;
            }
        }
        Value::String(s) => n += s.len(),
        _ => {
            Kind::of(v)?;
        }
    }
    Ok(n)
}

pub struct Budget {
    bytes: usize,
    calls: usize,
    leaf: Option<Worker>,
    workers: Vec<Worker>,
    deadline: Option<Instant>,
}
impl Budget {
    pub fn new() -> Self {
        Self {
            bytes: 2_000_000,
            calls: CALLS,
            leaf: None,
            workers: vec![],
            deadline: None,
        }
    }
    fn spend(&mut self, v: &Value) -> Result<()> {
        self.bytes = self.bytes.checked_sub(measure(v, 0)?).ok_or("limit")?;
        Ok(())
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Bool(bool),
    Int(i64),
    Text(String),
}
fn key(v: &Value) -> Result<Key> {
    match v {
        Value::Bool(b) => Ok(Key::Bool(*b)),
        Value::String(s) => Ok(Key::Text(s.clone())),
        _ => v.as_i64().map(Key::Int).ok_or("type"),
    }
}
fn boolean(v: Value) -> Result<bool> {
    v.as_bool().ok_or("type")
}

impl Program {
    pub fn evaluate(&self, input: &Value, budget: &mut Budget) -> Result<Value> {
        self.evaluating(input, budget).map_err(|f| f.code)
    }
    pub(crate) fn evaluating(&self, input: &Value, budget: &mut Budget) -> Checked<Value> {
        budget.spend(input).map_err(|c| fail(c).at(&self.run))?;
        self.call(&self.run, input, 0, budget)
    }

    fn eval(
        &self,
        expr: &Expr,
        input: &Value,
        depth: usize,
        budget: &mut Budget,
    ) -> Checked<Value> {
        if depth >= 32 {
            return Err(fail("limit"));
        }
        budget.spend(input).map_err(fail)?;
        let mut sub = |e: &Expr, x: &Value| self.eval(e, x, depth + 1, budget);
        let v = match expr {
            Expr::Rust(_) => return Err(fail("rust_definition")),
            Expr::It => input.clone(),
            Expr::Count => json!(input.as_array().ok_or_else(|| fail("type"))?.len()),
            Expr::Field(field) => input
                .get(field)
                .ok_or_else(|| fail("missing_field"))?
                .clone(),
            Expr::Value(value) => value.clone(),
            Expr::Call(name) => self.call(name, input, depth + 1, budget)?,
            Expr::Pipe(steps) => {
                let mut v = input.clone();
                for step in steps {
                    v = sub(step, &v)?;
                }
                v
            }
            Expr::Record(fields) => {
                let mut map = serde_json::Map::new();
                for (field, e) in fields {
                    map.insert(field.clone(), sub(e, input)?);
                }
                Value::Object(map)
            }
            Expr::Not(e) => json!(!boolean(sub(e, input)?).map_err(fail)?),
            Expr::All(list) => {
                let mut yes = true;
                for e in list {
                    yes &= boolean(sub(e, input)?).map_err(fail)?;
                }
                json!(yes)
            }
            Expr::Eq(pair) | Expr::Gt(pair) => {
                let a = sub(&pair[0], input)?;
                let b = sub(&pair[1], input)?;
                if Kind::of(&a).map_err(fail)? != Kind::of(&b).map_err(fail)? {
                    return Err(fail("type"));
                }
                json!(if matches!(expr, Expr::Eq(_)) {
                    a == b
                } else {
                    key(&a).map_err(fail)? > key(&b).map_err(fail)?
                })
            }
            Expr::Filter(e) | Expr::Map(e) | Expr::Group(e) | Expr::Sort(e) => {
                let list = input.as_array().ok_or_else(|| fail("type"))?;
                let mut out = vec![];
                let mut groups = BTreeMap::<Key, (Value, Vec<Value>)>::new();
                let mut kind = None;
                for item in list {
                    let value = sub(e, item)?;
                    match expr {
                        Expr::Filter(_) => {
                            if boolean(value).map_err(fail)? {
                                out.push(item.clone());
                            }
                        }
                        Expr::Map(_) => out.push(value),
                        _ => {
                            let k = Kind::of(&value).map_err(fail)?;
                            if kind.replace(k).is_some_and(|prev| prev != k) {
                                return Err(fail("type"));
                            }
                            groups
                                .entry(key(&value).map_err(fail)?)
                                .or_insert_with(|| (value, vec![]))
                                .1
                                .push(item.clone());
                        }
                    }
                }
                for (k, items) in groups.into_values() {
                    if matches!(expr, Expr::Group(_)) {
                        out.push(json!({"key":k,"items":items}));
                    } else {
                        out.extend(items);
                    }
                }
                Value::Array(out)
            }
        };
        budget.spend(&v).map_err(fail)?;
        Ok(v)
    }
}
