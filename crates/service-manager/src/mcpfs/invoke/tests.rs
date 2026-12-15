use super::*;
use serde_json::json;

fn scope() -> Authority<'static> {
    Authority {
        principal: "project-red",
        server: "demo",
        package: "fixture",
        revision: "revision-a",
        grant: "grant-a",
        connection: "test-profile",
    }
}

fn request() -> Call {
    Call {
        version: 1,
        effect_id: Uuid::new_v4(),
        tool: "a.b".into(),
        schema_revision: "a".repeat(64),
        arguments: json!({"nested":{"z":1,"a":"private text"}}),
    }
}

#[test]
fn only_one_writer_crosses_the_dispatch_boundary() {
    let dir = tempfile::tempdir().unwrap();
    let call = request();
    let gate = std::sync::Barrier::new(2);
    let submit = || {
        gate.wait();
        reserve_effect(dir.path(), &scope(), &call).unwrap()
    };
    let (a, b) = std::thread::scope(|s| {
        let left = s.spawn(submit);
        let right = submit();
        (left.join().unwrap(), right)
    });
    let ((writer_receipt, (path, record)), prior) = match (a, b) {
        ((wr, Some(w)), (r, None)) | ((r, None), (wr, Some(w))) => ((wr, w), r),
        _ => panic!("expected one reservation"),
    };
    assert_eq!(prior, writer_receipt);
    assert_eq!(prior.outcome, Outcome::Unknown);
    let receipt = finish_effect(path, record, false).unwrap();
    assert_eq!(receipt.outcome, Outcome::Succeeded);
    let mut retry = call;
    retry.arguments = json!({"nested":{"a":"private text","z":1}});
    assert!(
        matches!(reserve_effect(dir.path(), &scope(), &retry).unwrap(), (r, None) if r == receipt)
    );
    let bytes = fs::read_to_string(
        dir.path()
            .join(format!("mcp-effects/{}.json", retry.effect_id)),
    )
    .unwrap();
    for secret in ["private text", "a.b", "project-red", "test-profile"] {
        assert!(!bytes.contains(secret));
    }
}

#[test]
fn unknown_survives_restart_without_confusing_retries_and_conflicts() {
    let dir = tempfile::tempdir().unwrap();
    let mut call = request();
    let (_, Some(permit)) = reserve_effect(dir.path(), &scope(), &call).unwrap() else {
        panic!()
    };
    drop(permit);
    let resume = |req: &Call| reserve_effect(dir.path(), &scope(), req);
    assert!(matches!(resume(&call).unwrap(), (r, None) if r.outcome == Outcome::Unknown));
    assert!(
        reserve_effect(
            dir.path(),
            &Authority {
                principal: "other",
                ..scope()
            },
            &call
        )
        .is_err()
    );
    assert!(
        reserve_effect(
            dir.path(),
            &Authority {
                grant: "replaced",
                ..scope()
            },
            &call
        )
        .is_err()
    );
    call.arguments = json!({"z":2});
    assert!(resume(&call).is_err());
    let bytes = serde_json::to_vec(&call).unwrap();
    let mut req = serde_json::to_value(&call).unwrap();
    req["server"] = json!("untrusted");
    assert!(Call::decode(&serde_json::to_vec(&req).unwrap()).is_err());
    assert!(Call::decode(&bytes).is_ok());
    assert!(Call::decode(&vec![b' '; MAX_CALL_BYTES + 1]).is_err());
}

#[cfg(unix)]
#[test]
fn malformed_receipts_and_symlinked_store_never_authorize_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mcp-effects");
    let call = request();
    std::os::unix::fs::symlink(dir.path(), &path).unwrap();
    assert!(reserve_effect(dir.path(), &scope(), &call).is_err());
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    fs::write(path.join(format!("{}.json", call.effect_id)), b"{").unwrap();
    assert!(reserve_effect(dir.path(), &scope(), &call).is_err());
}
