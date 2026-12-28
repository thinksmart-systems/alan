import assert from 'node:assert/strict';
import { afterEach, describe, it } from 'node:test';

import worker from './index.js';

const SAMPLE_LATEST = JSON.stringify({
  schema_version: 1,
  product: 'alan',
  channel: 'stable',
  version: '0.1.15',
  tag: 'v0.1.15',
});

const SAMPLE_LATEST_NEXT = JSON.stringify({
  schema_version: 1,
  product: 'alan',
  channel: 'stable',
  version: '0.1.16',
  tag: 'v0.1.16',
});

const SAMPLE_BETA = JSON.stringify({
  schema_version: 1,
  product: 'alan',
  channel: 'beta',
  version: '0.1.16-beta.1',
  tag: 'beta',
});

function createMemoryCache() {
  const store = new Map();
  return {
    store,
    async match(request) {
      const key = `${request.method}:${request.url}`;
      const entry = store.get(key);
      return entry ? entry.clone() : undefined;
    },
    async put(request, response) {
      const key = `${request.method}:${request.url}`;
      store.set(key, response.clone());
    },
  };
}

function createWaitUntilContext() {
  const pending = [];
  return {
    waitUntil(promise) {
      pending.push(promise);
    },
    async flush() {
      await Promise.all(pending.splice(0));
    },
  };
}

const originalFetch = globalThis.fetch;
const originalCaches = globalThis.caches;
const originalDateNow = Date.now;

afterEach(() => {
  globalThis.fetch = originalFetch;
  if (originalCaches === undefined) {
    delete globalThis.caches;
  } else {
    globalThis.caches = originalCaches;
  }
  Date.now = originalDateNow;
});

function installTestEnv(fetchImpl, initialNow = 1_700_000_000_000) {
  let now = initialNow;
  const cache = createMemoryCache();
  const ctx = createWaitUntilContext();
  const calls = [];

  Date.now = () => now;
  globalThis.caches = { default: cache };
  globalThis.fetch = async (url, init) => {
    calls.push({ url: String(url), method: init?.method ?? 'GET' });
    return fetchImpl(String(url), init, calls.length);
  };

  return {
    cache,
    ctx,
    calls,
    env: { ASSETS: { fetch: async () => new Response('not found', { status: 404 }) } },
    advanceSeconds(seconds) {
      now += seconds * 1000;
    },
  };
}

