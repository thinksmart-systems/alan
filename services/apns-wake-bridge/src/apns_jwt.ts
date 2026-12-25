/**
 * Stateless ES256 (ECDSA P-256 + SHA-256) APNs JWT signer using standard Web Crypto API.
 * Works identically in Cloudflare Workers and Node.js 22+ with zero external dependencies.
 */

const APNS_JWT_CACHE_TTL_SECS = 50 * 60; // Apple allows up to 60 minutes; refresh at 50m.

export interface ApnsSigningConfig {
  teamId: string;
  keyId: string;
  privateKeyPem: string;
}

interface CachedJwt {
  token: string;
  issuedAtSecs: number;
  fingerprint: string;
}

let cachedJwt: CachedJwt | null = null;

export function base64UrlEncode(bytes: Uint8Array): string {
  let binary = "";
  for (let i = 0; i < bytes.length; i += 1) {
    binary += String.fromCharCode(bytes[i]);
  }
  return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/g, "");
}

function base64Decode(raw: string): Uint8Array {
  const binary = atob(raw);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i);
  }
  return bytes;
}

export function pemToPkcs8Bytes(pem: string): Uint8Array {
  const stripped = pem
    .replace(/-----BEGIN PRIVATE KEY-----/g, "")
    .replace(/-----END PRIVATE KEY-----/g, "")
    .replace(/\s+/g, "");
  if (!stripped) {
    throw new Error("APNS_PRIVATE_KEY_P8 is empty or missing PKCS#8 PEM markers");
  }
  return base64Decode(stripped);
}

async function sha256Base64Url(input: string): Promise<string> {
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(input));
  return base64UrlEncode(new Uint8Array(digest));
}

export async function signApnsJwt(
  config: ApnsSigningConfig,
  nowMs: number = Date.now(),
): Promise<string> {
  const nowSecs = Math.floor(nowMs / 1000);
  const keyHash = await sha256Base64Url(config.privateKeyPem);
  const fingerprint = `${config.teamId}:${config.keyId}:${keyHash}`;
  if (
    cachedJwt &&
    cachedJwt.fingerprint === fingerprint &&
    nowSecs - cachedJwt.issuedAtSecs < APNS_JWT_CACHE_TTL_SECS
  ) {
    return cachedJwt.token;
  }

  const keyBytes = pemToPkcs8Bytes(config.privateKeyPem);
  const signingKey = await crypto.subtle.importKey(
    "pkcs8",
    keyBytes,
    { name: "ECDSA", namedCurve: "P-256" },
    false,
    ["sign"],
  );

  const encoder = new TextEncoder();
  const headerB64 = base64UrlEncode(
    encoder.encode(JSON.stringify({ alg: "ES256", kid: config.keyId })),
  );
  const claimsB64 = base64UrlEncode(
    encoder.encode(JSON.stringify({ iss: config.teamId, iat: nowSecs })),
  );
  const signingInput = `${headerB64}.${claimsB64}`;

  const signatureBuffer = await crypto.subtle.sign(
    { name: "ECDSA", hash: "SHA-256" },
    signingKey,
    encoder.encode(signingInput),
  );
  const signatureB64 = base64UrlEncode(new Uint8Array(signatureBuffer));
  const token = `${signingInput}.${signatureB64}`;

  cachedJwt = {
    token,
    issuedAtSecs: nowSecs,
    fingerprint,
  };
  return token;
}

export function resetApnsJwtCacheForTests(): void {
  cachedJwt = null;
}
