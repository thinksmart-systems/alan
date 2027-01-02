use super::*;
use crate::model::{ActionReceipt, parse_tape};
use serde_json::json;
fn result(action: &str, sid: &str) -> ActionReceipt {
    let program:crate::method::program::Program=serde_json::from_value(json!({
        "run":"size","definitions":{"size":{"input":"list","output":"int","body":{"typescript":"(xs: number[]) => xs.length"}}},
        "examples":[{"run":"size","input":[1,2],"want":2}]
    })).unwrap();
    let output =
        json!({"proposal":program,"revision":program.revision().unwrap(),"result":2,"input":[1,2]});
    let meta =
        json!({"submission_id":sid,"call_id":format!("call-{action}"),"exit_code":0}).to_string();
    let mut a = ActionReceipt::from_files(action, "check_command", "completed", &meta);
    a.evaluation = a.checked_output(&meta, output.to_string().as_bytes());
    assert!(a.evaluation.is_some());
    a
}

#[test]
fn checked_output_in_prose_keeps_the_selected_action_and_refuses_stale_targets() {
    let (mut h, s) = AgentCoreHarness::mount_with(|| {
        let s = Store::new();
        let mut a = work("A", "one", "failed");
        a.snap.actions = vec![result("a0", "other"), result("a2", "s"), result("a1", "s")];
        a.snap.messages=parse_tape(br#"{"kind":"message","role":"assistant","content":"I counted two.","submission_id":"s","final_response":true}"#,2);
        s.instances.set(vec![a, work("B", "two", "unknown")]);
        s.focus.set(Some("A".into()));
        let reply = {
            s.with_focused(|i| i.snap.messages.last().cloned())
                .flatten()
                .and_then(|m| personal::review_action(s, &m))
                .unwrap_or_else(view)
        };
        (column().child(reply).child(palette::render(s)), s)
    });
    h.core_mut().host_event("inspect", &serde_json::Value::Null);
    h.core_mut().remount();
    let frame = h.core_mut().commit().unwrap();
    let later =
        crate::desktop::product_gate::press_in(&mut h, &frame.items, "Review command · a2", 0);
    let choose =
        crate::desktop::product_gate::press_in(&mut h, &frame.items, "Review command · a1", 0);
    choose(&mut h);
    h.with_agent(move |_| {
        assert!(s.desktop.editing_method.get_untracked());
        assert_eq!(
            s.desktop
                .method_request
                .get_untracked()
                .unwrap()
                .selected
                .unwrap()
                .action,
            "a1"
        );
        s.close_palette();
        s.focus.set(Some("B".into()));
    });
    later(&mut h);
    h.with_agent(move |_| assert!(!s.palette_open.get_untracked()));
}
