#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        reason = "corpus replay integration test fails fast on fixture IO or roundtrip violation"
    )
)]

use std::fs;
use std::path::PathBuf;

use alan_ap::{
    decode_request_frame, decode_response_frame, decode_tagged_request_frame,
    decode_tagged_response_frame, encode_tagged_request_frame, encode_tagged_response_frame,
};

#[test]
fn replay_ap_wire_fuzz_seed_corpus() {
    let corpus_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/corpus/ap_wire");
    let mut entries: Vec<PathBuf> = fs::read_dir(&corpus_dir)
        .expect("read fuzz/corpus/ap_wire directory")
        .map(|entry| entry.expect("read corpus entry").path())
        .filter(|path| path.is_file())
        .collect();
    entries.sort();

    assert!(
        entries.len() >= 6,
        "expected at least 6 ap_wire fuzz seeds, found {}",
        entries.len()
    );

    let mut valid_requests = 0usize;
    let mut valid_responses = 0usize;

    for path in entries {
        let data = fs::read(&path).expect("read seed bytes");

        if let Ok((tag, req)) = decode_tagged_request_frame(&data) {
            valid_requests += 1;
            let reencoded = encode_tagged_request_frame(tag, &req)
                .expect("decoded tagged request must reencode");
            let (tag2, req2) = decode_tagged_request_frame(&reencoded)
                .expect("reencoded tagged request must decode");
            assert_eq!(tag, tag2, "tag mismatch on seed {}", path.display());
            assert_eq!(req, req2, "request mismatch on seed {}", path.display());
        }

        if let Ok((tag, resp)) = decode_tagged_response_frame(&data) {
            valid_responses += 1;
            let reencoded = encode_tagged_response_frame(tag, &resp)
                .expect("decoded tagged response must reencode");
            let (tag2, resp2) = decode_tagged_response_frame(&reencoded)
                .expect("reencoded tagged response must decode");
            assert_eq!(tag, tag2, "tag mismatch on seed {}", path.display());
            assert_eq!(resp, resp2, "response mismatch on seed {}", path.display());
        }

        let _ = decode_request_frame(&data);
        let _ = decode_response_frame(&data);
    }

    assert!(
        valid_requests >= 2,
        "expected at least 2 valid tagged request seeds in ap_wire corpus, got {valid_requests}"
    );
    assert!(
        valid_responses >= 2,
        "expected at least 2 valid tagged response seeds in ap_wire corpus, got {valid_responses}"
    );
}
