use super::*;
use alan_ap::{Fid, FileKind, FileServer, InProcessTransport, reference::MemFs};
use std::path::PathBuf;

async fn multi_agent_session() -> Session {
    let fs = std::sync::Arc::new(MemFs::writable());
    let entries = [
        (Fid::ROOT, Fid::new(201), "agent", FileKind::Dir),
        (Fid::new(201), Fid::new(202), "7", FileKind::Dir),
        (Fid::new(202), Fid::new(203), "io", FileKind::Dir),
        (Fid::new(203), Fid::new(204), "input", FileKind::File),
        (Fid::new(201), Fid::new(205), "12", FileKind::Dir),
        (Fid::new(205), Fid::new(206), "io", FileKind::Dir),
        (Fid::new(206), Fid::new(207), "input", FileKind::File),
        (Fid::ROOT, Fid::new(208), "proc", FileKind::Dir),
        (Fid::new(208), Fid::new(209), "12", FileKind::Dir),
        (Fid::new(209), Fid::new(210), "status", FileKind::File),
    ];
    for &(parent, child, name, kind) in &entries {
        fs.create(parent, child, name, kind).await.unwrap();
    }
    for (_, fid, _, _) in entries {
        fs.clunk(fid).await.unwrap();
    }
    Session {
        shell: alan_shell::Shell::new(InProcessTransport::new(fs)),
        boot_id: "boot-1".into(),
        runtime_dir: PathBuf::new(),
    }
}

#[tokio::test]
async fn submit_scoped_delivers_to_live_child_while_root_focused_and_rejects_exited_child() {
    let session = multi_agent_session().await;
    session
        .shell
        .write("/proc/12/status", b"running")
        .await
        .unwrap();

    let live_intent = Intent::SubmitScoped {
        model: None,
        key: "boot-1".into(),
        agent: "/agent/12".into(),
        body: "Use git clean -n instead".into(),
        steer: false,
        mounts: vec![],
    };
    assert!(matches!(
        execute(&session, "/agent/7", live_intent).await,
        Update::InputWritten { write, .. } if write.agent == "/agent/12"
    ));
    assert!(
        session
            .shell
            .cat("/agent/7/io/input")
            .await
            .unwrap()
            .is_empty()
    );
    let child_bytes = session.shell.cat("/agent/12/io/input").await.unwrap();
    let record = alan_agent_protocol::UserInputRecord::decode_payload(&child_bytes)
        .unwrap()
        .unwrap();
    assert_eq!(record.body, "Use git clean -n instead");

    // Once the child exits, SubmitScoped must reject delivery cleanly.
    session
        .shell
        .write("/proc/12/status", b"exited")
        .await
        .unwrap();
    let exited_intent = Intent::SubmitScoped {
        model: None,
        key: "boot-1".into(),
        agent: "/agent/12".into(),
        body: "Too late".into(),
        steer: false,
        mounts: vec![],
    };
    assert!(matches!(
        execute(&session, "/agent/7", exited_intent).await,
        Update::SubmitFailed { agent, .. } if agent == "/agent/12"
    ));
}
