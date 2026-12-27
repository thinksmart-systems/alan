# Alan APNs Wake Bridge

Zero-account, stateless, content-free APNs wake bridge for Alan Anywhere (ADR-0072 M3).

## Design & Security Invariants

- **Zero accounts, zero storage**: No KV, D1, R2, Durable Objects, or database bindings.
- **Zero plaintext**: Strictly allowlists `{ apns_token, peer_id, request_id, kind, apns_environment? }` and rejects any extra fields fail-closed. Always delivers the fixed generic title `"Action needed in Alan"` plus opaque handles (`peer_id`, `request_id`).
- **Stateless device-bound capability auth**: Every `POST /v1/wake` bearer token (`wk1.<nonce>.<hmac>`) is verified in constant time against `HMAC-SHA256(WAKE_BRIDGE_HMAC_SECRET, "wk1:" + nonce + ":" + apns_token.toLowerCase())` before forwarding to APNs. Arbitrary bearer strings and tokens minted for a different `apns_token` are rejected with `401`.
- **Ephemeral per-device rate limiting**: Per-`SHA-256(apns_token)` in-memory rate-limit buckets only (never keyed on caller-selected strings); never persists or logs `wake_secret` or `apns_token`.

## Local Tests

Requires Node.js 22+ (zero external runtime dependencies):

```bash
node --test test/worker.test.ts
```

## Deployment (Cloudflare Workers)

Configure Apple Push signing secrets and the stateless capability/registration secrets once:

```bash
wrangler secret put APNS_TEAM_ID
wrangler secret put APNS_KEY_ID
wrangler secret put APNS_PRIVATE_KEY_P8
wrangler secret put WAKE_BRIDGE_HMAC_SECRET
wrangler secret put WAKE_BRIDGE_REGISTER_SECRET
wrangler deploy
```

### Production checks

The checked-in Worker uses the custom domain `wake.alan.thinksmart.systems`.
`GET /healthz` checks reachability. `GET /readyz` returns 503 until the provider
and registration settings are present. A 200 response only confirms the
settings exist. Verify delivery separately on an opted-in iPhone.

The workstation must opt in with `wake_notifications_enabled` in its Host
Store remote configuration. Supply the same registration credential as
`WAKE_BRIDGE_REGISTER_SECRET` through `ALAN_WAKE_REGISTER_SECRET_FILE`
(an absolute, owner-only credential) or `ALAN_WAKE_REGISTER_SECRET`.
For a systemd system service, use `LoadCredentialEncrypted=alan-wake-register:<encrypted-file>`
and set `ALAN_WAKE_REGISTER_SECRET_FILE=%d/alan-wake-register`. The root-owned
credential may report mode 0440 inside that unit's credential mount.
Keep the bridge HMAC and Apple signing key exclusively on the Worker.

An attached, paired `owner_mobile` device registers its APNs token on a separate
`wake-register` stream on the authenticated connection. The workstation
requests a device-bound capability from the built-in bridge and updates
the existing pairing. This also handles upgrades and changed device tokens.
Custom bridges require their own provisioning. No registration credential
is needed in the app, QR code or OTA package.

An Ad Hoc install requires a production profile for `systems.thinksmart.alan.ios`
and a production APNs key for the same topic. To verify a notification, keep
the app in the background, create a test request requiring attention, then
open the generic notification. Check the corresponding request on the device
and verify the original session resumes without replaying any decisions.
