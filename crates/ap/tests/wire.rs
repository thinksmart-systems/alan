#![allow(clippy::expect_used, reason = "integration test helpers")]
//! aP wire-shape conformance (substrate §5.7).
//!
//! Proves a dumb byte transport could carry every value type and every
//! operation unchanged: each type survives a JSON serialize → deserialize round
//! trip. If any aP type stops being wire-shaped (borrows, non-serializable
//! fields), these tests fail before any wire transport exists.

use std::io::Cursor;

use alan_ap::{
    ErrorCode, Fid, FileKind, MAX_WIRE_FRAME_BYTES, OpenMode, Qid, Request, Response, Stat,
    WireError, encode_request_frame, read_request_frame,
};
use tokio::io::BufReader;

fn roundtrip<T>(value: &T) -> T
where
    T: serde::Serialize + serde::de::DeserializeOwned,
{
    let bytes = serde_json::to_vec(value).expect("serialize");
    serde_json::from_slice(&bytes).expect("deserialize")
}

#[test]
fn qid_survives_roundtrip() {
    let qid = Qid {
        kind: FileKind::Stream,
        version: 7,
        path: 0xdead_beef,
    };
    assert_eq!(roundtrip(&qid), qid);
}

#[test]
fn file_kinds_survive_roundtrip() {
    for kind in [
        FileKind::Dir,
        FileKind::File,
        FileKind::Stream,
        FileKind::Clone,
    ] {
        assert_eq!(roundtrip(&kind), kind);
    }
}

#[test]
fn open_modes_survive_roundtrip() {
    for mode in [
        OpenMode::Read,
        OpenMode::Write,
        OpenMode::WriteExclusive,
        OpenMode::ReadWrite,
    ] {
        assert_eq!(roundtrip(&mode), mode);
    }
    assert_eq!(
        serde_json::to_string(&OpenMode::WriteExclusive).expect("serialize"),
        "\"write_exclusive\""
    );
}

#[test]
fn error_codes_survive_roundtrip() {
    for code in [
        ErrorCode::NotFound,
        ErrorCode::NoAccess,
        ErrorCode::SecretRedacted,
        ErrorCode::RateLimited,
        ErrorCode::BadRequest,
        ErrorCode::NotDirectory,
        ErrorCode::IsDirectory,
        ErrorCode::Unsupported,
        ErrorCode::OffsetExpired,
        ErrorCode::Io,
    ] {
        assert_eq!(roundtrip(&code), code);
    }
    assert_eq!(
        serde_json::to_string(&ErrorCode::SecretRedacted).expect("serialize"),
        "\"secret-redacted\""
    );
    assert_eq!(
        serde_json::from_str::<ErrorCode>("\"secret_redacted\"").expect("deserialize alias"),
        ErrorCode::SecretRedacted
    );
}

#[test]
fn stat_survives_roundtrip() {
    let stat = Stat {
        name: "output".to_string(),
        qid: Qid {
            kind: FileKind::Stream,
            version: 1,
            path: 42,
        },
        length: 1024,
        executable: true,
        writable: false,
    };
    assert_eq!(roundtrip(&stat), stat);
}

#[test]
fn every_request_operation_survives_roundtrip() {
    let requests = [
        Request::Walk {
            fid: Fid::new(1),
            newfid: Fid::new(2),
            names: vec!["proc".into(), "7".into()],
        },
        Request::Open {
            fid: Fid::new(2),
            mode: OpenMode::Read,
        },
        Request::Open {
            fid: Fid::new(2),
            mode: OpenMode::WriteExclusive,
        },
        Request::Read {
            fid: Fid::new(2),
            offset: 0,
            count: 4096,
        },
        Request::Write {
            fid: Fid::new(2),
            offset: 0,
            data: b"hello".to_vec(),
        },
        Request::Stat { fid: Fid::new(2) },
        Request::Create {
            fid: Fid::new(2),
            newfid: Fid::new(3),
            name: "child".into(),
            kind: FileKind::File,
        },
        Request::Remove { fid: Fid::new(2) },
        Request::Clunk { fid: Fid::new(2) },
        Request::Discard { fid: Fid::new(2) },
    ];
    for req in requests {
        assert_eq!(roundtrip(&req), req);
    }
}

