# Alan iOS (`apps/alan-ios`)

Pure-Rust native `nsh` iOS HITE companion for Alan Anywhere (`aP` over Iroh QUIC).

## Continue work from another device

Open Settings and choose **Scan Code to Add Machine** or **Enter Pairing Code** from
each workstation. Upgrading preserves the current pairing. While Alan is in
the foreground, Home shows status and live Agent progress for each saved
machine. Tap a machine to select it. The checkmark identifies the destination
for new tasks, history and approvals. Drafts stay with their own machine.

Home summarizes other machines while the selected machine shows interactive
Workstreams. Open a Workstream to see current external progress and controls.
Pair each machine individually. There is no account-wide discovery.

Send guides the running turn or starts one when idle. To queue a reply,
choose **… → Queue Message** in a running Workstream. Missed messages stay
visible without automatic retries. Only Home treats `!` as a direct command.

Use **Settings → External Client Access** to revoke or restore an existing
client’s write access. Revocation pauses queued work and allows the current
turn to finish. Restoring access does not resume that queue.

Returning from the background reconnects each machine independently. A
notification opens the matching saved workstation. **Forget This Machine**
removes only the selection from this phone. Revoke access on the workstation
if you also want to remove its authorization.

Use **To** on Home to choose Alan or a named live Workstream. The number
distinguishes live Workstreams with the same name. If another device replaces
the Root while you are writing, choose the destination again before sending.

Open **Alan history** for saved sessions in the current project. Use
**Current messages** to inspect recent conversation on the workstation.
For a live Workstream, open its actions menu and choose **Recent messages**.
The view shows up to 12 messages. Refresh to read new messages.

**Switch session** changes Alan for everyone connected to that workstation.
Finish drafts and pending decisions first. If the outcome is unclear, use
**Check again**. That action only checks progress. Older hosts can report
a session change without confirming which saved session was restored.

## 3-Step OTA Install via Tailscale Serve

Tailscale Serve provides a trusted HTTPS certificate on your tailnet so iOS `itms-services://` can install a signed `.ipa` straight from your Mac.

1. **Build, sign, and serve from your Mac**:
   ```bash
   apps/alan-ios/scripts/ota-tailscale.sh --build
   ```
   Or package/host an existing signed `.ipa` or `.app`:
   ```bash
   apps/alan-ios/scripts/ota-tailscale.sh --ipa /path/to/alan-ios.ipa
   apps/alan-ios/scripts/ota-tailscale.sh --app /path/to/Alan.app
   ```
   Local signing identity, matching `.mobileprovision`, Team ID, and Tailscale MagicDNS FQDN are auto-discovered when omitted (or override via `--sign-identity`, `--profile`, `--team-id`, `--ts-fqdn`).

2. **Install on iPhone**:
   Connect your iPhone to Tailscale, open the printed `https://<your-mac>.<tailnet>.ts.net/` URL in **Safari**, and tap **Install Alan**.

3. **Switch back to your regular VPN**:
   Once installed, turn off Tailscale and switch back to Surge or your regular VPN — daily Alan Anywhere usage runs directly over Iroh `aP`. Stop hosting with `tailscale serve reset`.

### Local Generation & Self-Test

```bash
apps/alan-ios/scripts/ota-tailscale.sh --ipa /path/to/alan-ios.ipa --ts-fqdn mac.example.ts.net --generate-only
bash apps/alan-ios/scripts/test-ota-tailscale.sh
```

### Push-capable builds

Use `--build --aps-environment production` with an Ad Hoc provisioning profile
that includes Push Notifications. The installer checks the selected
environment before signing. To stage a private download on a shared tailnet
node, use `--generate-only --ts-fqdn <node> --base-path /<name>` and serve
only that directory at the same URL path. Remove only that handler when done.

On attachment, iOS requests an APNs token and notification consent.
A missing entitlement, a denied prompt or an older workstation leaves the
ordinary session usable. Backgrounding suspends the transport, and returning
to the foreground reattaches the lease. See the [bridge setup](../../services/apns-wake-bridge/README.md)
to enable push on the workstation.
