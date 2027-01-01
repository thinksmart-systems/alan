// ProcFs dial-time NoAccess enforcement on read-only nodes and serialized
// per-PID cross-stream IO ordering (ADR-0063 / Tasks 2.2, 2.3, 2.4).

#[derive(Default)]
struct YieldingProcessEventSink {
    events: Mutex<Vec<ProcessEvent>>,
}

#[async_trait::async_trait]
impl ProcessEventSink for YieldingProcessEventSink {
    async fn process_event(&self, _pid: &str, event: ProcessEvent) {
        // Yield before recording to amplify any concurrent cross-stream race.
        tokio::task::yield_now().await;
        self.events.lock().unwrap().push(event);
    }
}

#[derive(Default)]
struct YieldingIoEventSink {
    events: Mutex<Vec<(alan_ap::ProcessIoEventKind, u32)>>,
}

#[async_trait::async_trait]
impl alan_ap::ProcessIoEventSink for YieldingIoEventSink {
    async fn io_appended(&self, _pid: &str, kind: alan_ap::ProcessIoEventKind, count: u32) {
        tokio::task::yield_now().await;
        self.events.lock().unwrap().push((kind, count));
    }
}

fn parse_framed_input_lengths(bytes: &[u8]) -> Vec<u32> {
    let mut lengths = Vec::new();
    let mut cursor = 0usize;
    while cursor < bytes.len() {
        let nl = bytes[cursor..]
            .iter()
            .position(|&b| b == b'\n')
            .expect("framed input header newline");
        let len_text = std::str::from_utf8(&bytes[cursor..cursor + nl]).unwrap();
        let len: usize = len_text.parse().unwrap();
        cursor += nl + 1;
        assert!(cursor + len <= bytes.len(), "truncated framed input");
        lengths.push(len as u32);
        cursor += len;
    }
    lengths
}

fn parse_io_events(bytes: &[u8]) -> Vec<(alan_ap::ProcessIoEventKind, u32)> {
    String::from_utf8(bytes.to_vec())
        .unwrap()
        .lines()
        .map(|line| {
            let (kind, count) = line.split_once(':').expect("io/events record");
            let kind = match kind {
                "input" => alan_ap::ProcessIoEventKind::Input,
                "output" => alan_ap::ProcessIoEventKind::Output,
                other => panic!("unexpected io/events kind: {other}"),
            };
            (kind, count.parse::<u32>().unwrap())
        })
        .collect()
}

#[tokio::test]
async fn procfs_open_rejects_write_modes_on_read_only_nodes_at_dial_time() {
    let fs = proc();
    let pid = spawn(&fs, Fid::new(10)).await;

    // Root fid is read-only.
    for mode in [
        OpenMode::Write,
        OpenMode::WriteExclusive,
        OpenMode::ReadWrite,
    ] {
        assert_eq!(
            fs.open(Fid::ROOT, mode).await,
            Err(ErrorCode::NoAccess),
            "/proc root must reject {mode:?} at open"
        );
    }
    fs.open(Fid::ROOT, OpenMode::Read).await.unwrap();

    // Every read-only per-process node (including `io/events`) rejects write modes at dial time.
    let read_only_paths: Vec<Vec<String>> = vec![
        vec![pid.clone(), "io".into(), "events".into()],
        vec![pid.clone(), "status".into()],
        vec![pid.clone(), "isolation".into()],
        vec![pid.clone(), "exit".into()],
        vec![pid.clone(), "wait".into()],
        vec![pid.clone(), "parent".into()],
        vec![pid.clone(), "credentials".into()],
        vec![pid.clone(), "namespace".into()],
        vec![pid.clone(), "descriptors".into()],
        vec![pid.clone(), "io".into()],
        vec![pid.clone()],
    ];

    let mut next_fid = 100u64;
    for path in &read_only_paths {
        for mode in [
            OpenMode::Write,
            OpenMode::WriteExclusive,
            OpenMode::ReadWrite,
        ] {
            let fid = Fid::new(next_fid);
            next_fid += 1;
            fs.walk(Fid::ROOT, fid, path).await.unwrap();
            assert_eq!(
                fs.open(fid, mode).await,
                Err(ErrorCode::NoAccess),
                "path {path:?} must reject {mode:?} at dial time"
            );
            fs.clunk(fid).await.unwrap();
        }

        let read_fid = Fid::new(next_fid);
        next_fid += 1;
        fs.walk(Fid::ROOT, read_fid, path).await.unwrap();
        fs.open(read_fid, OpenMode::Read)
            .await
            .expect("read-only /proc node must allow OpenMode::Read");
        fs.clunk(read_fid).await.unwrap();
    }

    // Writable nodes (such as io/output) still accept OpenMode::WriteExclusive and write bytes.
    let out_fid = Fid::new(next_fid);
    fs.walk(
        Fid::ROOT,
        out_fid,
        &[pid.clone(), "io".into(), "output".into()],
    )
    .await
    .unwrap();
    fs.open(out_fid, OpenMode::WriteExclusive).await.unwrap();
    assert_eq!(fs.write(out_fid, 0, b"exclusive-out").await.unwrap(), 13);
    fs.clunk(out_fid).await.unwrap();
    assert_eq!(
        read_at(&fs, &[&pid, "io", "output"], Fid::new(next_fid + 1))
            .await
            .unwrap(),
        b"exclusive-out"
    );
}

