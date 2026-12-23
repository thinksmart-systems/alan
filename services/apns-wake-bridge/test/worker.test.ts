import assert from "node:assert/strict";
import { describe, it, beforeEach } from "node:test";

import { resetApnsJwtCacheForTests } from "../src/apns_jwt.ts";
import {
  createWorker,
  mintWakeCapabilityToken,
  WAKE_GENERIC_TITLE,
  type WakeBridgeEnv,
} from "../src/index.ts";
import { EphemeralRateLimiter } from "../src/rate_limit.ts";

const VALID_APNS_TOKEN = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const OTHER_APNS_TOKEN = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
const BRIDGE_HMAC_SECRET = "bridge_hmac_secret_0123456789abcdef0123456789abcdef";
const VALID_PEER_ID = "abc123def4567890abc123def4567890abc123def4567890abc123def4567890";

async function generateTestKeyPair() {
  const pair = await crypto.subtle.generateKey(
    { name: "ECDSA", namedCurve: "P-256" },
    true,
    ["sign", "verify"],
  );
  const pkcs8 = new Uint8Array(await crypto.subtle.exportKey("pkcs8", pair.privateKey));
  let binary = "";
  for (let i = 0; i < pkcs8.length; i += 1) {
    binary += String.fromCharCode(pkcs8[i]);
  }
  const pem = `-----BEGIN PRIVATE KEY-----\n${btoa(binary)}\n-----END PRIVATE KEY-----`;
  return { publicKey: pair.publicKey, privateKeyPem: pem };
}

function base64UrlDecode(segment: string): Uint8Array {
  const padded = segment.replace(/-/g, "+").replace(/_/g, "/").padEnd(Math.ceil(segment.length / 4) * 4, "=");
  const binary = atob(padded);
  const out = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    out[i] = binary.charCodeAt(i);
  }
  return out;
}

