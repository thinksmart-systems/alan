// Shared, dependency-free harness utilities. Times and timeouts in seconds.
import fs from "node:fs";
import path from "node:path";
import os from "node:os";
import { createHash, randomBytes } from "node:crypto";
import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { parseArgs } from "node:util";
import assert from "node:assert/strict";
import { setTimeout as sleepMs } from "node:timers/promises";

assert.equal(typeof import.meta.main, "boolean", "Node.js 24+ required");
export const ROOT = path.resolve(import.meta.dirname, "../..");
export const read = (p) => fs.readFileSync(p, "utf8");
export const write = (p, s) => fs.writeFileSync(p, s, { mode: 0o600 });
export const json = (p) => JSON.parse(read(p));
export const save = (p, o) => write(p, JSON.stringify(o, null, 2) + "\n");
export const lines = (s) => s.split(/\r?\n/).filter(Boolean);
export const records = (p) => lines(read(p)).map((s) => JSON.parse(s));
export const sha = (data) => createHash("sha256").update(data).digest("hex");
export const hashFile = (p) => sha(fs.readFileSync(p));
export const token = (size) => randomBytes(size).toString("hex");
export const now = () => performance.now() / 1000;
export const sleep = (seconds) => sleepMs(seconds * 1000);
export const mkdir = (p) => fs.mkdirSync(p, { mode: 0o700 });
export const rm = (p) => fs.rmSync(p, { force: true, recursive: true });
export const run = (cmd, args, opts = {}) =>
  execFileSync(cmd, args, {
    encoding: "utf8",
    maxBuffer: 128 * 1024 * 1024,
    ...opts,
  });
export function cli(strings = [], flags = [], count, repeat = []) {
  const options = Object.fromEntries(
    [...strings, ...flags].map((k) => [
      k,
      {
        type: flags.includes(k) ? "boolean" : "string",
        multiple: repeat.includes(k),
      },
    ]),
  );
  const { values, positionals } = parseArgs({ options, allowPositionals: true });
  if (count !== undefined) assert.equal(positionals.length, count, `expected ${count} positional arguments`);
  return { ...values, _: positionals };
}
export async function exec(cmd, args, options = {}) {
  const p = spawn(cmd, args, { stdio: "inherit", ...options });
  const [code, signal] = await once(p, "close");
  assert.equal(code, 0, `${cmd} failed (${signal || code})`);
}
export async function scoped(work) {
  const cleanups = [];
  const defer = (fn) => cleanups.push(fn);
  try {
    return await work(defer);
  } finally {
    const errors = [];
    for (const f of cleanups.reverse())
      try {
        await f();
      } catch (err) {
        errors.push(err);
      }
    if (errors.length) throw new AggregateError(errors, "fixture cleanup");
  }
}
export function temp(defer, prefix = "alan-", dir = os.tmpdir()) {
  const p = fs.realpathSync(fs.mkdtempSync(path.join(dir, prefix)));
  defer(() => rm(p));
  return p;
}
export function bounded(promise, seconds, reason = "timeout") {
  let timer;
  return Promise.race([
    promise,
    new Promise((_, reject) => {
      timer = setTimeout(() => reject(Error(reason)), seconds * 1000);
    }),
  ]).finally(() => clearTimeout(timer));
}
export async function stop(child, timeout = 8, signal = false) {
  if (child.exitCode !== null || child.signalCode) return;
  const closed = once(child, "exit");
  if (signal) child.kill();
  else child.stdin.end();
  try {
    await bounded(closed, timeout);
  } catch {
    child.kill("SIGKILL");
    await bounded(closed, 5);
  }
}
export async function listen(defer, server) {
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  defer(async () => {
    const closing = once(server, "close");
    server.close();
    server.closeAllConnections();
    await closing;
  });
  return server.address().port;
}
export async function until(fn, seconds = 70, interval = 0.45) {
  const deadline = now() + seconds;
  while (now() < deadline) {
    try {
      const v = await fn();
      if (v) return v;
    } catch (err) {
      if (!["ENOENT", "ECONNREFUSED", "ECONNRESET"].includes(err.code) && !(err instanceof SyntaxError))
        throw err;
    }
    await sleep(interval);
  }
  throw Error("timeout waiting for fixture");
}
