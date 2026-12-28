//! The test launcher supplies an isolated home, a CLI with a loopback manifest
//! and a server that cannot finish the transfer until the view acknowledges it.
use super::*;
use std::time::{Duration, Instant};

#[test]
#[ignore = "runs in the isolated product gate, once per HTTP transfer mode"]
fn observe_update_transfer() -> anyhow::Result<()> {
    let home = std::path::PathBuf::from(
        std::env::var_os("ALAN_TRANSFER_FIXTURE")
            .ok_or_else(|| anyhow::anyhow!("run via scripts/harness/product_gate.mjs"))?,
    );
    assert_eq!(std::env::var_os("HOME").as_deref(), Some(home.as_os_str()));
    assert_eq!(
        crate::host_runner::resolve_alan_bin(),
        Some(home.join("fixture-cli"))
    );
    let known = std::env::var("ALAN_TRANSFER_MODE")? == "known";
    let rt = tokio::runtime::Runtime::new()?;
    let _guard = rt.enter();
    let (mut h, (store, panel)) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        crate::agent_bridge::install_agent_bridge(store);
        let panel = element_ref();
        (
            update_popover::update_popover(store).element_ref(&panel),
            (store, panel),
        )
    });
    h.with_agent(move |_| store.start_update_apply());
    let deadline = Instant::now() + Duration::from_secs(40);
    let mut last = 0;
    let mut seen = Vec::new();
    loop {
        h.flush_tasks();
        let text = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
        let output = text.clone();
        h.with_agent(move |_| {
            let content = panel.text_content();
            drop(spawn(async move {
                output.replace(content.await);
            }));
        });
        h.flush_tasks();
        let text = text.borrow();
        let st = h.with_agent(move |_| store.update.get_untracked());
        assert!(st.applied_version.is_none());
        if !st.applying {
            assert!(st.progress_percent.is_none() && st.progress_stage.is_none());
            assert!(
                text.contains("SHA-256"),
                "unexpected terminal state: {text}"
            );
            assert_eq!(seen, [2, 5]);
            std::fs::write(home.join("complete"), "verified")?;
            return Ok(());
        }
        if let Some(p) = st.progress_percent {
            assert!(known && (last..=100).contains(&p));
            last = p;
        }
        for kb in [2, 5] {
            if seen.contains(&kb) || !text.contains(&format!("{kb}.0 KiB")) {
                continue;
            }
            if known {
                assert!(
                    text.contains("/ 8.0 KiB") && text.contains(&format!("{}%", kb * 100 / 8)),
                    "{text}"
                );
            } else {
                assert!(text.contains("downloaded") && !text.contains('%'), "{text}");
            }
            seen.push(kb);
            std::fs::write(home.join(format!("ack-{kb}")), "displayed")?;
        }
        assert!(Instant::now() < deadline, "stalled transfer: {text}");
        std::thread::sleep(Duration::from_millis(15));
    }
}