describe("alan-apns-wake-bridge stateless Cloudflare Worker", () => {
  beforeEach(() => {
    resetApnsJwtCacheForTests();
  });

  it("responds to GET /healthz with stateless status", async () => {
    const worker = createWorker();
    const { privateKeyPem } = await generateTestKeyPair();
    const env: WakeBridgeEnv = {
      APNS_TEAM_ID: "TEAM123456",
      APNS_KEY_ID: "KEY1234567",
      APNS_PRIVATE_KEY_P8: privateKeyPem,
      APNS_BUNDLE_ID: "systems.thinksmart.alan.ios",
      WAKE_BRIDGE_HMAC_SECRET: BRIDGE_HMAC_SECRET,
    };

    const res = await worker.fetch(new Request("https://wake.example.com/healthz"), env);
    assert.equal(res.status, 200);
    assert.deepEqual(await res.json(), { ok: true, stateless: true });
  });

  it("signs a valid ES256 APNs JWT and forwards strictly content-free push payload", async () => {
    const { publicKey, privateKeyPem } = await generateTestKeyPair();
    const captured: Array<{ url: string; init: RequestInit }> = [];
    const nowMs = 1_766_400_000_000;

    const worker = createWorker({
      now: () => nowMs,
      fetchImpl: async (input, init) => {
        captured.push({ url: String(input), init: init ?? {} });
        return new Response(null, { status: 200 });
      },
    });

    const env: WakeBridgeEnv = {
      APNS_TEAM_ID: "TEAM123456",
      APNS_KEY_ID: "KEY1234567",
      APNS_PRIVATE_KEY_P8: privateKeyPem,
      APNS_BUNDLE_ID: "systems.thinksmart.alan.ios",
      WAKE_BRIDGE_HMAC_SECRET: BRIDGE_HMAC_SECRET,
    };

    const validWakeSecret = await mintWakeCapabilityToken(VALID_APNS_TOKEN, BRIDGE_HMAC_SECRET);
    const res = await worker.fetch(
      new Request("https://wake.example.com/v1/wake", {
        method: "POST",
        headers: {
          authorization: `Bearer ${validWakeSecret}`,
          "content-type": "application/json",
        },
        body: JSON.stringify({
          apns_token: VALID_APNS_TOKEN,
          peer_id: VALID_PEER_ID,
          request_id: "req_yield_42",
          kind: "yield",
          apns_environment: "sandbox",
        }),
      }),
      env,
    );

    assert.equal(res.status, 202);
    assert.deepEqual(await res.json(), { accepted: true });
    assert.equal(captured.length, 1);
    assert.equal(
      captured[0].url,
      `https://api.sandbox.push.apple.com/3/device/${VALID_APNS_TOKEN}`,
    );

    const headers = captured[0].init.headers as Record<string, string>;
    assert.equal(headers["apns-topic"], "systems.thinksmart.alan.ios");
    assert.equal(headers["apns-push-type"], "alert");
    assert.equal(headers["apns-priority"], "10");

    // Verify ES256 JWT cryptographically against the P-256 public key.
    const authHeader = headers.authorization;
    assert.ok(authHeader.startsWith("bearer "));
    const jwt = authHeader.slice("bearer ".length);
    const [headerB64, claimsB64, sigB64] = jwt.split(".");
    const header = JSON.parse(new TextDecoder().decode(base64UrlDecode(headerB64)));
    const claims = JSON.parse(new TextDecoder().decode(base64UrlDecode(claimsB64)));
    assert.deepEqual(header, { alg: "ES256", kid: "KEY1234567" });
    assert.deepEqual(claims, { iss: "TEAM123456", iat: Math.floor(nowMs / 1000) });

    const verified = await crypto.subtle.verify(
      { name: "ECDSA", hash: "SHA-256" },
      publicKey,
      base64UrlDecode(sigB64),
      new TextEncoder().encode(`${headerB64}.${claimsB64}`),
    );
    assert.equal(verified, true, "APNs ES256 JWT signature must verify");

    // Verify forwarded APNs body is strictly content-free and never leaks wake_secret.
    const rawBody = String(captured[0].init.body);
    assert.ok(!rawBody.includes(validWakeSecret));
    const apnsBody = JSON.parse(rawBody);
    assert.deepEqual(apnsBody, {
      aps: {
        alert: { title: WAKE_GENERIC_TITLE },
        sound: "default",
        "interruption-level": "time-sensitive",
        "mutable-content": 0,
      },
      alan: {
        version: 1,
        kind: "yield",
        peer_id: VALID_PEER_ID,
        request_id: "req_yield_42",
      },
    });
  });

  it("rejects plaintext prompt, diff, path, or unknown fields fail-closed with zero upstream calls", async () => {
    const { privateKeyPem } = await generateTestKeyPair();
    let upstreamCalls = 0;
    const worker = createWorker({
      fetchImpl: async () => {
        upstreamCalls += 1;
        return new Response(null, { status: 200 });
      },
    });
    const env: WakeBridgeEnv = {
      APNS_TEAM_ID: "TEAM123456",
      APNS_KEY_ID: "KEY1234567",
      APNS_PRIVATE_KEY_P8: privateKeyPem,
      APNS_BUNDLE_ID: "systems.thinksmart.alan.ios",
      WAKE_BRIDGE_HMAC_SECRET: BRIDGE_HMAC_SECRET,
    };

    const badPayloads = [
      {
        apns_token: VALID_APNS_TOKEN,
        peer_id: VALID_PEER_ID,
        request_id: "req_1",
        kind: "yield",
        prompt: "Delete production DB?",
      },
      {
        apns_token: VALID_APNS_TOKEN,
        peer_id: VALID_PEER_ID,
        request_id: "req_1",
        kind: "yield",
        diff: "--- a/secret.rs",
      },
      {
        apns_token: VALID_APNS_TOKEN,
        peer_id: VALID_PEER_ID,
        request_id: "/Users/morris/private/repo",
        kind: "yield",
      },
    ];

    const validWakeSecret = await mintWakeCapabilityToken(VALID_APNS_TOKEN, BRIDGE_HMAC_SECRET);
    for (const payload of badPayloads) {
      const res = await worker.fetch(
        new Request("https://wake.example.com/v1/wake", {
          method: "POST",
          headers: {
            authorization: `Bearer ${validWakeSecret}`,
            "content-type": "application/json",
          },
          body: JSON.stringify(payload),
        }),
        env,
      );
      assert.equal(res.status, 400);
    }
    assert.equal(upstreamCalls, 0);
  });

  it("enforces per-apns_token rate limiting even across rotated tokens and never echoes secrets", async () => {
    const { privateKeyPem } = await generateTestKeyPair();
    let clockMs = 1_766_400_000_000;
    const worker = createWorker({
      now: () => clockMs,
      rateLimiter: new EphemeralRateLimiter(),
      fetchImpl: async () => new Response(null, { status: 200 }),
    });
    const env: WakeBridgeEnv = {
      APNS_TEAM_ID: "TEAM123456",
      APNS_KEY_ID: "KEY1234567",
      APNS_PRIVATE_KEY_P8: privateKeyPem,
      APNS_BUNDLE_ID: "systems.thinksmart.alan.ios",
      WAKE_BRIDGE_HMAC_SECRET: BRIDGE_HMAC_SECRET,
      WAKE_RATE_LIMIT_MAX_PER_WINDOW: "2",
      WAKE_RATE_LIMIT_WINDOW_SECS: "60",
    };

    const send = (apnsToken: string, secret: string) =>
      worker.fetch(
        new Request("https://wake.example.com/v1/wake", {
          method: "POST",
          headers: {
            authorization: `Bearer ${secret}`,
            "content-type": "application/json",
          },
          body: JSON.stringify({
            apns_token: apnsToken,
            peer_id: VALID_PEER_ID,
            request_id: "prop_9",
            kind: "proposal",
          }),
        }),
        env,
      );

    const token1 = await mintWakeCapabilityToken(VALID_APNS_TOKEN, BRIDGE_HMAC_SECRET);
    const token2 = await mintWakeCapabilityToken(VALID_APNS_TOKEN, BRIDGE_HMAC_SECRET);
    const otherDeviceToken = await mintWakeCapabilityToken(OTHER_APNS_TOKEN, BRIDGE_HMAC_SECRET);

    assert.equal((await send(VALID_APNS_TOKEN, token1)).status, 202);
    assert.equal((await send(VALID_APNS_TOKEN, token1)).status, 202);

    // Rotating to a different valid token for the same apns_token MUST still hit the per-device limit.
    const limited = await send(VALID_APNS_TOKEN, token2);
    assert.equal(limited.status, 429);
    assert.ok(Number(limited.headers.get("retry-after")) >= 1);
    const limitedText = await limited.text();
    assert.ok(!limitedText.includes(token1));
    assert.ok(!limitedText.includes(token2));
    assert.ok(!limitedText.includes(VALID_APNS_TOKEN));

    // A different device's apns_token has an independent ephemeral bucket.
    assert.equal((await send(OTHER_APNS_TOKEN, otherDeviceToken)).status, 202);

    // After window elapses, original device is permitted again.
    clockMs += 61_000;
    assert.equal((await send(VALID_APNS_TOKEN, token1)).status, 202);
  });

  it("rejects arbitrary, forged, or cross-device bearer tokens with 401 and zero APNs calls", async () => {
    const { privateKeyPem } = await generateTestKeyPair();
    let upstreamCalls = 0;
    const worker = createWorker({
      fetchImpl: async () => {
        upstreamCalls += 1;
        return new Response(null, { status: 200 });
      },
    });
    const env: WakeBridgeEnv = {
      APNS_TEAM_ID: "TEAM123456",
      APNS_KEY_ID: "KEY1234567",
      APNS_PRIVATE_KEY_P8: privateKeyPem,
      APNS_BUNDLE_ID: "systems.thinksmart.alan.ios",
      WAKE_BRIDGE_HMAC_SECRET: BRIDGE_HMAC_SECRET,
    };

    const otherDeviceSecret = await mintWakeCapabilityToken(OTHER_APNS_TOKEN, BRIDGE_HMAC_SECRET);
    const badAuthHeaders = [
      "Bearer too-short",
      "Bearer arbitrary_caller_chosen_string_0123456789abcdef",
      `Bearer ${otherDeviceSecret}`,
    ];

    for (const authorization of badAuthHeaders) {
      const res = await worker.fetch(
        new Request("https://wake.example.com/v1/wake", {
          method: "POST",
          headers: {
            authorization,
            "content-type": "application/json",
          },
          body: JSON.stringify({
            apns_token: VALID_APNS_TOKEN,
            peer_id: VALID_PEER_ID,
            request_id: "req_unauth_1",
            kind: "yield",
          }),
        }),
        env,
      );
      assert.equal(res.status, 401);
    }
    assert.equal(upstreamCalls, 0);
  });

  it("provisions device-bound wake_secret via POST /v1/register that is accepted by POST /v1/wake", async () => {
    const { privateKeyPem } = await generateTestKeyPair();
    const registerSecret = "reg_secret_0123456789abcdef0123456789abcdef";
    const worker = createWorker({
      fetchImpl: async () => new Response(null, { status: 200 }),
    });
    const env: WakeBridgeEnv = {
      APNS_TEAM_ID: "TEAM123456",
      APNS_KEY_ID: "KEY1234567",
      APNS_PRIVATE_KEY_P8: privateKeyPem,
      APNS_BUNDLE_ID: "systems.thinksmart.alan.ios",
      WAKE_BRIDGE_HMAC_SECRET: BRIDGE_HMAC_SECRET,
      WAKE_BRIDGE_REGISTER_SECRET: registerSecret,
    };

    // Unauthenticated register fails closed with 401.
    const unauth = await worker.fetch(
      new Request("https://wake.example.com/v1/register", {
        method: "POST",
        headers: {
          authorization: "Bearer wrong_register_secret_0123456789abcdef",
          "content-type": "application/json",
        },
        body: JSON.stringify({ apns_token: VALID_APNS_TOKEN }),
      }),
      env,
    );
    assert.equal(unauth.status, 401);

    // Authorized register returns a wk1.<nonce>.<hmac> capability accepted by /v1/wake.
    const regResp = await worker.fetch(
      new Request("https://wake.example.com/v1/register", {
        method: "POST",
        headers: {
          authorization: `Bearer ${registerSecret}`,
          "content-type": "application/json",
        },
        body: JSON.stringify({ apns_token: VALID_APNS_TOKEN }),
      }),
      env,
    );
    assert.equal(regResp.status, 200);
    const { wake_secret: wakeSecret } = (await regResp.json()) as { wake_secret: string };
    assert.ok(wakeSecret.startsWith("wk1."));

    const wakeResp = await worker.fetch(
      new Request("https://wake.example.com/v1/wake", {
        method: "POST",
        headers: {
          authorization: `Bearer ${wakeSecret}`,
          "content-type": "application/json",
        },
        body: JSON.stringify({
          apns_token: VALID_APNS_TOKEN,
          peer_id: VALID_PEER_ID,
          request_id: "req_reg_1",
          kind: "yield",
        }),
      }),
      env,
    );
    assert.equal(wakeResp.status, 202);
  });
});
