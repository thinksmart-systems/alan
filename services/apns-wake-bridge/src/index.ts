/**
 * Zero-account, stateless, content-free APNs wake bridge for Alan Anywhere (ADR-0072 M3).
 *
 * Security invariants:
 * - Zero persistent storage (no user accounts, no KV/D1/R2, no device directory).
 * - Strict allowlist of JSON request fields; rejects any plaintext prompt/diff/path fields fail-closed.
 * - Always emits the fixed generic APNs alert title "Action needed in Alan" plus opaque handles only.
 * - Never logs or echoes `apns_token` or `wake_secret`.
 */

import { base64UrlEncode, signApnsJwt } from "./apns_jwt.ts";
import { EphemeralRateLimiter } from "./rate_limit.ts";

export const WAKE_GENERIC_TITLE = "Action needed in Alan";

const MAX_REQUEST_BYTES = 1024;
const DEFAULT_RATE_LIMIT_MAX = 12;
const DEFAULT_RATE_LIMIT_WINDOW_SECS = 60;

const ALLOWED_KEYS = new Set([
  "apns_token",
  "peer_id",
  "request_id",
  "kind",
  "apns_environment",
]);

const APNS_TOKEN_RE = /^[0-9a-fA-F]{64,256}$/;
const OPAQUE_ID_RE = /^[A-Za-z0-9._:-]{1,128}$/;
const WAKE_SECRET_RE = /^[\x21-\x7e]{32,256}$/;

export interface WakeBridgeEnv {
  APNS_TEAM_ID: string;
  APNS_KEY_ID: string;
  APNS_PRIVATE_KEY_P8: string;
  APNS_BUNDLE_ID: string;
  /** Bridge-owned HMAC-SHA256 secret binding each `wake_secret` capability token to a specific `apns_token`. */
  WAKE_BRIDGE_HMAC_SECRET: string;
  /** App-registration bearer secret required by `POST /v1/register` to mint a device-bound `wake_secret`. */
  WAKE_BRIDGE_REGISTER_SECRET?: string;
  WAKE_RATE_LIMIT_MAX_PER_WINDOW?: string;
  WAKE_RATE_LIMIT_WINDOW_SECS?: string;
}

export interface ValidatedWakeRequest {
  apns_token: string;
  peer_id: string;
  request_id: string;
  kind: "yield" | "proposal";
  apns_environment: "production" | "sandbox";
}

export interface WorkerDeps {
  fetchImpl?: typeof fetch;
  now?: () => number;
  rateLimiter?: EphemeralRateLimiter;
}

export function buildContentFreeApnsPayload(req: ValidatedWakeRequest) {
  return {
    aps: {
      alert: {
        title: WAKE_GENERIC_TITLE,
      },
      sound: "default",
      "interruption-level": "time-sensitive",
      "mutable-content": 0,
    },
    alan: {
      version: 1,
      kind: req.kind,
      peer_id: req.peer_id,
      request_id: req.request_id,
    },
  };
}

export function validateWakePayload(raw: unknown): { ok: true; value: ValidatedWakeRequest } | { ok: false; error: string } {
  if (typeof raw !== "object" || raw === null || Array.isArray(raw)) {
    return { ok: false, error: "request body must be a JSON object" };
  }
  const obj = raw as Record<string, unknown>;
  for (const key of Object.keys(obj)) {
    if (!ALLOWED_KEYS.has(key)) {
      return {
        ok: false,
        error: `unexpected field "${key}" rejected: wake bridge accepts content-free handles only`,
      };
    }
  }

  const apnsToken = obj.apns_token;
  if (typeof apnsToken !== "string" || !APNS_TOKEN_RE.test(apnsToken)) {
    return { ok: false, error: "invalid apns_token" };
  }

  const peerId = obj.peer_id;
  if (typeof peerId !== "string" || !OPAQUE_ID_RE.test(peerId)) {
    return { ok: false, error: "invalid opaque peer_id" };
  }

  const requestId = obj.request_id;
  if (typeof requestId !== "string" || !OPAQUE_ID_RE.test(requestId)) {
    return { ok: false, error: "invalid opaque request_id" };
  }

  const kind = obj.kind;
  if (kind !== "yield" && kind !== "proposal") {
    return { ok: false, error: "kind must be 'yield' or 'proposal'" };
  }

  const envField = obj.apns_environment;
  let apnsEnvironment: "production" | "sandbox" = "production";
  if (envField !== undefined) {
    if (envField !== "production" && envField !== "sandbox") {
      return { ok: false, error: "apns_environment must be 'production' or 'sandbox'" };
    }
    apnsEnvironment = envField;
  }

  return {
    ok: true,
    value: {
      apns_token: apnsToken,
      peer_id: peerId,
      request_id: requestId,
      kind,
      apns_environment: apnsEnvironment,
    },
  };
}