#[tokio::test]
async fn concurrent_procfs_io_input_clunks_preserve_exact_cross_stream_order() {
    use alan_ap::ProcessIoEventSource;

    let fs = proc();
    let pid = spawn(&fs, Fid::new(10)).await;

    let process_sink = Arc::new(YieldingProcessEventSink::default());
    let io_sink = Arc::new(YieldingIoEventSink::default());
    fs.subscribe_process_events(&pid, process_sink.clone())
        .await
        .unwrap();
    fs.subscribe_process_io(&pid, io_sink.clone())
        .await
        .unwrap();

    let writer_count = 16usize;
    let barrier = Arc::new(tokio::sync::Barrier::new(writer_count));
    let mut handles = Vec::with_capacity(writer_count);

    for index in 0..writer_count {
        let fs = fs.clone();
        let pid = pid.clone();
        let barrier = barrier.clone();
        let fid = Fid::new(100 + index as u64);
        let payload = vec![b'a' + (index % 26) as u8; index + 1];
        handles.push(tokio::spawn(async move {
            fs.walk(Fid::ROOT, fid, &[pid, "io".into(), "input".into()])
                .await
                .unwrap();
            fs.open(fid, OpenMode::Write).await.unwrap();
            fs.write(fid, 0, &payload).await.unwrap();
            barrier.wait().await;
            fs.clunk(fid).await.unwrap();
        }));
    }

    for handle in handles {
        handle.await.unwrap();
    }

    let input_bytes = read_at(&fs, &[&pid, "io", "input"], Fid::new(500))
        .await
        .unwrap();
    let io_events_bytes = read_at(&fs, &[&pid, "io", "events"], Fid::new(501))
        .await
        .unwrap();

    let input_lengths = parse_framed_input_lengths(&input_bytes);
    let io_events = parse_io_events(&io_events_bytes);
    let io_event_lengths: Vec<u32> = io_events
        .iter()
        .map(|(kind, count)| {
            assert_eq!(*kind, alan_ap::ProcessIoEventKind::Input);
            *count
        })
        .collect();
    let bridged_event_lengths: Vec<u32> = process_sink
        .events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|event| match event {
            ProcessEvent::Input { count } => Some(*count),
            _ => None,
        })
        .collect();
    let bridged_io_lengths: Vec<u32> = io_sink
        .events
        .lock()
        .unwrap()
        .iter()
        .map(|(kind, count)| {
            assert_eq!(*kind, alan_ap::ProcessIoEventKind::Input);
            *count
        })
        .collect();

    assert_eq!(input_lengths.len(), writer_count);
    assert_eq!(
        io_event_lengths, input_lengths,
        "io/events order must match io/input framed commit order"
    );
    assert_eq!(
        bridged_event_lengths, input_lengths,
        "bridged ProcessEventSink order must match io/input framed commit order"
    );
    assert_eq!(
        bridged_io_lengths, input_lengths,
        "bridged ProcessIoEventSink order must match io/input framed commit order"
    );
}

