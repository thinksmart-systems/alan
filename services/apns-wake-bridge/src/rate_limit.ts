/**
 * Ephemeral in-memory rate limiter keyed by SHA-256(wake_secret).
 * Never stores plaintext wake_secret, APNs tokens, or account identifiers.
 */

interface Bucket {
  count: number;
  resetAtMs: number;
}

export interface RateLimitResult {
  allowed: boolean;
  retryAfterSecs: number;
}

const MAX_TRACKED_BUCKETS = 4096;

export class EphemeralRateLimiter {
  private readonly buckets = new Map<string, Bucket>();

  async check(
    wakeSecret: string,
    maxPerWindow: number,
    windowMs: number,
    nowMs: number,
  ): Promise<RateLimitResult> {
    const key = await sha256Hex(wakeSecret);

    if (this.buckets.size >= MAX_TRACKED_BUCKETS) {
      this.pruneExpired(nowMs);
    }

    const existing = this.buckets.get(key);
    if (!existing || nowMs >= existing.resetAtMs) {
      this.buckets.set(key, { count: 1, resetAtMs: nowMs + windowMs });
      return { allowed: true, retryAfterSecs: 0 };
    }

    if (existing.count >= maxPerWindow) {
      const remainingMs = Math.max(1000, existing.resetAtMs - nowMs);
      return {
        allowed: false,
        retryAfterSecs: Math.ceil(remainingMs / 1000),
      };
    }

    existing.count += 1;
    return { allowed: true, retryAfterSecs: 0 };
  }

  private pruneExpired(nowMs: number): void {
    for (const [key, bucket] of this.buckets.entries()) {
      if (nowMs >= bucket.resetAtMs) {
        this.buckets.delete(key);
      }
    }
  }
}

async function sha256Hex(input: string): Promise<string> {
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(input));
  const bytes = new Uint8Array(digest);
  let hex = "";
  for (let i = 0; i < bytes.length; i += 1) {
    hex += bytes[i].toString(16).padStart(2, "0");
  }
  return hex;
}
