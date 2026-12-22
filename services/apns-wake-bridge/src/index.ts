/**
 * Zero-account, stateless, content-free APNs wake bridge for Alan Anywhere (ADR-0072 M3).
 *
 * Security invariants:
 * - Zero persistent storage (no user accounts, no KV/D1/R2, no device directory).
 * - Strict allowlist of JSON request fields; rejects any plaintext prompt/diff/path fields fail-closed.
 * - Always emits the fixed generic APNs alert title "Action needed in Alan" plus opaque handles only.
 * - Never logs or echoes `apns_token` or `wake_secret`.
 */

import { signApnsJwt } from "./apns_jwt.ts";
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

      if (request.method !== "POST" || url.pathname !== "/v1/wake") {
        return jsonResponse({ error: "not_found" }, 404);
      }

      const wakeSecret = extractWakeSecret(request);
      if (!wakeSecret) {
        return jsonResponse({ error: "unauthorized" }, 401);
      }

      const rawBytes = new Uint8Array(await request.arrayBuffer());
      if (rawBytes.byteLength === 0 || rawBytes.byteLength > MAX_REQUEST_BYTES) {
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

      const maxPerWindow = Number.parseInt(
        env.WAKE_RATE_LIMIT_MAX_PER_WINDOW ?? `${DEFAULT_RATE_LIMIT_MAX}`,
        10,
      );
      const windowSecs = Number.parseInt(
        env.WAKE_RATE_LIMIT_WINDOW_SECS ?? `${DEFAULT_RATE_LIMIT_WINDOW_SECS}`,
        10,
      );
      const limit = await rateLimiter.check(
        wakeSecret,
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

      if (!env.APNS_TEAM_ID || !env.APNS_KEY_ID || !env.APNS_PRIVATE_KEY_P8 || !env.APNS_BUNDLE_ID) {
        return jsonResponse({ error: "bridge_misconfigured" }, 500);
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
