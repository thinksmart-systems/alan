//! The command evaluator shared by the built-in authoring tool and package.
//! No GUI, namespace or installation dependency.
#[allow(dead_code, reason = "Only the desktop retains bindings")]
mod program;
mod requests;
#[allow(dead_code, reason = "Only the desktop retains admitted images")]
mod rust;
mod script;
mod typescript;
pub mod workshop;

pub use program::LIMIT;
pub use requests::methods;
pub use script::worker;
pub use typescript::native::{Failure as NativeFailure, Pure, machine};
pub use typescript::{ScriptError, ScriptInput, compile_async};
