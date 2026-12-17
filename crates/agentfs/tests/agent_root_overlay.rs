#![allow(clippy::expect_used, reason = "integration test helpers")]
#![cfg_attr(test, allow(clippy::unwrap_used, reason = "test fixtures fail fast"))]

include!("agent_root_overlay/namespace_contract.inc.rs");
include!("agent_root_overlay/collision_contract.inc.rs");
