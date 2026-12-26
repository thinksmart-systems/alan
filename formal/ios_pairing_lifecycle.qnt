// Formal state-machine specification of `apps/alan-ios` QR pairing, Iroh
// connection, Settings sheet auto-dismiss, Disconnect, and Reconnect lifecycle
// (apps/alan-ios/src/lib.rs, apps/alan-ios/src/controller.rs, apps/alan-ios/src/sheets.rs).
//
// `just formal-check` typechecks, runs explicit positive/negative traces, and
// samples traces through 50 steps.
// `just formal-verify` checks bounded traces with Apalache (Java 21).

module ios_pairing_lifecycle {
  // Phase in { "Idle", "Scanning", "Pairing", "Connecting" }.
  var phase: str
  // TransportState in { "Disconnected", "Connecting", "Connected", "Offline" }.
  var transportState: str
  var pairedHostPresent: bool
  var workstreamsLoaded: bool
  var settingsOpen: bool
  var scanButtonDisabled: bool
  var statusBanner: str
  var activeScans: int
  // One-time host token state: fresh tokens are consumed once on pairSuccess.
  var hostTokenFresh: bool

  action init = all {
    phase' = "Idle",
    transportState' = "Disconnected",
    pairedHostPresent' = false,
    workstreamsLoaded' = false,
    settingsOpen' = false,
    scanButtonDisabled' = false,
    statusBanner' = "",
    activeScans' = 0,
    hostTokenFresh' = true,
  }

  // User opens the Settings sheet from Home (gear or Pair Machine CTA).
  action openSettings: bool = all {
    not(settingsOpen),
    phase' = phase,
    transportState' = transportState,
    pairedHostPresent' = pairedHostPresent,
    workstreamsLoaded' = workstreamsLoaded,
    settingsOpen' = true,
    scanButtonDisabled' = scanButtonDisabled,
    statusBanner' = statusBanner,
    activeScans' = activeScans,
    hostTokenFresh' = hostTokenFresh,
  }

  // User manually closes Settings sheet.
  action closeSettings: bool = all {
    settingsOpen,
    phase != "Scanning",
    phase' = phase,
    transportState' = transportState,
    pairedHostPresent' = pairedHostPresent,
    workstreamsLoaded' = workstreamsLoaded,
    settingsOpen' = false,
    scanButtonDisabled' = scanButtonDisabled,
    statusBanner' = statusBanner,
    activeScans' = activeScans,
    hostTokenFresh' = hostTokenFresh,
  }

  // Host operator runs `alan remote pair` to mint a fresh one-time QR token.
  action hostMintFreshToken: bool = all {
    not(hostTokenFresh),
    phase' = phase,
    transportState' = transportState,
    pairedHostPresent' = pairedHostPresent,
    workstreamsLoaded' = workstreamsLoaded,
    settingsOpen' = settingsOpen,
    scanButtonDisabled' = scanButtonDisabled,
    statusBanner' = statusBanner,
    activeScans' = activeScans,
    hostTokenFresh' = true,
  }

  // User taps "Scan QR Code" while idle; guarded against duplicate in-flight scans.
  action tapScanQr: bool = all {
    settingsOpen,
    phase == "Idle",
    not(scanButtonDisabled),
    phase' = "Scanning",
    transportState' = transportState,
    pairedHostPresent' = pairedHostPresent,
    workstreamsLoaded' = workstreamsLoaded,
    settingsOpen' = true,
    scanButtonDisabled' = true,
    statusBanner' = statusBanner,
    activeScans' = activeScans + 1,
    hostTokenFresh' = hostTokenFresh,
  }

  // Duplicate tap while a scan/pair/connect is already in flight is a strict no-op.
  action tapScanQrDuplicateIgnored: bool = all {
    phase != "Idle",
    phase' = phase,
    transportState' = transportState,
    pairedHostPresent' = pairedHostPresent,
    workstreamsLoaded' = workstreamsLoaded,
    settingsOpen' = settingsOpen,
    scanButtonDisabled' = scanButtonDisabled,
    statusBanner' = statusBanner,
    activeScans' = activeScans,
    hostTokenFresh' = hostTokenFresh,
  }