#[tokio::test]
async fn concurrent_procfs_input_and_output_preserve_exact_cross_stream_order() {
    use alan_ap::ProcessIoEventSource;

    let fs = proc();
    let pid = spawn(&fs, Fid::new(10)).await;

    let process_sink = Arc::new(YieldingProcessEventSink::default());
    let io_sink = Arc::new(YieldingIoEventSink::default());
    fs.subscribe_process_events(&pid, process_sink.clone())
        .await
        .unwrap();
    fs.subscribe_process_io(&pid, io_sink.clone())
        .await
        .unwrap();

    let per_direction = 8usize;
    let barrier = Arc::new(tokio::sync::Barrier::new(per_direction * 2));
    let mut handles = Vec::with_capacity(per_direction * 2);

    for index in 0..per_direction {
        // Input writer with distinct length 101..=108.
        let fs_in = fs.clone();
        let pid_in = pid.clone();
        let barrier_in = barrier.clone();
        let fid_in = Fid::new(200 + index as u64);
        let payload_in = vec![b'i'; 101 + index];
        handles.push(tokio::spawn(async move {
            fs_in
                .walk(Fid::ROOT, fid_in, &[pid_in, "io".into(), "input".into()])
                .await
                .unwrap();
            fs_in.open(fid_in, OpenMode::Write).await.unwrap();
            fs_in.write(fid_in, 0, &payload_in).await.unwrap();
            barrier_in.wait().await;
            fs_in.clunk(fid_in).await.unwrap();
        }));

        // Output writer with distinct length 201..=208 and distinct fill byte.
        let fs_out = fs.clone();
        let pid_out = pid.clone();
        let barrier_out = barrier.clone();
        let fid_out = Fid::new(300 + index as u64);
        let marker = b'A' + index as u8;
        let payload_out = vec![marker; 201 + index];
        let mode = if index % 2 == 0 {
            OpenMode::WriteExclusive
        } else {
            OpenMode::Write
        };
        handles.push(tokio::spawn(async move {
            fs_out
                .walk(Fid::ROOT, fid_out, &[pid_out, "io".into(), "output".into()])
                .await
                .unwrap();
            fs_out.open(fid_out, mode).await.unwrap();
            barrier_out.wait().await;
            fs_out.write(fid_out, 0, &payload_out).await.unwrap();
            fs_out.clunk(fid_out).await.unwrap();
        }));
    }

    for handle in handles {
        handle.await.unwrap();
    }

    let input_bytes = read_at(&fs, &[&pid, "io", "input"], Fid::new(600))
        .await
        .unwrap();
    let output_bytes = read_at(&fs, &[&pid, "io", "output"], Fid::new(601))
        .await
        .unwrap();
    let io_events_bytes = read_at(&fs, &[&pid, "io", "events"], Fid::new(602))
        .await
        .unwrap();

    let io_events = parse_io_events(&io_events_bytes);
    let bridged_io: Vec<_> = io_sink.events.lock().unwrap().clone();
    let bridged_process_io: Vec<_> = process_sink
        .events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|event| match event {
            ProcessEvent::Input { count } => Some((alan_ap::ProcessIoEventKind::Input, *count)),
            ProcessEvent::Output { count } => Some((alan_ap::ProcessIoEventKind::Output, *count)),
            ProcessEvent::Status { .. } => None,
        })
        .collect();

    assert_eq!(io_events.len(), per_direction * 2);
    assert_eq!(
        bridged_io, io_events,
        "ProcessIoEventSink must match io/events across interleaved input/output"
    );
    assert_eq!(
        bridged_process_io, io_events,
        "ProcessEventSink must match io/events across interleaved input/output"
    );

    let input_lengths = parse_framed_input_lengths(&input_bytes);
    let io_event_input_lengths: Vec<u32> = io_events
        .iter()
        .filter_map(|(kind, count)| (*kind == alan_ap::ProcessIoEventKind::Input).then_some(*count))
        .collect();
    assert_eq!(io_event_input_lengths, input_lengths);

    // Each output chunk has a unique run-length and fill byte, so run-length decoding
    // verifies that io/output byte order matches io/events output order exactly.
    let mut output_chunk_lengths = Vec::new();
    let mut cursor = 0usize;
    while cursor < output_bytes.len() {
        let byte = output_bytes[cursor];
        let start = cursor;
        while cursor < output_bytes.len() && output_bytes[cursor] == byte {
            cursor += 1;
        }
        output_chunk_lengths.push((cursor - start) as u32);
    }
    let io_event_output_lengths: Vec<u32> = io_events
        .iter()
        .filter_map(|(kind, count)| {
            (*kind == alan_ap::ProcessIoEventKind::Output).then_some(*count)
        })
        .collect();
    assert_eq!(io_event_output_lengths, output_chunk_lengths);
}

