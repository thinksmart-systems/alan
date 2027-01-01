use super::guard;
use super::{FILENAME, ScriptError, ScriptInput, checked_function};
use nshs::CompiledModule;
use nshs::{HostError, HostModule, Project, Transforms, Vm, VmConfig};
use serde_json::Value;

const PURE: &str = include_str!("pure.ts");

// The parent applies an independent wall deadline to the whole command.
// Fuel counts calls and loop iterations, not time spent in an imported helper.
const COMMAND_FUEL: u64 = 2_000_000;

pub fn machine(config: VmConfig, stack: usize) -> Result<Vm, nshs::Error> {
    let mut vm = Vm::with_config(VmConfig {
        jit: false,
        ..config
    });
    vm.set_project(Project {
        transforms: Transforms(vec![std::sync::Arc::new(guard::Globals)]),
        ..Default::default()
    });
    // Never let guest output reach the protocol channel.
    vm.set_console(|_, _| {});
    vm.register_module(guard::frames(stack))?;
    Ok(vm)
}

pub type Request = fn(String, String) -> Option<String>;

pub struct Pure {
    code: CompiledModule,
    // None for one-off files. Only the saved evaluator owns a caller.
    request: Option<Request>,
}

#[derive(Debug)]
pub enum Failure {
    Compile(ScriptError),
    Heap,
    Stopped,
    Runtime,
}

impl From<nshs::Error> for Failure {
    fn from(error: nshs::Error) -> Self {
        if let nshs::Error::Runtime(ref e) = error
            && e.is_interrupt()
        {
            if e.message.starts_with("the heap limit") {
                return Self::Heap;
            }
            return Self::Stopped;
        }
        Self::Runtime
    }
}

// Even intrinsics that consult time internally see a fixed instant.
struct FixedClock(std::time::Instant);
impl nshs::Clock for FixedClock {
    fn now(&self) -> std::time::Instant {
        self.0
    }
    fn unix_ms(&self) -> f64 {
        0.0
    }
    fn performance_now(&self) -> Option<f64> {
        Some(0.0)
    }
    fn local_offset(&self, _: f64) -> f64 {
        0.0
    }
}

fn pure_vm(memory: usize, stack: usize, request: Option<Request>) -> Result<Vm, Failure> {
    let mut vm = machine(
        VmConfig {
            max_heap: Some(memory),
            fuel: Some(COMMAND_FUEL),
            interruptible: true,
            ..Default::default()
        },
        stack,
    )?;
    vm.set_clock(FixedClock(std::time::Instant::now()));
    vm.register_module(HostModule::new("host:commands").func(
        "request",
        move |name: String, data: String| {
            request
                .and_then(|f| f(name, data))
                .ok_or_else(|| HostError::type_error("Unavailable import"))
        },
    ))?;
    Ok(vm)
}

impl Pure {
    pub fn compile(
        input: ScriptInput,
        source: &str,
        request: Option<Request>,
    ) -> Result<Self, Failure> {
        if matches!(input, ScriptInput::AsyncBody)
            || (input == ScriptInput::PureFunction && request.is_some())
        {
            return Err(Failure::Runtime);
        }
        let function = checked_function(input, source).map_err(Failure::Compile)?;
        let prelude = guard::PRELUDE;
        let module = format!(
            r#"{prelude}
{PURE}
function __evaluate(input: any, call: (name: string, value: any) => any, __scope: any,
    Date?: any, performance?: any, console?: any, setTimeout?: any, setInterval?: any): any {{
    {function}
    return __alan_checked(input, call);
}}"#
        );
        let code = pure_vm(8 << 20, 256 << 10, request)?.compile(FILENAME, &module)?;
        Ok(Self { code, request })
    }

    pub fn run(
        &self,
        input: &Value,
        memory: usize,
        stack: usize,
        stop: impl FnMut() -> Option<String> + 'static,
    ) -> Result<Value, Failure> {
        let mut vm = pure_vm(memory, stack, self.request)?;
        vm.set_watch(stop);
        vm.load_compiled(&self.code)?;
        let run = vm.get_func::<(String,), String>("run")?;
        let data = run.call(&mut vm, (input.to_string(),))?;
        serde_json::from_str(&data).map_err(|_| Failure::Runtime)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn depth_is_bounded_and_released_on_exception() {
        let source = r#"() => {
            const f = (n: number): number => n === 0 ? 0 : f(n-1) + 1;
            function fail(): void {throw new Error("retry");}
            for (let i=0; i<200; i++) {try {fail()} catch {}}
            return f(79);
        }"#;
        let m = Pure::compile(ScriptInput::PureFunction, source, None).unwrap();
        assert!(m.run(&json!(0), 8 << 20, 64 << 10, || None).is_err());
        assert_eq!(
            m.run(&json!(0), 8 << 20, 128 << 10, || None).unwrap(),
            json!(79)
        );
    }
    #[test]
    fn fresh_values_without_an_ambient_clock() {
        let source = r#"x => {
            const root: any = globalThis;
            const old = root.last;
            root.last = x;
            return [typeof old, typeof globalThis.Date, typeof root.console,
                    typeof globalThis.Math.random, x];
        }"#;
        let m = Pure::compile(ScriptInput::PureFunction, source, None).unwrap();
        for n in [1, 2] {
            assert_eq!(
                m.run(&json!(n), 8 << 20, 256 << 10, || None).unwrap(),
                json!(["undefined", "undefined", "undefined", "undefined", n])
            );
        }
    }
    #[test]
    fn calls_only_explicit_imports_and_returns_safe_data() {
        let source = "(x,call)=>call('alias',x)";
        let m = Pure::compile(
            ScriptInput::Command {
                input: super::super::Kind::Int,
                output: super::super::Kind::Int,
            },
            source,
            Some(|name, data| {
                assert_eq!((name.as_str(), data.as_str()), ("alias", "7"));
                Some("42".into())
            }),
        )
        .unwrap();
        assert_eq!(
            m.run(&json!(7), 8 << 20, 256 << 10, || None).unwrap(),
            json!(42)
        );
        for source in [
            source,
            "x=>({n:9007199254740992})",
            "x=>Date.now()",
            "x=>Math.random()",
        ] {
            let m = Pure::compile(ScriptInput::PureFunction, source, None).unwrap();
            assert!(m.run(&json!(7), 8 << 20, 256 << 10, || None).is_err());
        }
    }
}