  // User taps Cancel in the AVFoundation camera scanner -> silent dismissal, no error banner.
  action qrScanCancelled: bool = all {
    phase == "Scanning",
    phase' = "Idle",
    transportState' = transportState,
    pairedHostPresent' = pairedHostPresent,
    workstreamsLoaded' = workstreamsLoaded,
    settingsOpen' = settingsOpen,
    scanButtonDisabled' = false,
    statusBanner' = "",
    activeScans' = activeScans - 1,
    hostTokenFresh' = hostTokenFresh,
  }

  // Camera scanner decodes a QR payload -> immediately publishes Connecting ("Pairing with host...").
  action qrScanDecoded: bool = all {
    phase == "Scanning",
    phase' = "Pairing",
    transportState' = "Connecting",
    pairedHostPresent' = pairedHostPresent,
    workstreamsLoaded' = workstreamsLoaded,
    settingsOpen' = settingsOpen,
    scanButtonDisabled' = true,
    statusBanner' = "Pairing with host...",
    activeScans' = activeScans - 1,
    hostTokenFresh' = hostTokenFresh,
  }

  // Iroh `alan/pair/1` succeeds with a fresh one-time token -> consumes token, saves host,
  // and immediately enters Connecting phase before `attach`.
  action pairSuccess: bool = all {
    phase == "Pairing",
    hostTokenFresh,
    phase' = "Connecting",
    transportState' = "Connecting",
    pairedHostPresent' = true,
    workstreamsLoaded' = false,
    settingsOpen' = settingsOpen,
    scanButtonDisabled' = true,
    statusBanner' = "Paired. Connecting...",
    activeScans' = activeScans,
    hostTokenFresh' = false,
  }

  // Mirrors `should_auto_dismiss_host_settings` in apps/alan-ios/src/lib.rs:
  // Settings auto-dismisses ONLY when transitioning out of Connecting into Connected
  // with an empty statusBanner (genuine connect success, NOT failed re-pairing that
  // restores a prior live connection alongside an error banner).
  pure def nextSettingsOpen(
    wasConnecting: bool,
    currentlyOpen: bool,
    nextTransport: str,
    nextBanner: str
  ): bool = {
    if (wasConnecting and currentlyOpen and nextTransport == "Connected" and nextBanner == "") {
      false
    } else {
      currentlyOpen
    }
  }

