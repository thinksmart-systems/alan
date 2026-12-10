#![no_main]

use alan_ap::{
    decode_request_frame, decode_response_frame, decode_tagged_request_frame,
    decode_tagged_response_frame, encode_tagged_request_frame, encode_tagged_response_frame,
};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok((tag, req)) = decode_tagged_request_frame(data) {
        if let Ok(reencoded) = encode_tagged_request_frame(tag, &req) {
            let (tag2, req2) =
                decode_tagged_request_frame(&reencoded).expect("reencoded request must decode");
            assert_eq!(tag, tag2);
            assert_eq!(req, req2);
        }
    }

    if let Ok((tag, resp)) = decode_tagged_response_frame(data) {
        if let Ok(reencoded) = encode_tagged_response_frame(tag, &resp) {
            let (tag2, resp2) =
                decode_tagged_response_frame(&reencoded).expect("reencoded response must decode");
            assert_eq!(tag, tag2);
            assert_eq!(resp, resp2);
        }
    }

    let _ = decode_request_frame(data);
    let _ = decode_response_frame(data);
});
