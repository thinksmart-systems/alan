use super::*;

#[test]
fn disconnect_helpers_bump_generation_only_on_connected_to_disconnected_transition() {
    let mut st = LinuxHostState::default();
    assert_eq!((st.audio_gen, st.net_gen, st.power_gen), (1, 1, 1));

    // Disconnecting when already disconnected must not spuriously bump generations.
    st.mark_audio_disconnected();
    st.mark_net_disconnected();
    st.mark_power_disconnected();
    assert_eq!((st.audio_gen, st.net_gen, st.power_gen), (1, 1, 1));

    // Connected -> disconnected must clear stale values and bump each generation once.
    st.audio_connected = true;
    st.volume_percent = Some(55);
    st.net_connected = true;
    st.active_interfaces = vec!["wlan0".into()];
    st.power_connected = true;
    st.on_ac = true;
    st.battery_percent = Some(84);

    st.mark_audio_disconnected();
    st.mark_net_disconnected();
    st.mark_power_disconnected();
    assert_eq!((st.audio_gen, st.net_gen, st.power_gen), (2, 2, 2));
    assert!(st.volume_percent.is_none());
    assert!(st.active_interfaces.is_empty());
    assert!(!st.on_ac && st.battery_percent.is_none());
}

#[tokio::test]
async fn backend_recovery_after_disconnect_emits_events_across_audio_net_and_power() {
    let backend = LinuxHostBackend::new(LinuxHostConfig::default());

    let audio_snap = ParsedWpctlAudio {
        sinks: BTreeMap::from([(
            "47".into(),
            AudioEndpointMeta {
                id: "47".into(),
                name: "Built-in Audio".into(),
                is_default: true,
                volume_percent: Some(50),
                muted: Some(false),
            },
        )]),
        sources: BTreeMap::new(),
        default_sink: Some("47".into()),
        default_source: None,
        volume_percent: Some(50),
        muted: Some(false),
    };
    let net_snap = HostNetSnapshot {
        connectivity: NetConnectivity::Full,
        active_interfaces: vec!["wlan0".into()],
        wifi_enabled: true,
        active_ssid: Some("AlanLab".into()),
        vpn_active: false,
        last_wifi_scan: Some(100),
    };
    let power_snap = HostPowerSnapshot {
        upower: ParsedUpowerSnapshot {
            on_ac: false,
            battery_percent: Some(12),
            state: PowerBatteryState::Discharging,
            time_to_empty_secs: Some(900),
            low_battery: true,
        },
        power_profile: Some(PowerProfile::PowerSaver),
    };

    // Initial discovery populates state without emitting spurious change events (except low_battery).
    backend.apply_audio_snapshot(audio_snap.clone()).await;
    backend.apply_net_snapshot(net_snap.clone()).await;
    backend.apply_power_snapshot(power_snap).await;
    assert_eq!(backend.audio_events.byte_len(), 0);
    assert_eq!(backend.net_events.byte_len(), 0);
    let initial_power_len = backend.power_events.byte_len();
    assert!(initial_power_len > 0);

    // Steady-state unchanged refresh emits nothing.
    backend.apply_audio_snapshot(audio_snap.clone()).await;
    backend.apply_net_snapshot(net_snap.clone()).await;
    backend.apply_power_snapshot(power_snap).await;
    assert_eq!(backend.audio_events.byte_len(), 0);
    assert_eq!(backend.net_events.byte_len(), 0);
    assert_eq!(backend.power_events.byte_len(), initial_power_len);

    // Simulate backend disconnect across all 3 domains.
    {
        let mut st = backend.state.lock().await;
        st.mark_audio_disconnected();
        st.mark_net_disconnected();
        st.mark_power_disconnected();
    }

    // Recovery after disconnect MUST notify `/events` subscribers even with identical values.
    backend.apply_audio_snapshot(audio_snap).await;
    backend.apply_net_snapshot(net_snap).await;
    backend.apply_power_snapshot(power_snap).await;

    let audio_ev =
        String::from_utf8(backend.audio_events.stream().read(0, 8192).await).unwrap_or_default();
    assert!(
        audio_ev.contains("volume_changed")
            && audio_ev.contains("mute_changed")
            && audio_ev.contains("device_changed"),
        "expected audio recovery events, got: {audio_ev}"
    );
    let net_ev =
        String::from_utf8(backend.net_events.stream().read(0, 8192).await).unwrap_or_default();
    assert!(
        net_ev.contains("connectivity_changed") && net_ev.contains("interface_changed"),
        "expected net recovery events, got: {net_ev}"
    );
    let power_ev = String::from_utf8(
        backend
            .power_events
            .stream()
            .read(initial_power_len, 8192)
            .await,
    )
    .unwrap_or_default();
    assert!(
        power_ev.contains("power_changed") && power_ev.contains("low_battery"),
        "expected power recovery events, got: {power_ev}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn service_shutdown_disconnects_established_clients_and_releases_backend() {
    use alan_ap::ImportedFileServer;
    use tokio::net::UnixStream;

    use super::super::tests::{ap_read_all, ap_write_ctl};

    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
    let backend = Arc::new(LinuxHostBackend::new(LinuxHostConfig::default()));
    let service = AlanSysHostService::bind(
        dir.path().join("sys-shutdown"),
        Arc::clone(&backend),
        SysMountPolicy::privileged_shell(),
    )
    .unwrap_or_else(|e| panic!("bind sys host: {e}"));

    // Establish a live client connection and complete one read to prove it is active.
    let stream = UnixStream::connect(service.socket_path(SysDomain::Power))
        .await
        .unwrap_or_else(|e| panic!("connect sys-power: {e}"));
    let (r, w) = stream.into_split();
    let client = ImportedFileServer::new(BufReader::new(r), w);
    let status = ap_read_all(&client, &["status"])
        .await
        .unwrap_or_else(|e| panic!("read status before shutdown: {e:?}"));
    assert!(String::from_utf8_lossy(&status).contains("\"backend_connected\": false"));

    // Shutting down the service MUST abort/await all active client tasks and drop all backend refs.
    service.shutdown().await;
    assert_eq!(Arc::strong_count(&backend), 1);

    // Established client can no longer read or invoke `ctl` after service shutdown.
    let after = tokio::time::timeout(
        Duration::from_secs(2),
        ap_write_ctl(&client, &["ctl"], "profile balanced"),
    )
    .await
    .unwrap_or_else(|_| panic!("client request hung after service shutdown"));
    assert!(after.is_err(), "expected disconnected client error, got Ok");
}

#[cfg(not(target_os = "linux"))]
#[tokio::test]
async fn non_linux_host_backend_fails_closed_with_unsupported() {
    let backend = Arc::new(LinuxHostBackend::new(LinuxHostConfig::default()));
    assert_eq!(backend.refresh_all().await, Err(ErrorCode::Unsupported));
    assert_eq!(
        backend.audio_ctl(AudioControlCommand::Mute).await,
        Err(ErrorCode::Unsupported)
    );
    assert_eq!(
        backend
            .net_ctl(NetControlCommand::Wifi { enabled: false })
            .await,
        Err(ErrorCode::Unsupported)
    );
    assert_eq!(
        backend
            .power_ctl(PowerControlCommand::SetProfile(PowerProfile::Balanced))
            .await,
        Err(ErrorCode::Unsupported)
    );

    let (a, n, p) = (
        backend.audio_status().await,
        backend.net_status().await,
        backend.power_status().await,
    );
    assert!(
        !a.unwrap_or_else(|e| panic!("audio: {e:?}"))
            .backend_connected
    );
    assert!(!n.unwrap_or_else(|e| panic!("net: {e:?}")).backend_connected);
    assert!(
        !p.unwrap_or_else(|e| panic!("power: {e:?}"))
            .backend_connected
    );

    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let handle = backend.spawn_event_observer(stop_rx, Duration::from_millis(50));
    let _ = stop_tx.send(true);
    handle
        .await
        .unwrap_or_else(|e| panic!("observer join: {e}"));
}
