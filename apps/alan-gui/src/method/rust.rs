//! A build belongs to an admitted program. No ambient symbol table and no
//! filesystem lookup by a string supplied in source.
use super::program::sha256;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::Arc};
use wasmi::{Config, Engine, Linker, Module, Store, StoreLimitsBuilder};

#[cfg(target_os = "macos")]
mod compiler;
mod typed;
mod wire;
use serde_json::{Value, json};

pub(crate) type Builds = BTreeMap<String, Build>;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Image {
    source: String,
    compiler: String,
    digest: String,
    wasm: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(try_from = "Image", into = "Image")]
pub(crate) struct Build(Arc<Image>, Module);
impl PartialEq for Build {
    fn eq(&self, other: &Self) -> bool {
        self.0.digest == other.0.digest && self.0.compiler == other.0.compiler
    }
}
impl Eq for Build {}
impl From<Build> for Image {
    fn from(b: Build) -> Self {
        (*b.0).clone()
    }
}
impl TryFrom<Image> for Build {
    type Error = &'static str;
    fn try_from(image: Image) -> Result<Self, Self::Error> {
        let bytes = STANDARD.decode(&image.wasm).map_err(|_| "artifact")?;
        if bytes.len() > 128 * 1024 || image.digest != sha256(&bytes) {
            return Err("artifact");
        }
        let mut config = Config::default();
        config.consume_fuel(true);
        let module =
            Module::new(&Engine::new(&config), bytes.as_slice()).map_err(|_| "artifact")?;
        if module.imports().next().is_some() {
            return Err("imports");
        }
        Ok(Self(Arc::new(image), module))
    }
}
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Source<'a> {
    pub code: &'a str,
    pub typed: bool,
}
impl Source<'_> {
    pub fn abi(self) -> &'static str {
        if self.typed {
            "rust-typed/1"
        } else {
            "rust-json/1"
        }
    }
    pub fn id(self) -> String {
        sha256(format!("{}\n{}", self.abi(), self.code).as_bytes())
    }
}
impl Build {
    #[cfg(target_os = "macos")]
    pub(super) fn compile(source: Source<'_>) -> Result<Self, String> {
        let (bytes, compiler) = compiler::compile(source)?;
        Ok(Self::try_from(Image {
            source: source.id(),
            compiler,
            digest: sha256(&bytes),
            wasm: STANDARD.encode(bytes),
        })?)
    }
    #[cfg(not(target_os = "macos"))]
    pub(super) fn compile(_: Source<'_>) -> Result<Self, String> {
        Err("Confined compilation requires macOS".into())
    }

    pub(super) fn matches(&self, source: &str) -> bool {
        self.0.source == source
    }
    pub(super) fn receipt(&self) -> Value {
        json!({"compiler":self.0.compiler,"target":"wasm32-unknown-unknown","sha256":self.0.digest})
    }

    pub(super) fn eval(&self, input: &Value, typed: bool) -> Result<Value, &'static str> {
        let bytes = if typed {
            typed::encode(input).ok_or("type")?
        } else {
            serde_json::to_vec(input).map_err(|_| "type")?
        };
        if bytes.len() > super::program::LIMIT {
            return Err("limit");
        }
        let engine = self.1.engine();
        let limits = StoreLimitsBuilder::new()
            .memory_size(4 * 1024 * 1024)
            .memories(1)
            .table_elements(4096)
            .tables(1)
            .trap_on_grow_failure(true)
            .build();
        let mut store = Store::new(engine, limits);
        store.limiter(|l| l);
        store.set_fuel(1_000_000).map_err(|_| "limit")?;
        let instance = Linker::new(engine)
            .instantiate_and_start(&mut store, &self.1)
            .map_err(|_| "artifact")?;
        let memory = instance.get_memory(&store, "memory").ok_or("artifact")?;
        let reserve = instance
            .get_typed_func::<u32, u32>(&store, "reserve")
            .map_err(|_| "artifact")?;
        let invoke = instance
            .get_typed_func::<(u32, u32), u64>(&store, "invoke")
            .map_err(|_| "artifact")?;
        let n = bytes.len() as u32;
        let ptr = reserve.call(&mut store, n).map_err(|_| "trap")?;
        memory
            .write(&mut store, ptr as usize, &bytes)
            .map_err(|_| "trap")?;
        let result = invoke.call(&mut store, (ptr, n)).map_err(|_| "trap")?;
        let len = (result >> 32) as usize;
        if len > super::program::LIMIT {
            return Err("limit");
        }
        let mut reply = vec![0; len];
        memory
            .read(&store, result as u32 as usize, &mut reply)
            .map_err(|_| "trap")?;
        if typed {
            typed::decode(&reply).ok_or("type")
        } else {
            serde_json::from_slice(&reply).map_err(|_| "type")
        }
    }
}
