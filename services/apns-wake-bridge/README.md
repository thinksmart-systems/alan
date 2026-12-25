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