const CAPABILITY_PREFIX = "wk1";
const NONCE_RE = /^[A-Za-z0-9_-]{16,64}$/;
const B64URL_MAC_RE = /^[A-Za-z0-9_-]{43}$/;

function base64UrlDecodeBytes(encoded: string): Uint8Array | null {
  try {
    const padded = encoded
      .replace(/-/g, "+")
      .replace(/_/g, "/")
      .padEnd(Math.ceil(encoded.length / 4) * 4, "=");
    const binary = atob(padded);
    const out = new Uint8Array(binary.length);
    for (let i = 0; i < binary.length; i += 1) {
      out[i] = binary.charCodeAt(i);
    }
    return out;
  } catch {
    return null;
  }
}

async function importHmacKey(secret: string, usages: KeyUsage[]): Promise<CryptoKey> {
  return crypto.subtle.importKey(
    "raw",
    new TextEncoder().encode(secret),
    { name: "HMAC", hash: "SHA-256" },
    false,
    usages,
  );
}

/**
 * Mint a stateless HMAC-SHA256 wake capability token bound to a specific `apns_token`:
 * `wk1.<nonce>.<base64url(HMAC-SHA256(bridgeSecret, "wk1:" + nonce + ":" + apnsToken.toLowerCase()))>`.
 */
export async function mintWakeCapabilityToken(
  apnsToken: string,
  bridgeHmacSecret: string,
  nonce?: string,
): Promise<string> {
  if (!APNS_TOKEN_RE.test(apnsToken)) {
    throw new Error("invalid apns_token");
  }
  if (!bridgeHmacSecret || bridgeHmacSecret.length < 32) {
    throw new Error("WAKE_BRIDGE_HMAC_SECRET must be at least 32 characters");
  }
  const effectiveNonce =
    nonce ??
    base64UrlEncode(crypto.getRandomValues(new Uint8Array(12)));
  if (!NONCE_RE.test(effectiveNonce)) {
    throw new Error("invalid wake capability nonce");
  }
  const key = await importHmacKey(bridgeHmacSecret, ["sign"]);
  const message = new TextEncoder().encode(
    `${CAPABILITY_PREFIX}:${effectiveNonce}:${apnsToken.toLowerCase()}`,
  );
  const sig = new Uint8Array(await crypto.subtle.sign("HMAC", key, message));
  return `${CAPABILITY_PREFIX}.${effectiveNonce}.${base64UrlEncode(sig)}`;
}

/**
 * Verify in constant time (via Web Crypto `crypto.subtle.verify`) that `wakeSecret`
 * is an authentic bridge-minted capability bound to `apnsToken`.
 */
export async function verifyWakeCapabilityToken(
  wakeSecret: string,
  apnsToken: string,
  bridgeHmacSecret: string,
): Promise<boolean> {
  if (!bridgeHmacSecret || bridgeHmacSecret.length < 32) {
    return false;
  }
  const parts = wakeSecret.split(".");
  if (parts.length !== 3 || parts[0] !== CAPABILITY_PREFIX) {
    return false;
  }
  const [, nonce, macB64] = parts;
  if (!NONCE_RE.test(nonce) || !B64URL_MAC_RE.test(macB64)) {
    return false;
  }
  const macBytes = base64UrlDecodeBytes(macB64);
  if (!macBytes || macBytes.byteLength !== 32) {
    return false;
  }
  const key = await importHmacKey(bridgeHmacSecret, ["verify"]);
  const message = new TextEncoder().encode(
    `${CAPABILITY_PREFIX}:${nonce}:${apnsToken.toLowerCase()}`,
  );
  return crypto.subtle.verify("HMAC", key, macBytes, message);
}

function extractWakeSecret(request: Request): string | null {
  const auth = request.headers.get("authorization");
  if (!auth) {
    return null;
  }
  const match = /^Bearer\s+(.+)$/i.exec(auth.trim());
  if (!match) {
    return null;
  }
  const candidate = match[1].trim();
  if (!WAKE_SECRET_RE.test(candidate)) {
    return null;
  }
  return candidate;
}

