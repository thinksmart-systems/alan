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

export const MAX_TRACKED_BUCKETS = 4096;

export class EphemeralRateLimiter {
  private readonly buckets = new Map<string, Bucket>();
  private readonly maxTrackedBuckets: number;
  private nextPruneAtMs = Number.POSITIVE_INFINITY;

  constructor(maxTrackedBuckets: number = MAX_TRACKED_BUCKETS) {
    if (!Number.isInteger(maxTrackedBuckets) || maxTrackedBuckets < 1) {
      throw new Error("maxTrackedBuckets must be a positive integer");
    }
    this.maxTrackedBuckets = maxTrackedBuckets;
  }

  get size(): number {
    return this.buckets.size;
  }

  async check(
    wakeSecret: string,
    maxPerWindow: number,
    windowMs: number,
    nowMs: number,
  ): Promise<RateLimitResult> {
    const key = await sha256Hex(wakeSecret);

    const existing = this.buckets.get(key);
    if (!existing || nowMs >= existing.resetAtMs) {
      if (existing) {
        this.buckets.delete(key);
      }
      if (this.buckets.size >= this.maxTrackedBuckets) {
        if (nowMs >= this.nextPruneAtMs) {
          this.pruneExpired(nowMs);
        }
        while (this.buckets.size >= this.maxTrackedBuckets) {
          const oldestKey = this.buckets.keys().next().value;
          if (oldestKey === undefined) {
            break;
          }
          this.buckets.delete(oldestKey);
        }
      }
      const resetAtMs = nowMs + windowMs;
      if (resetAtMs < this.nextPruneAtMs) {
        this.nextPruneAtMs = resetAtMs;
      }
      this.buckets.set(key, { count: 1, resetAtMs });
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
    let earliest = Number.POSITIVE_INFINITY;
    for (const [key, bucket] of this.buckets.entries()) {
      if (nowMs >= bucket.resetAtMs) {
        this.buckets.delete(key);
      } else if (bucket.resetAtMs < earliest) {
        earliest = bucket.resetAtMs;
      }
    }
    this.nextPruneAtMs = earliest;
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
