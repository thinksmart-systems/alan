# Alan APNs Wake Bridge

Zero-account, stateless, content-free APNs wake bridge for Alan Anywhere (ADR-0072 M3).

## Design & Security Invariants

- **Zero accounts, zero storage**: No KV, D1, R2, Durable Objects, or database bindings.
- **Zero plaintext**: Strictly allowlists `{ apns_token, peer_id, request_id, kind, apns_environment? }` and rejects any extra fields fail-closed. Always delivers the fixed generic title `"Action needed in Alan"` plus opaque handles (`peer_id`, `request_id`).
- **Ephemeral rate limiting**: Per-`SHA-256(wake_secret)` in-memory rate-limit buckets only; never persists or logs `wake_secret` or `apns_token`.

## Local Tests

Requires Node.js 22+ (zero external runtime dependencies):

```bash
node --test test/worker.test.ts
```

## Deployment (Cloudflare Workers)

Configure Apple Push signing secrets once:

```bash
wrangler secret put APNS_TEAM_ID
wrangler secret put APNS_KEY_ID
wrangler secret put APNS_PRIVATE_KEY_P8
wrangler deploy
```