#[tokio::test]
async fn observer_can_write_back_to_same_process_during_replay_and_live_delivery() {
    struct ReentrantSink {
        fs: ProcFs,
        output: Fid,
        counts: Mutex<Vec<u32>>,
    }
    #[async_trait::async_trait]
    impl ProcessOutputEventSink for ReentrantSink {
        async fn output_appended(&self, _: &str, count: u32) {
            self.counts.lock().unwrap().push(count);
            if count < 3 {
                self.fs
                    .write(self.output, 0, &vec![b'x'; count as usize + 1])
                    .await
                    .unwrap();
            }
        }
    }

    let fs = proc();
    let pid = spawn(&fs, Fid::fresh()).await;
    let output = Fid::fresh();
    fs.walk(
        Fid::ROOT,
        output,
        &[pid.clone(), "io".into(), "output".into()],
    )
    .await
    .unwrap();
    fs.open(output, OpenMode::Write).await.unwrap();
    fs.write(output, 0, b"x").await.unwrap();
    let sink = Arc::new(ReentrantSink {
        fs: fs.clone(),
        output,
        counts: Mutex::new(vec![]),
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        fs.subscribe_process_output(&pid, sink.clone())
            .await
            .unwrap();
        while sink.counts.lock().unwrap().len() != 3 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("callbacks must not wait for their own delivery");
    assert_eq!(*sink.counts.lock().unwrap(), [1, 2, 3]);
    assert_eq!(
        read_at(&fs, &[&pid, "io", "output"], Fid::fresh())
            .await
            .unwrap(),
        b"xxxxxx"
    );
    let weak = Arc::downgrade(&sink);
    drop(sink);
    fs.record_exit(Pid::new(pid.parse().unwrap()), 0).await;
    tokio::task::yield_now().await;
    assert!(weak.upgrade().is_none(), "exit releases the observer");
    assert_eq!(fs.write(output, 0, b"late").await, Err(ErrorCode::NotFound));
    fs.clunk(output).await.unwrap();
}

#[tokio::test]
async fn process_exit_wakes_all_finite_files_and_preserves_terminal_bytes() {
    let fs = proc();
    let pid = spawn(&fs, Fid::fresh()).await;
    let mut tails = Vec::new();
    for leaf in ["input", "output", "events", "wait"] {
        let fid = Fid::fresh();
        let mut path = vec![pid.clone()];
        if leaf != "wait" {
            path.push("io".into());
        }
        path.push(leaf.into());
        fs.walk(Fid::ROOT, fid, &path).await.unwrap();
        fs.open(fid, OpenMode::Read).await.unwrap();
        let mut tail = Box::pin(fs.read(fid, 0, 4096));
        tokio::select! {
            biased;
            _ = &mut tail => panic!("live stream returned early: {leaf}"),
            _ = std::future::ready(()) => {}
        }
        tails.push((leaf, fid, tail));
    }
    fs.record_exit(Pid::new(pid.parse().unwrap()), 42).await;
    for (leaf, fid, tail) in tails {
        let bytes = tokio::time::timeout(std::time::Duration::from_secs(1), tail)
            .await
            .unwrap()
            .unwrap();
        if leaf == "wait" {
            assert_wait_record(&bytes, pid.parse().unwrap(), 42, "failed");
        } else {
            assert!(bytes.is_empty());
        }
        assert!(
            fs.read(fid, bytes.len() as u64, 1)
                .await
                .unwrap()
                .is_empty()
        );
        fs.clunk(fid).await.unwrap();
    }
}

#[tokio::test]
async fn old_processes_release_io_on_last_clunk_without_losing_exit_evidence() {
    let fs = proc();
    let first = spawn(&fs, Fid::fresh()).await;
    let pid = Pid::new(first.parse().unwrap());
    let output = Fid::fresh();
    fs.walk(
        Fid::ROOT,
        output,
        &[first.clone(), "io".into(), "output".into()],
    )
    .await
    .unwrap();
    fs.open(output, OpenMode::Read).await.unwrap();
    fs.record_exit(pid, 42).await;
    for _ in 0..160 {
        let child = spawn(&fs, Fid::fresh()).await;
        fs.record_exit(Pid::new(child.parse().unwrap()), 0).await;
    }
    assert!(fs.observe_process_files(pid).await.is_some());
    assert!(fs.read(output, 0, 1).await.unwrap().is_empty());
    fs.clunk(output).await.unwrap();
    assert!(fs.observe_process_files(pid).await.is_none());
    assert_eq!(
        fs.try_observe_process_lifecycle(pid),
        Some((alan_kernel::Status::Exited, Some(42)))
    );
    let listing = String::from_utf8(fs.read(Fid::ROOT, 0, 4096).await.unwrap()).unwrap();
    assert!(!listing.lines().any(|name| name == first));
    assert!(listing.lines().count() <= 129);
    let wait = Fid::fresh();
    let bytes = read_at(&fs, &[&first, "wait"], wait).await.unwrap();
    assert_wait_record(&bytes, pid.as_u64(), 42, "failed");
    assert_eq!(fs.stat(wait).await.unwrap().length, bytes.len() as u64);
    assert!(
        fs.read(wait, bytes.len() as u64, 1)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        read_at(&fs, &[&first, "exit"], Fid::fresh()).await.unwrap(),
        b"42"
    );
    assert_eq!(
        read_at(&fs, &[&first, "io"], Fid::fresh()).await,
        Err(ErrorCode::NotFound)
    );
}

#[tokio::test]
async fn cancelled_replay_drops_pending_sink_and_unblocks_exit() {
    struct Blocked(Arc<Notify>);
    #[async_trait::async_trait]
    impl ProcessEventSink for Blocked {
        async fn process_event(&self, _: &str, _: ProcessEvent) {
            self.0.notify_one();
            std::future::pending().await
        }
    }

    let fs = proc();
    let pid = spawn(&fs, Fid::fresh()).await;
    let entered = Arc::new(Notify::new());
    let sink = Arc::new(Blocked(entered.clone()));
    let weak = Arc::downgrade(&sink);
    let mut pending = Box::pin(fs.subscribe_process_events(&pid, sink));
    tokio::select! {
        result = &mut pending => panic!("unexpected completed replay {result:?}"),
        _ = entered.notified() => {}
    }
    drop(pending);
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        fs.record_exit(Pid::new(pid.parse().unwrap()), 12),
    )
    .await
    .expect("cancelled replay held the delivery queue");
    assert!(weak.upgrade().is_none());
}