export async function readBoundedBody(
  request: Request,
  maxBytes: number,
): Promise<Uint8Array | null> {
  const contentLength = request.headers.get("content-length");
  if (contentLength !== null) {
    const trimmed = contentLength.trim();
    if (!/^\d+$/.test(trimmed)) {
      return null;
    }
    const declared = Number(trimmed);
    if (!Number.isSafeInteger(declared) || declared === 0 || declared > maxBytes) {
      return null;
    }
  }

  if (!request.body) {
    return null;
  }

  const reader = request.body.getReader();
  const chunks: Uint8Array[] = [];
  let total = 0;
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) {
        break;
      }
      if (!value || value.byteLength === 0) {
        continue;
      }
      total += value.byteLength;
      if (total > maxBytes) {
        await reader.cancel();
        return null;
      }
      chunks.push(value);
    }
  } finally {
    reader.releaseLock();
  }

  if (total === 0) {
    return null;
  }
  const combined = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    combined.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return combined;
}

function jsonResponse(body: Record<string, unknown>, status: number, extraHeaders?: Record<string, string>): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: {
      "content-type": "application/json; charset=utf-8",
      "cache-control": "no-store",
      ...extraHeaders,
    },
  });
}

async function timingSafeEqualStrings(a: string, b: string): Promise<boolean> {
  const enc = new TextEncoder();
  const [da, db] = await Promise.all([
    crypto.subtle.digest("SHA-256", enc.encode(a)),
    crypto.subtle.digest("SHA-256", enc.encode(b)),
  ]);
  const ba = new Uint8Array(da);
  const bb = new Uint8Array(db);
  let diff = 0;
  for (let i = 0; i < ba.length; i += 1) {
    diff |= ba[i] ^ bb[i];
  }
  return diff === 0;
}

