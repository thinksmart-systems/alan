//! The command evaluator shared by the built-in authoring tool and package.
//! No GUI, namespace or installation dependency.
mod javascript;
#[allow(dead_code, reason = "Only the desktop retains bindings")]
mod program;
mod requests;
#[allow(dead_code, reason = "Only the desktop retains admitted images")]
mod rust;
mod typescript;

pub use javascript::worker;
pub use program::LIMIT;
pub use requests::methods;
pub use typescript::{ScriptError, ScriptInput, compile_script};
