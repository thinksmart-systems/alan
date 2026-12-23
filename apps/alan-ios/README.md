# Alan iOS (`apps/alan-ios`)

Pure-Rust native `nsh` iOS HITE companion for Alan Anywhere (`aP` over Iroh QUIC).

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