export function createWorker(deps: WorkerDeps = {}) {
  const fetchImpl = deps.fetchImpl ?? fetch;
  const now = deps.now ?? (() => Date.now());
  const rateLimiter = deps.rateLimiter ?? new EphemeralRateLimiter();

  return {
    async fetch(request: Request, env: WakeBridgeEnv): Promise<Response> {
      const url = new URL(request.url);

      if (request.method === "GET" && url.pathname === "/healthz") {
        return jsonResponse({ ok: true, stateless: true }, 200);
      }

      // Checks configuration only. Delivery still needs a real, opted-in device.
      if (request.method === "GET" && url.pathname === "/readyz") {
        const configured = Boolean(
          env.APNS_TEAM_ID && env.APNS_KEY_ID && env.APNS_PRIVATE_KEY_P8 && env.APNS_BUNDLE_ID &&
          env.WAKE_BRIDGE_HMAC_SECRET?.length >= 32 &&
          (env.WAKE_BRIDGE_REGISTER_SECRET?.length ?? 0) >= 32
        );
        return jsonResponse({ configured }, configured ? 200 : 503);
      }

      if (request.method === "POST" && url.pathname === "/v1/register") {
        if (
          !env.WAKE_BRIDGE_HMAC_SECRET ||
          env.WAKE_BRIDGE_HMAC_SECRET.length < 32 ||
          !env.WAKE_BRIDGE_REGISTER_SECRET ||
          env.WAKE_BRIDGE_REGISTER_SECRET.length < 32
        ) {
          return jsonResponse({ error: "bridge_misconfigured" }, 500);
        }
        const supplied = extractWakeSecret(request);
        if (!supplied || !(await timingSafeEqualStrings(supplied, env.WAKE_BRIDGE_REGISTER_SECRET))) {
          return jsonResponse({ error: "unauthorized" }, 401);
        }
        const rawBytes = await readBoundedBody(request, MAX_REQUEST_BYTES);
        if (!rawBytes) {
          return jsonResponse({ error: "payload_too_large_or_empty" }, 413);
        }
        let parsed: unknown;
        try {
          parsed = JSON.parse(new TextDecoder().decode(rawBytes));
        } catch {
          return jsonResponse({ error: "invalid_json" }, 400);
        }
        if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
          return jsonResponse({ error: "request body must be a JSON object" }, 400);
        }
        const obj = parsed as Record<string, unknown>;
        const keys = Object.keys(obj);
        if (keys.length !== 1 || keys[0] !== "apns_token") {
          return jsonResponse({ error: "register accepts only { apns_token }" }, 400);
        }
        const apnsToken = obj.apns_token;
        if (typeof apnsToken !== "string" || !APNS_TOKEN_RE.test(apnsToken)) {
          return jsonResponse({ error: "invalid apns_token" }, 400);
        }
        const limit = await rateLimiter.check(
          `reg:${apnsToken.toLowerCase()}`,
          DEFAULT_RATE_LIMIT_MAX,
          DEFAULT_RATE_LIMIT_WINDOW_SECS * 1000,
          now(),
        );
        if (!limit.allowed) {
          return jsonResponse(
            { error: "rate_limited" },
            429,
            { "retry-after": String(limit.retryAfterSecs) },
          );
        }
        const wakeSecret = await mintWakeCapabilityToken(apnsToken, env.WAKE_BRIDGE_HMAC_SECRET);
        return jsonResponse({ wake_secret: wakeSecret }, 200);
      }

      if (request.method !== "POST" || url.pathname !== "/v1/wake") {
        return jsonResponse({ error: "not_found" }, 404);
      }

      const wakeSecret = extractWakeSecret(request);
      if (!wakeSecret) {
        return jsonResponse({ error: "unauthorized" }, 401);
      }

      const rawBytes = await readBoundedBody(request, MAX_REQUEST_BYTES);
      if (!rawBytes) {
        return jsonResponse({ error: "payload_too_large_or_empty" }, 413);
      }

      let parsedBody: unknown;
      try {
        parsedBody = JSON.parse(new TextDecoder().decode(rawBytes));
      } catch {
        return jsonResponse({ error: "invalid_json" }, 400);
      }

      const validated = validateWakePayload(parsedBody);
      if (!validated.ok) {
        return jsonResponse({ error: validated.error }, 400);
      }

      if (
        !env.APNS_TEAM_ID ||
        !env.APNS_KEY_ID ||
        !env.APNS_PRIVATE_KEY_P8 ||
        !env.APNS_BUNDLE_ID ||
        !env.WAKE_BRIDGE_HMAC_SECRET ||
        env.WAKE_BRIDGE_HMAC_SECRET.length < 32
      ) {
        return jsonResponse({ error: "bridge_misconfigured" }, 500);
      }

      const authorized = await verifyWakeCapabilityToken(
        wakeSecret,
        validated.value.apns_token,
        env.WAKE_BRIDGE_HMAC_SECRET,
      );
      if (!authorized) {
        return jsonResponse({ error: "unauthorized" }, 401);
      }

      const maxPerWindow = Number.parseInt(
        env.WAKE_RATE_LIMIT_MAX_PER_WINDOW ?? `${DEFAULT_RATE_LIMIT_MAX}`,
        10,
      );
      const windowSecs = Number.parseInt(
        env.WAKE_RATE_LIMIT_WINDOW_SECS ?? `${DEFAULT_RATE_LIMIT_WINDOW_SECS}`,
        10,
      );
      // Rate-limit by the target device token (hashed inside EphemeralRateLimiter),
      // never by a caller-selected bearer string, so rotating tokens cannot bypass abuse limits.
      const limit = await rateLimiter.check(
        `apns:${validated.value.apns_token.toLowerCase()}`,
        Number.isFinite(maxPerWindow) && maxPerWindow > 0 ? maxPerWindow : DEFAULT_RATE_LIMIT_MAX,
        (Number.isFinite(windowSecs) && windowSecs > 0 ? windowSecs : DEFAULT_RATE_LIMIT_WINDOW_SECS) * 1000,
        now(),
      );
      if (!limit.allowed) {
        return jsonResponse(
          { error: "rate_limited" },
          429,
          { "retry-after": String(limit.retryAfterSecs) },
        );
      }

      let apnsJwt: string;
      try {
        apnsJwt = await signApnsJwt(
          {
            teamId: env.APNS_TEAM_ID,
            keyId: env.APNS_KEY_ID,
            privateKeyPem: env.APNS_PRIVATE_KEY_P8,
          },
          now(),
        );
      } catch {
        return jsonResponse({ error: "apns_jwt_signing_failed" }, 500);
      }

      const apnsHost =
        validated.value.apns_environment === "sandbox"
          ? "https://api.sandbox.push.apple.com"
          : "https://api.push.apple.com";
      const apnsUrl = `${apnsHost}/3/device/${validated.value.apns_token}`;
      const apnsPayload = buildContentFreeApnsPayload(validated.value);

      let apnsResp: Response;
      try {
        apnsResp = await fetchImpl(apnsUrl, {
          method: "POST",
          headers: {
            authorization: `bearer ${apnsJwt}`,
            "apns-topic": env.APNS_BUNDLE_ID,
            "apns-push-type": "alert",
            "apns-priority": "10",
            "apns-expiration": "0",
            "content-type": "application/json",
          },
          body: JSON.stringify(apnsPayload),
        });
      } catch {
        return jsonResponse({ error: "apns_upstream_unreachable" }, 502);
      }

      if (!apnsResp.ok) {
        return jsonResponse({ error: "apns_rejected", apns_status: apnsResp.status }, 502);
      }

      return jsonResponse({ accepted: true }, 202);
    },
  };
}

export default createWorker();