#[test]
fn every_response_operation_survives_roundtrip() {
    let qid = Qid {
        kind: FileKind::File,
        version: 0,
        path: 9,
    };
    let responses = [
        Response::Walk { qid },
        Response::Open { qid },
        Response::Read {
            data: b"hello".to_vec(),
        },
        Response::Write { count: 5 },
        Response::Stat {
            stat: Stat {
                name: "child".into(),
                qid,
                length: 5,
                executable: false,
                writable: true,
            },
        },
        Response::Create { qid },
        Response::Remove,
        Response::Clunk,
        Response::Discard,
    ];
    for resp in responses {
        assert_eq!(roundtrip(&resp), resp);
    }
}

#[tokio::test]
async fn oversized_request_frame_without_newline_is_rejected() {
    let mut reader = BufReader::new(Cursor::new(vec![b'x'; MAX_WIRE_FRAME_BYTES + 1]));

    assert!(matches!(
        read_request_frame(&mut reader).await,
        Err(WireError::FrameTooLarge {
            max: MAX_WIRE_FRAME_BYTES
        })
    ));
}

#[tokio::test]
async fn oversized_request_frame_with_newline_is_rejected() {
    let mut frame = vec![b'x'; MAX_WIRE_FRAME_BYTES + 1];
    frame.push(b'\n');
    let mut reader = BufReader::new(Cursor::new(frame));

    assert!(matches!(
        read_request_frame(&mut reader).await,
        Err(WireError::FrameTooLarge {
            max: MAX_WIRE_FRAME_BYTES
        })
    ));
}

#[tokio::test]
async fn request_frame_without_newline_is_rejected() {
    let mut frame = encode_request_frame(&Request::Stat { fid: Fid::new(1) }).unwrap();
    assert_eq!(frame.pop(), Some(b'\n'));
    let mut reader = BufReader::new(Cursor::new(frame));

    assert!(matches!(
        read_request_frame(&mut reader).await,
        Err(WireError::TruncatedFrame)
    ));
}

#[test]
fn legacy_writes_cannot_stage_bytes_across_the_release_contract_change() {
    let request = Request::Write {
        fid: Fid::new(2),
        offset: 0,
        data: vec![7],
    };
    // Frozen subset of the v1 peer's internally tagged request decoder.
    #[derive(serde::Serialize, serde::Deserialize)]
    #[serde(rename_all = "snake_case", tag = "op")]
    enum Legacy {
        Write {
            fid: Fid,
            offset: u64,
            data: Vec<u8>,
        },
        Read {
            fid: Fid,
            offset: u64,
            count: u32,
        },
    }
    let fid = Fid::new(2);
    let legacy = Legacy::Write {
        fid,
        offset: 0,
        data: vec![7],
    };
    assert!(serde_json::from_slice::<Request>(&serde_json::to_vec(&legacy).unwrap()).is_err());
    for op in [request, Request::Discard { fid }] {
        assert!(serde_json::from_slice::<Legacy>(&serde_json::to_vec(&op).unwrap()).is_err());
    }
    let read = Request::Read {
        fid,
        offset: 1,
        count: 2,
    };
    let old: Legacy = serde_json::from_slice(&serde_json::to_vec(&read).unwrap()).unwrap();
    assert_eq!(
        serde_json::from_slice::<Request>(&serde_json::to_vec(&old).unwrap()).unwrap(),
        read
    );
}

#[test]
fn send_and_receive_count_the_newline_at_the_exact_frame_limit() {
    let sized = |len| Request::Walk {
        fid: Fid::ROOT,
        newfid: Fid::new(1),
        names: vec!["a".repeat(len)],
    };
    let overhead = encode_request_frame(&sized(0)).unwrap().len();
    let room = MAX_WIRE_FRAME_BYTES - overhead;
    let mut frame = encode_request_frame(&sized(room)).unwrap();
    assert_eq!(frame.len(), MAX_WIRE_FRAME_BYTES);
    assert_eq!(alan_ap::decode_request_frame(&frame).unwrap(), sized(room));
    frame.push(b' ');
    assert!(matches!(
        alan_ap::decode_request_frame(&frame),
        Err(WireError::FrameTooLarge { .. })
    ));
    assert!(matches!(
        encode_request_frame(&sized(room + 1)),
        Err(WireError::FrameTooLarge { .. })
    ));
    let binary = Ok(Response::Read {
        data: vec![255; MAX_WIRE_FRAME_BYTES / 4],
    });
    assert!(matches!(
        alan_ap::encode_response_frame(&binary),
        Err(WireError::FrameTooLarge { .. })
    ));
}
