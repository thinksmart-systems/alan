//! Compare actual Shell + imported aP reads with zero and injected RTT.
//! Run this test alone under /usr/bin/time -l for process peak RSS.
use alan_ap::{
    ImportedFileServer, InProcessTransport, Request, decode_tagged_request_frame,
    encode_tagged_response_frame, reference::MemFs,
};
use alan_shell::Shell;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[tokio::test]
#[ignore = "offline wire measurement, run with --ignored --nocapture"]
async fn imported_binary_read_cost() {
    let bytes: Vec<u8> = (0..=255).cycle().take(512 * 1024 + 7).collect();
    let local = InProcessTransport::new(Arc::new(MemFs::with_read_only_file(
        "payload",
        bytes.clone(),
    )));
    assert_eq!(
        Shell::new(local.clone()).cat("/payload").await.unwrap(),
        bytes
    );
    for delay in [0u64, 5] {
        let (client, server) = tokio::io::duplex(64 * 1024);
        let (read, mut write) = tokio::io::split(server);
        let owner = local.clone();
        let peer = tokio::spawn(async move {
            let mut reader = BufReader::new(read);
            let (mut reads, mut frames, mut total, mut peak) = (0, 0, 0, 0);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                if reader.read_until(b'\n', &mut buf).await.unwrap() == 0 {
                    break;
                }
                let (tag, request) = decode_tagged_request_frame(&buf).unwrap();
                if matches!(request, Request::Read { .. }) {
                    reads += 1;
                }
                if delay > 0 {
                    tokio::time::sleep(Duration::from_millis(delay)).await;
                }
                let result = owner.call(request).await;
                let frame = encode_tagged_response_frame(tag, &result).unwrap();
                total += buf.len() + frame.len();
                peak = peak.max(frame.len());
                frames += 2;
                write.write_all(&frame).await.unwrap();
            }
            (reads, frames, total, peak)
        });
        let (read, write) = tokio::io::split(client);
        let shell = Shell::new(InProcessTransport::new(Arc::new(ImportedFileServer::new(
            BufReader::new(read),
            write,
        ))));
        let start = Instant::now();
        let received = shell.cat("/payload").await.unwrap();
        let elapsed = start.elapsed().as_micros();
        assert_eq!(received, bytes);
        drop(shell);
        let (reads, frames, total, peak) = tokio::time::timeout(Duration::from_secs(10), peer)
            .await
            .unwrap()
            .unwrap();
        eprintln!(
            "WIRE delay_ms={delay} us={elapsed} reads={reads} frames={frames} bytes={total} max_frame={peak}"
        );
    }
}
