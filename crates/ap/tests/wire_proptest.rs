//! Property-based tests for aP wire framing and message round-tripping.

use std::io::Cursor;

use alan_ap::{
    ErrorCode, Fid, FileKind, MAX_WIRE_FRAME_BYTES, OpenMode, Qid, Request, Response, Stat,
    WireError, WireTag, decode_request_frame, decode_response_frame, decode_tagged_request_frame,
    decode_tagged_response_frame, encode_request_frame, encode_response_frame,
    encode_tagged_request_frame, encode_tagged_response_frame, read_tagged_request_frame,
    read_tagged_response_frame, write_tagged_request_frame, write_tagged_response_frame,
};
use proptest::prelude::*;
use tokio::io::BufReader;

fn arb_fid() -> impl Strategy<Value = Fid> {
    any::<u64>().prop_map(Fid::new)
}

fn arb_file_kind() -> impl Strategy<Value = FileKind> {
    prop_oneof![
        Just(FileKind::Dir),
        Just(FileKind::File),
        Just(FileKind::Stream),
        Just(FileKind::Clone),
    ]
}

fn arb_open_mode() -> impl Strategy<Value = OpenMode> {
    prop_oneof![
        Just(OpenMode::Read),
        Just(OpenMode::Write),
        Just(OpenMode::WriteExclusive),
        Just(OpenMode::ReadWrite),
    ]
}

fn arb_qid() -> impl Strategy<Value = Qid> {
    (arb_file_kind(), any::<u32>(), any::<u64>()).prop_map(|(kind, version, path)| Qid {
        kind,
        version,
        path,
    })
}

fn arb_stat() -> impl Strategy<Value = Stat> {
    (
        ".{0,64}",
        arb_qid(),
        any::<u64>(),
        any::<bool>(),
        any::<bool>(),
    )
        .prop_map(|(name, qid, length, executable, writable)| Stat {
            name,
            qid,
            length,
            executable,
            writable,
        })
}

fn arb_error_code() -> impl Strategy<Value = ErrorCode> {
    prop_oneof![
        Just(ErrorCode::NotFound),
        Just(ErrorCode::NoAccess),
        Just(ErrorCode::SecretRedacted),
        Just(ErrorCode::RateLimited),
        Just(ErrorCode::BadRequest),
        Just(ErrorCode::NotDirectory),
        Just(ErrorCode::IsDirectory),
        Just(ErrorCode::Unsupported),
        Just(ErrorCode::OffsetExpired),
        Just(ErrorCode::Io),
    ]
}

fn arb_request() -> impl Strategy<Value = Request> {
    prop_oneof![
        (arb_fid(), arb_fid(), prop::collection::vec(".{0,32}", 0..8))
            .prop_map(|(fid, newfid, names)| Request::Walk { fid, newfid, names }),
        (arb_fid(), arb_open_mode()).prop_map(|(fid, mode)| Request::Open { fid, mode }),
        (arb_fid(), any::<u64>(), any::<u32>()).prop_map(|(fid, offset, count)| Request::Read {
            fid,
            offset,
            count
        }),
        (
            arb_fid(),
            any::<u64>(),
            prop::collection::vec(any::<u8>(), 0..256)
        )
            .prop_map(|(fid, offset, data)| Request::Write { fid, offset, data }),
        arb_fid().prop_map(|fid| Request::Stat { fid }),
        (arb_fid(), arb_fid(), ".{0,32}", arb_file_kind()).prop_map(|(fid, newfid, name, kind)| {
            Request::Create {
                fid,
                newfid,
                name,
                kind,
            }
        }),
        arb_fid().prop_map(|fid| Request::Remove { fid }),
        arb_fid().prop_map(|fid| Request::Clunk { fid }),
        arb_fid().prop_map(|fid| Request::Discard { fid }),
    ]
}

fn arb_response() -> impl Strategy<Value = Response> {
    prop_oneof![
        arb_qid().prop_map(|qid| Response::Walk { qid }),
        arb_qid().prop_map(|qid| Response::Open { qid }),
        prop::collection::vec(any::<u8>(), 0..256).prop_map(|data| Response::Read { data }),
        any::<u32>().prop_map(|count| Response::Write { count }),
        arb_stat().prop_map(|stat| Response::Stat { stat }),
        arb_qid().prop_map(|qid| Response::Create { qid }),
        Just(Response::Remove),
        Just(Response::Clunk),
        Just(Response::Discard),
    ]
}

fn arb_response_result() -> impl Strategy<Value = Result<Response, ErrorCode>> {
    prop_oneof![arb_response().prop_map(Ok), arb_error_code().prop_map(Err),]
}