describe('worker manifest caching and stale fallback', () => {
  it('caches /latest.json for 300s by canonical GET URL across query params and HEAD', async () => {
    const t = installTestEnv(async () => new Response(SAMPLE_LATEST, { status: 200 }));

    const first = await worker.fetch(new Request('https://alanworks.app/latest.json'), t.env, t.ctx);
    await t.ctx.flush();

    assert.equal(first.status, 200);
    assert.equal(first.headers.get('cache-control'), 'public, max-age=300');
    assert.equal(first.headers.get('x-cache'), 'MISS');
    assert.equal(await first.text(), SAMPLE_LATEST);
    assert.equal(t.calls.length, 1);
    assert.equal(t.calls[0].method, 'GET');

    // Query parameters should hit the same canonical cache key without calling GitHub.
    t.advanceSeconds(120);
    const second = await worker.fetch(
      new Request('https://alanworks.app/latest.json?bust=123'),
      t.env,
      t.ctx,
    );
    assert.equal(second.status, 200);
    assert.equal(second.headers.get('x-cache'), 'HIT');
    assert.equal(second.headers.get('age'), '120');
    assert.equal(await second.text(), SAMPLE_LATEST);
    assert.equal(t.calls.length, 1);

    // HEAD hits the same warm canonical cache and returns an empty body.
    const head = await worker.fetch(
      new Request('https://alanworks.app/latest.json', { method: 'HEAD' }),
      t.env,
      t.ctx,
    );
    assert.equal(head.status, 200);
    assert.equal(head.headers.get('x-cache'), 'HIT');
    assert.equal(head.headers.get('content-type'), 'application/json; charset=utf-8');
    assert.equal(await head.text(), '');
    assert.equal(t.calls.length, 1);
  });

  it('populates the canonical GET cache on a cold HEAD request', async () => {
    const t = installTestEnv(async () => new Response(SAMPLE_LATEST, { status: 200 }));

    const head = await worker.fetch(
      new Request('https://alanworks.app/latest.json', { method: 'HEAD' }),
      t.env,
      t.ctx,
    );
    await t.ctx.flush();

    assert.equal(head.status, 200);
    assert.equal(head.headers.get('x-cache'), 'MISS');
    assert.equal(await head.text(), '');
    assert.equal(t.calls.length, 1);
    assert.equal(t.calls[0].method, 'GET');

    const get = await worker.fetch(new Request('https://alanworks.app/latest.json'), t.env, t.ctx);
    assert.equal(get.status, 200);
    assert.equal(get.headers.get('x-cache'), 'HIT');
    assert.equal(await get.text(), SAMPLE_LATEST);
    assert.equal(t.calls.length, 1);
  });

  it('uses a 60s TTL for /beta.json and revalidates after expiry', async () => {
    const t = installTestEnv(async () => new Response(SAMPLE_BETA, { status: 200 }));

    const first = await worker.fetch(new Request('https://alanworks.app/beta.json'), t.env, t.ctx);
    await t.ctx.flush();
    assert.equal(first.status, 200);
    assert.equal(first.headers.get('cache-control'), 'public, max-age=60');
    assert.equal(first.headers.get('x-cache'), 'MISS');
    assert.equal(t.calls.length, 1);

    t.advanceSeconds(59);
    const warm = await worker.fetch(new Request('https://alanworks.app/beta.json'), t.env, t.ctx);
    assert.equal(warm.headers.get('x-cache'), 'HIT');
    assert.equal(t.calls.length, 1);

    t.advanceSeconds(2);
    const refreshed = await worker.fetch(new Request('https://alanworks.app/beta.json'), t.env, t.ctx);
    await t.ctx.flush();
    assert.equal(refreshed.headers.get('x-cache'), 'MISS');
    assert.equal(t.calls.length, 2);
  });

  it('falls back to stale cached manifest on GitHub 429, 5xx, and network errors, then recovers', async () => {
    let mode = 'ok';
    const t = installTestEnv(async () => {
      if (mode === 'ok') return new Response(SAMPLE_LATEST, { status: 200 });
      if (mode === 'ok-next') return new Response(SAMPLE_LATEST_NEXT, { status: 200 });
      if (mode === '429') return new Response('rate limited', { status: 429 });
      if (mode === '503') return new Response('unavailable', { status: 503 });
      throw new Error('socket hang up');
    });

    // Seed cache
    const seed = await worker.fetch(new Request('https://alanworks.app/latest.json'), t.env, t.ctx);
    await t.ctx.flush();
    assert.equal(seed.status, 200);

    // Expire fresh 300s TTL while keeping stale entry in edge cache
    t.advanceSeconds(305);

    // 429 -> serves stale manifest on GET
    mode = '429';
    const on429 = await worker.fetch(new Request('https://alanworks.app/latest.json'), t.env, t.ctx);
    assert.equal(on429.status, 200);
    assert.equal(on429.headers.get('x-cache'), 'STALE');
    assert.equal(on429.headers.get('warning'), '110 - "Response is Stale"');
    assert.equal(await on429.text(), SAMPLE_LATEST);

    // 503 -> serves stale manifest on HEAD with empty body
    mode = '503';
    const on503Head = await worker.fetch(
      new Request('https://alanworks.app/latest.json', { method: 'HEAD' }),
      t.env,
      t.ctx,
    );
    assert.equal(on503Head.status, 200);
    assert.equal(on503Head.headers.get('x-cache'), 'STALE');
    assert.equal(await on503Head.text(), '');

    // Network failure -> serves stale manifest
    mode = 'network';
    const onNetErr = await worker.fetch(new Request('https://alanworks.app/latest.json'), t.env, t.ctx);
    assert.equal(onNetErr.status, 200);
    assert.equal(onNetErr.headers.get('x-cache'), 'STALE');
    assert.equal(await onNetErr.text(), SAMPLE_LATEST);

    // Upstream recovers -> refreshes cache with new manifest
    mode = 'ok-next';
    const recovered = await worker.fetch(new Request('https://alanworks.app/latest.json'), t.env, t.ctx);
    await t.ctx.flush();
    assert.equal(recovered.status, 200);
    assert.equal(recovered.headers.get('x-cache'), 'MISS');
    assert.equal(await recovered.text(), SAMPLE_LATEST_NEXT);
  });

  it('returns 502 on cold 429, 404 on missing release, and 405 on unsupported methods', async () => {
    let status = 429;
    const t = installTestEnv(async () => new Response('err', { status }));

    const cold429 = await worker.fetch(new Request('https://alanworks.app/latest.json'), t.env, t.ctx);
    assert.equal(cold429.status, 502);
    const coldPayload = await cold429.json();
    assert.equal(coldPayload.error, 'upstream_error');
    assert.equal(coldPayload.upstream_status, 429);

    status = 404;
    const missing = await worker.fetch(new Request('https://alanworks.app/beta.json'), t.env, t.ctx);
    assert.equal(missing.status, 404);
    const missingPayload = await missing.json();
    assert.equal(missingPayload.error, 'release_not_found');

    const post = await worker.fetch(
      new Request('https://alanworks.app/latest.json', { method: 'POST' }),
      t.env,
      t.ctx,
    );
    assert.equal(post.status, 405);
    assert.equal(post.headers.get('allow'), 'GET, HEAD');
  });
});