  // Iroh `alan/pair/1` fails (e.g. token already used/expired or unreachable host).
  // If a prior live connection existed (`workstreamsLoaded`), preserve `Connected` instead
  // of falsely marking the active host Offline, and keep Settings open with the error banner.
  action pairFailure: bool = all {
    phase == "Pairing",
    val nextTransport = if (workstreamsLoaded) {
      "Connected"
    } else if (pairedHostPresent) {
      "Offline"
    } else {
      "Disconnected"
    }
    val nextBanner = "Pairing QR code expired or already used."
    all {
      phase' = "Idle",
      transportState' = nextTransport,
      pairedHostPresent' = pairedHostPresent,
      workstreamsLoaded' = workstreamsLoaded,
      settingsOpen' = nextSettingsOpen(
        transportState == "Connecting",
        settingsOpen,
        nextTransport,
        nextBanner
      ),
      scanButtonDisabled' = false,
      statusBanner' = nextBanner,
      activeScans' = activeScans,
      hostTokenFresh' = hostTokenFresh,
    },
  }

  // Iroh `alan/ap/1` attach + initial refresh succeeds -> Connected, workstreams loaded,
  // status cleared, and Settings sheet auto-dismisses so user lands directly on Home.
  action attachSuccess: bool = all {
    phase == "Connecting",
    pairedHostPresent,
    phase' = "Idle",
    transportState' = "Connected",
    pairedHostPresent' = true,
    workstreamsLoaded' = true,
    settingsOpen' = nextSettingsOpen(
      transportState == "Connecting",
      settingsOpen,
      "Connected",
      ""
    ),
    scanButtonDisabled' = false,
    statusBanner' = "",
    activeScans' = activeScans,
    hostTokenFresh' = hostTokenFresh,
  }

  // Iroh `alan/ap/1` attach fails -> preserves pairedHostPresent so Reconnect works without re-scanning.
  action attachFailure: bool = all {
    phase == "Connecting",
    pairedHostPresent,
    phase' = "Idle",
    transportState' = "Offline",
    pairedHostPresent' = true,
    workstreamsLoaded' = false,
    settingsOpen' = settingsOpen,
    scanButtonDisabled' = false,
    statusBanner' = "Host did not respond in time.",
    activeScans' = activeScans,
    hostTokenFresh' = hostTokenFresh,
  }

  // User taps "Reconnect to <host>" in Settings while Offline (no need to delete or relaunch).
  action tapReconnect: bool = all {
    settingsOpen,
    phase == "Idle",
    pairedHostPresent,
    transportState == "Offline",
    phase' = "Connecting",
    transportState' = "Connecting",
    pairedHostPresent' = true,
    workstreamsLoaded' = false,
    settingsOpen' = true,
    scanButtonDisabled' = true,
    statusBanner' = "Connecting...",
    activeScans' = activeScans,
    hostTokenFresh' = hostTokenFresh,
  }

  // User taps "Disconnect Machine" in Settings -> immediately preempts any in-flight
  // Connecting/Pairing network operation, cleans up, and is ready to re-pair immediately.
  action tapDisconnect: bool = all {
    settingsOpen,
    phase != "Scanning",
    pairedHostPresent,
    phase' = "Idle",
    transportState' = "Disconnected",
    pairedHostPresent' = false,
    workstreamsLoaded' = false,
    settingsOpen' = false,
    scanButtonDisabled' = false,
    statusBanner' = "",
    activeScans' = 0,
    hostTokenFresh' = hostTokenFresh,
  }

  action step = any {
    openSettings,
    closeSettings,
    hostMintFreshToken,
    tapScanQr,
    tapScanQrDuplicateIgnored,
    qrScanCancelled,
    qrScanDecoded,
    pairSuccess,
    pairFailure,
    attachSuccess,
    attachFailure,
    tapReconnect,
    tapDisconnect,
  }

  // Safety invariants across every reachable state:
  // 1. At most one active camera scan at a time.
  val noConcurrentScanInv = activeScans >= 0 and activeScans <= 1

  // 2. Whenever pairing or connecting is in flight, UI visibly shows Connecting and disables scan CTA.
  val visibleProgressInv =
    (phase == "Pairing" or phase == "Connecting") implies (
      transportState == "Connecting" and scanButtonDisabled and statusBanner != ""
    )

  // 3. Connected state always has a paired host and loaded workstreams; when idle the scan CTA is enabled.
  val connectedConsistencyInv =
    (transportState == "Connected") implies (
      pairedHostPresent and workstreamsLoaded and (phase == "Idle" implies not(scanButtonDisabled))
    )

  // 4. Entering Connecting always clears stale workstreams until the new host attaches.
  val connectingClearsStaleWorkstreamsInv =
    (phase == "Connecting") implies (pairedHostPresent and not(workstreamsLoaded))

  // 4. Disconnected state never claims workstreams are loaded or a paired host exists.
  val disconnectedConsistencyInv =
    (transportState == "Disconnected") implies (
      not(pairedHostPresent) and not(workstreamsLoaded)
    )

  // 5. Idle state never leaves active camera scans or disabled scan buttons behind.
  val idleNotStuckInv =
    (phase == "Idle") implies (activeScans == 0 and not(scanButtonDisabled))

  val safetyInv = all {
    noConcurrentScanInv,
    visibleProgressInv,
    connectedConsistencyInv,
    connectingClearsStaleWorkstreamsInv,
    disconnectedConsistencyInv,
    idleNotStuckInv,
  }

  // Trace 1: Happy-path QR scan -> immediate Pairing -> Connecting -> Connected + auto-dismiss.
  run happyPathQrPairTest = {
    init
      .then(openSettings)
      .then(tapScanQr)
      .then(tapScanQrDuplicateIgnored)
      .then(qrScanDecoded)
      .then(all { assert(transportState == "Connecting"), assert(scanButtonDisabled), pairSuccess })
      .then(all { assert(pairedHostPresent), assert(transportState == "Connecting"), attachSuccess })
      .then(all {
        assert(transportState == "Connected"),
        assert(workstreamsLoaded),
        assert(not(settingsOpen)),
        assert(safetyInv),
        openSettings,
      })
  }

  // Trace 2: Pair succeeds, initial attach fails -> Reconnect succeeds without deleting or relaunching.
  run attachFailureThenReconnectTest = {
    init
      .then(openSettings)
      .then(tapScanQr)
      .then(qrScanDecoded)
      .then(pairSuccess)
      .then(attachFailure)
      .then(all { assert(pairedHostPresent), assert(transportState == "Offline"), tapReconnect })
      .then(attachSuccess)
      .then(all {
        assert(transportState == "Connected"),
        assert(not(settingsOpen)),
        assert(safetyInv),
        openSettings,
      })
  }

  // Trace 3: Connected -> Disconnect -> re-pair with fresh token succeeds cleanly without relaunch.
  run disconnectAndRepairWithoutRelaunchTest = {
    init
      .then(openSettings)
      .then(tapScanQr)
      .then(qrScanDecoded)
      .then(pairSuccess)
      .then(attachSuccess)
      .then(openSettings)
      .then(tapDisconnect)
      .then(hostMintFreshToken)
      .then(openSettings)
      .then(tapScanQr)
      .then(qrScanDecoded)
      .then(pairSuccess)
      .then(attachSuccess)
      .then(all {
        assert(transportState == "Connected"),
        assert(workstreamsLoaded),
        assert(not(settingsOpen)),
        assert(safetyInv),
        openSettings,
      })
  }

  // Trace 4: Cancelling QR scan leaves UI silent and ready for immediate retry.
  run cancelQrScanSilentTest = {
    init
      .then(openSettings)
      .then(tapScanQr)
      .then(qrScanCancelled)
      .then(all {
        assert(statusBanner == ""),
        assert(not(scanButtonDisabled)),
        assert(safetyInv),
        tapScanQr,
      })
  }

  // Trace 5: Disconnect immediately preempts an in-flight Connecting attempt without waiting for timeout.
  run disconnectPreemptsInFlightConnectTest = {
    init
      .then(openSettings)
      .then(tapScanQr)
      .then(qrScanDecoded)
      .then(pairSuccess)
      .then(all { assert(phase == "Connecting"), assert(pairedHostPresent), tapDisconnect })
      .then(all {
        assert(phase == "Idle"),
        assert(transportState == "Disconnected"),
        assert(not(pairedHostPresent)),
        assert(safetyInv),
        openSettings,
      })
  }

  // Trace 6: Failed re-pair while already Connected keeps Settings open with the error banner
  // and preserves the existing live connection.
  run failedRepairWhileConnectedKeepsSettingsOpenTest = {
    init
      .then(openSettings)
      .then(tapScanQr)
      .then(qrScanDecoded)
      .then(pairSuccess)
      .then(attachSuccess)
      .then(openSettings)
      .then(tapScanQr)
      .then(qrScanDecoded)
      .then(pairFailure)
      .then(all {
        assert(transportState == "Connected"),
        assert(workstreamsLoaded),
        assert(settingsOpen),
        assert(statusBanner != ""),
        assert(safetyInv),
        closeSettings,
      })
  }
}