proptest! {
    #[test]
    fn request_frame_round_trips_and_is_single_newline_delimited_line(
        tag in any::<WireTag>(),
        request in arb_request(),
    ) {
        let tagged = encode_tagged_request_frame(tag, &request).expect("encode tagged request");
        prop_assert_eq!(tagged.last(), Some(&b'\n'));
        prop_assert!(!tagged[..tagged.len() - 1].contains(&b'\n'));

        let (decoded_tag, decoded_req) =
            decode_tagged_request_frame(&tagged).expect("decode tagged request");
        prop_assert_eq!(decoded_tag, tag);
        prop_assert_eq!(&decoded_req, &request);

        let untagged = encode_request_frame(&request).expect("encode request");
        let decoded_untagged = decode_request_frame(&untagged).expect("decode request");
        prop_assert_eq!(decoded_untagged, request);
    }

    #[test]
    fn response_frame_round_trips_and_is_single_newline_delimited_line(
        tag in any::<WireTag>(),
        result in arb_response_result(),
    ) {
        let tagged = encode_tagged_response_frame(tag, &result).expect("encode tagged response");
        prop_assert_eq!(tagged.last(), Some(&b'\n'));
        prop_assert!(!tagged[..tagged.len() - 1].contains(&b'\n'));

        let (decoded_tag, decoded_result) =
            decode_tagged_response_frame(&tagged).expect("decode tagged response");
        prop_assert_eq!(decoded_tag, tag);
        prop_assert_eq!(&decoded_result, &result);

        let untagged = encode_response_frame(&result).expect("encode response");
        let decoded_untagged = decode_response_frame(&untagged).expect("decode response");
        prop_assert_eq!(decoded_untagged, result);
    }

    #[test]
    fn async_request_and_response_streams_round_trip_batches(
        requests in prop::collection::vec((any::<WireTag>(), arb_request()), 1..8),
        responses in prop::collection::vec((any::<WireTag>(), arb_response_result()), 1..8),
    ) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("build current-thread runtime");
        rt.block_on(async {
            let mut req_buf = Vec::new();
            for (tag, req) in &requests {
                write_tagged_request_frame(&mut req_buf, *tag, req)
                    .await
                    .expect("write request frame");
            }
            let mut req_reader = BufReader::new(Cursor::new(req_buf));
            for (expected_tag, expected_req) in &requests {
                let decoded = read_tagged_request_frame(&mut req_reader)
                    .await
                    .expect("read request frame")
                    .expect("frame present");
                assert_eq!(decoded.0, *expected_tag);
                assert_eq!(&decoded.1, expected_req);
            }
            assert!(
                read_tagged_request_frame(&mut req_reader)
                    .await
                    .expect("read eof")
                    .is_none()
            );

            let mut resp_buf = Vec::new();
            for (tag, res) in &responses {
                write_tagged_response_frame(&mut resp_buf, *tag, res)
                    .await
                    .expect("write response frame");
            }
            let mut resp_reader = BufReader::new(Cursor::new(resp_buf));
            for (expected_tag, expected_res) in &responses {
                let decoded = read_tagged_response_frame(&mut resp_reader)
                    .await
                    .expect("read response frame")
                    .expect("frame present");
                assert_eq!(decoded.0, *expected_tag);
                assert_eq!(&decoded.1, expected_res);
            }
            assert!(
                read_tagged_response_frame(&mut resp_reader)
                    .await
                    .expect("read eof")
                    .is_none()
            );
        });
    }

    #[test]
    fn truncated_non_empty_frame_without_newline_is_rejected(
        payload in prop::collection::vec(any::<u8>().prop_filter("no newline", |b| *b != b'\n'), 1..256),
    ) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("build current-thread runtime");
        let err = rt.block_on(async {
            let mut reader = BufReader::new(Cursor::new(payload));
            read_tagged_request_frame(&mut reader).await
        });
        prop_assert!(matches!(err, Err(WireError::TruncatedFrame)));
    }

    #[test]
    fn arbitrary_bytes_never_panic_on_decode(bytes in prop::collection::vec(any::<u8>(), 0..512)) {
        let _ = decode_tagged_request_frame(&bytes);
        let _ = decode_tagged_response_frame(&bytes);
    }
}

#[tokio::test]
async fn oversized_wire_frame_is_rejected_with_frame_too_large() {
    let mut oversized = vec![b'a'; MAX_WIRE_FRAME_BYTES + 1];
    oversized.push(b'\n');
    let mut reader = BufReader::new(Cursor::new(oversized));
    let err = read_tagged_request_frame(&mut reader).await;
    assert!(matches!(
        err,
        Err(WireError::FrameTooLarge { max }) if max == MAX_WIRE_FRAME_BYTES
    ));
}
