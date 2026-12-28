// Report or retire only marked, stopped Alan temporary service stores.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { isDeepStrictEqual } from 'node:util';
import { check, identity, inUse, locked, native, openPaths, sameFile } from './build_fs.mjs';

export function inspectScratch(root, apply = false, consumers = openPaths) {
  const row = { path: root };
  let fd;
  try {
    const id = identity(root);
    check(!(fs.statSync(root).mode & 0o022), 'temporary store is writable by another user');
    const marker = path.join(root, '.alan-scratch.json');
    fd = locked(marker, { create: false });
    const opened = fs.fstatSync(fd, { bigint: true });
    const raw = Buffer.alloc(4097);
    const receipt = JSON.parse(raw.toString('utf8', 0, fs.readSync(fd, raw)));
    check(
      receipt &&
        Object.keys(receipt).length === 5 &&
        receipt.version === 1 &&
        ['connection', 'package'].includes(receipt.kind) &&
        receipt.root === root &&
        isDeepStrictEqual(receipt.identity, id) &&
        Number.isInteger(receipt.pid) &&
        receipt.pid > 0 &&
        receipt.pid <= 2147483647 &&
        opened.size <= 4096n,
      'missing or invalid temporary-store ownership marker',
    );

    row.kind = receipt.kind;
    const connection = receipt.kind === 'connection';
    const allowed = connection
      ? ['connections.toml', 'connections.toml.lock']
      : ['catalog.json', 'store.lock', 'revisions', 'staging', 'leases'];
    allowed.push('.alan-scratch.json');
    const staged = connection ? /^\.tmp[A-Za-z0-9]{6}$/ : /^catalog-[0-9a-f]{32}\.tmp$/;
    for (const entry of fs.readdirSync(root, { withFileTypes: true })) {
      check(
        !entry.isSymbolicLink() && (allowed.includes(entry.name) || staged.test(entry.name)),
        'temporary store contains unclassified content',
      );
    }
    try {
      process.kill(receipt.pid, 0);
      throw new Error('owner PID is live or reused; retain the store');
    } catch (e) {
      if (e.code !== 'ESRCH') throw e;
    }
    check(!inUse(root, consumers()), 'temporary store still has an open consumer');
    check(
      isDeepStrictEqual(identity(root), id) && sameFile(opened, fs.lstatSync(marker, { bigint: true })),
      'temporary store or marker changed during inspection',
    );
    row.state = 'would-clean';
    if (apply) {
      const result = native(['remove-scratch', root, ...id.map(String)], { encoding: 'utf8' });
      check(!result.error && result.status === 0, result.stderr || 'cannot safely remove scratch');
      row.state = fs.existsSync(root) ? 'retained-or-recreated' : 'cleaned';
    }
  } catch (e) {
    row.state = 'retained';
    row.reason = e.message;
  } finally {
    if (fd !== undefined) fs.closeSync(fd);
  }
  return row;
}

export function scratchOutputs(
  apply = false,
  consumers = openPaths,
  parent = fs.realpathSync.native(os.tmpdir()),
) {
  // Skip historical PID-only stores. Cache lsof failures as well as successes.
  let cached, error;
  function scan() {
    if (error) throw error;
    try {
      return (cached ??= consumers());
    } catch (e) {
      error = e;
      throw e;
    }
  }
  return fs
    .readdirSync(parent)
    .filter((name) => name.startsWith('alan-service-scratch-'))
    .sort()
    .map((name) => inspectScratch(path.join(parent, name), apply, scan));
}
