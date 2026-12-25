#![no_main]

use std::path::Path;

use alan_agent_engine::{
    classify_taint_gated_action_with_confinement, classify_taint_in_tool_payload,
    classify_taint_ingestion, classify_untrusted_mount_path, collect_call_absolute_paths,
    collect_tool_payload_paths,
};
use alan_agent_protocol::ToolCapability;
use libfuzzer_sys::fuzz_target;
use serde_json::json;

fuzz_target!(|data: &[u8]| {
    if data.len() > 8192 {
        return;
    }
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };

    let _ = classify_untrusted_mount_path(text);

    let (cwd_str, cmd) = match text.split_once('\n') {
        Some((first, rest)) => (first, rest),
        None => ("/mnt/personal", text),
    };
    let cwd = (!cwd_str.is_empty()).then(|| Path::new(cwd_str));

    let bash_args = json!({
        "command": cmd,
        "cwd": cwd_str,
    });
    let _ = collect_call_absolute_paths("bash", &bash_args, cwd);

    for cap in [
        ToolCapability::Read,
        ToolCapability::Write,
        ToolCapability::Network,
        ToolCapability::Unknown,
    ] {
        let ingested = classify_taint_ingestion("bash", &bash_args, cap, cwd);
        let confined_gate =
            classify_taint_gated_action_with_confinement("bash", &bash_args, cap, cwd, true);
        let unconfined_gate =
            classify_taint_gated_action_with_confinement("bash", &bash_args, cap, cwd, false);

        if cap == ToolCapability::Network {
            assert!(
                ingested.is_some(),
                "network-capable bash call must always mark context tainted"
            );
            assert!(
                confined_gate.is_some(),
                "network-capable bash call must always gate while tainted"
            );
        }
        if cap != ToolCapability::Read {
            assert!(
                unconfined_gate.is_some(),
                "non-read bash without OS network confinement must fail closed while tainted"
            );
        }
    }

    let file_args = json!({
        "path": text,
        "paths": [text, cwd_str],
    });
    for tool in ["read_file", "write_file", "edit_file", "grep", "glob"] {
        let _ = collect_call_absolute_paths(tool, &file_args, cwd);
        let _ = classify_taint_ingestion(tool, &file_args, ToolCapability::Read, cwd);
        let _ = classify_taint_gated_action_with_confinement(
            tool,
            &file_args,
            ToolCapability::Write,
            cwd,
            true,
        );
    }

    let payload = json!({
        "path": text,
        "matches": [text, { "path": cmd }],
        "files": [cwd_str, text],
    });
    let _ = collect_tool_payload_paths("grep", &payload, cwd);
    let _ = classify_taint_in_tool_payload("grep", &payload, cwd);
});
