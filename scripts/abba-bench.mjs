#!/usr/bin/env node
// Interleaved A-B-B-A paired latency and peak-RSS benchmark gate for Layer B.
// Runs `A -> B -> B -> A` across N pairs to cancel linear thermal/load drift,
// measures wall-clock ms and peak RSS via `/usr/bin/time` (or a pluggable
// runner for tests), fails closed on regressions or failures, and emits a
// structured JSON receipt.

import fs from 'node:fs';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';

const SHELL_META_PATTERN = /[|&;<>()$`\\*?\[\]{}~\n]/;

const ENV_ASSIGNMENT_KEY = /^[A-Za-z_][A-Za-z0-9_]*$/;

export function parseCommandSpec(rawCommand) {
  const trimmed = String(rawCommand ?? '').trim();
  if (!trimmed) throw new Error('command must be non-empty');

  if (SHELL_META_PATTERN.test(trimmed)) {
    return { cmd: '/bin/sh', args: ['-c', trimmed], env: {}, usesShell: true };
  }

  const tokens = [];
  let current = '';
  let quote = null;
  let hadUnquotedEqIndex = -1;
  let tokenStarted = false;

  for (let i = 0; i < trimmed.length; i++) {
    const ch = trimmed[i];
    if (quote) {
      if (ch === quote) quote = null;
      else current += ch;
    } else if (ch === '"' || ch === "'") {
      quote = ch;
      tokenStarted = true;
    } else if (/\s/.test(ch)) {
      if (tokenStarted) {
        tokens.push({ value: current, unquotedEqIndex: hadUnquotedEqIndex });
        current = '';
        hadUnquotedEqIndex = -1;
        tokenStarted = false;
      }
    } else {
      if (ch === '=' && hadUnquotedEqIndex === -1) hadUnquotedEqIndex = current.length;
      current += ch;
      tokenStarted = true;
    }
  }
  if (quote) {
    throw new Error(`unterminated ${quote} quote in command: ${trimmed}`);
  }
  if (tokenStarted) {
    tokens.push({ value: current, unquotedEqIndex: hadUnquotedEqIndex });
  }
  if (tokens.length === 0) throw new Error('command produced zero argv tokens');

  const env = {};
  let cmdIndex = 0;
  while (cmdIndex < tokens.length) {
    const tok = tokens[cmdIndex];
    if (tok.unquotedEqIndex > 0) {
      const key = tok.value.slice(0, tok.unquotedEqIndex);
      if (ENV_ASSIGNMENT_KEY.test(key)) {
        env[key] = tok.value.slice(tok.unquotedEqIndex + 1);
        cmdIndex += 1;
        continue;
      }
    }
    break;
  }

  if (cmdIndex >= tokens.length) {
    throw new Error(`command has no executable after environment assignments: ${trimmed}`);
  }

  return {
    cmd: tokens[cmdIndex].value,
    args: tokens.slice(cmdIndex + 1).map((t) => t.value),
    env,
    usesShell: false,
  };
}

export function parsePeakRssBytes(stderrText, platform = process.platform) {
  const text = String(stderrText ?? '');
  if (platform === 'darwin') {
    const matches = [...text.matchAll(/^\s*(\d+)\s+maximum resident set size\b/gim)];
    if (matches.length === 0) return null;
    const bytes = Number(matches[matches.length - 1][1]);
    return Number.isFinite(bytes) && bytes > 0 ? bytes : null;
  }
  if (platform === 'linux') {
    const matches = [...text.matchAll(/Maximum resident set size \(kbytes\):\s*(\d+)/gi)];
    if (matches.length === 0) return null;
    const kib = Number(matches[matches.length - 1][1]);
    return Number.isFinite(kib) && kib > 0 ? kib * 1024 : null;
  }
  return null;
}

export function median(values) {
  if (!Array.isArray(values) || values.length === 0) return null;
  const sorted = [...values].sort((a, b) => a - b);
  const mid = Math.floor(sorted.length / 2);
  if (sorted.length % 2 === 1) return sorted[mid];
  return (sorted[mid - 1] + sorted[mid]) / 2;
}

function round3(value) {
  return Number.isFinite(value) ? Math.round(value * 1000) / 1000 : value;
}

function roundWallMs(value) {
  if (!Number.isFinite(value)) return value;
  const rounded = round3(value);
  return rounded > 0 ? rounded : Number(value.toFixed(6));
}

export function buildAbbaSchedule(pairs) {
  if (!Number.isInteger(pairs) || pairs < 1) {
    throw new Error(`pairs must be an integer >= 1 (got ${pairs})`);
  }
  const schedule = [];
  for (let pair = 0; pair < pairs; pair++) {
    for (let slot = 0; slot < 4; slot++) {
      const arm = slot === 0 || slot === 3 ? 'A' : 'B';
      schedule.push({ pair, slot, arm });
    }
  }
  return schedule;
}

function defaultTimeFlag(platform) {
  if (platform === 'darwin') return '-l';
  if (platform === 'linux') return '-v';
  throw new Error(`unsupported platform for /usr/bin/time RSS measurement: "${platform}"`);
}

const MAX_CAPTURED_BYTES = 16 * 1024 ** 2;
const KILL_GRACE_MS = 200;
const REAP_POLL_MS = 20;
const REAP_DEADLINE_MS = 5_000;

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function appendBounded(current, chunk, maxBytes) {
  const next = current + chunk;
  if (Buffer.byteLength(next, 'utf8') <= maxBytes) return next;
  // Preserve the tail so appended `/usr/bin/time` stderr stats are never lost.
  return next.slice(-maxBytes);
}

function signalProcessGroup(pid, signal) {
  if (!Number.isInteger(pid) || pid <= 0) return false;
  try {
    if (process.platform === 'win32') {
      process.kill(pid, signal);
    } else {
      process.kill(-pid, signal);
    }
    return true;
  } catch (err) {
    if (err && (err.code === 'ESRCH' || err.code === 'EPERM')) return false;
    throw err;
  }
}

async function waitForProcessGroupExit(pid, deadlineMs) {
  if (!Number.isInteger(pid) || pid <= 0 || process.platform === 'win32') return;
  const deadline = Date.now() + deadlineMs;
  while (Date.now() < deadline) {
    const alive = signalProcessGroup(pid, 0);
    if (!alive) return;
    signalProcessGroup(pid, 'SIGKILL');
    await sleep(REAP_POLL_MS);
  }
}

function spawnInProcessGroup(cmd, args, { cwd, env, timeoutMs, maxBuffer = MAX_CAPTURED_BYTES }) {
  return new Promise((resolve) => {
    const detached = process.platform !== 'win32';
    const startedNs = process.hrtime.bigint();
    let child;
    try {
      child = spawn(cmd, args, {
        cwd,
        env,
        detached,
        stdio: ['ignore', 'pipe', 'pipe'],
      });
    } catch (err) {
      resolve({
        status: null,
        signal: null,
        stdout: '',
        stderr: '',
        wallMs: Number(process.hrtime.bigint() - startedNs) / 1e6,
        timedOut: false,
        error: err,
      });
      return;
    }

    const pgid = child.pid;
    let stdout = '';
    let stderr = '';
    let exitWallMs = null;
    let timedOut = false;
    let spawnError = null;
    let settled = false;
    let killEscalationTimer = null;

    child.stdout?.setEncoding('utf8');
    child.stderr?.setEncoding('utf8');
    child.stdout?.on('data', (chunk) => {
      stdout = appendBounded(stdout, chunk, maxBuffer);
    });
    child.stderr?.on('data', (chunk) => {
      stderr = appendBounded(stderr, chunk, maxBuffer);
    });

    const finalize = async (status, signal) => {
      if (settled) return;
      settled = true;
      clearTimeout(timeoutTimer);
      clearTimeout(killEscalationTimer);
      if (timedOut && pgid != null) {
        signalProcessGroup(pgid, 'SIGKILL');
        await waitForProcessGroupExit(pgid, REAP_DEADLINE_MS);
      }
      const wallMs = exitWallMs ?? Number(process.hrtime.bigint() - startedNs) / 1e6;
      resolve({
        status,
        signal,
        stdout,
        stderr,
        wallMs,
        timedOut,
        error: spawnError,
      });
    };

    const timeoutTimer = setTimeout(() => {
      if (settled) return;
      timedOut = true;
      if (pgid != null) {
        signalProcessGroup(pgid, 'SIGTERM');
        killEscalationTimer = setTimeout(() => {
          signalProcessGroup(pgid, 'SIGKILL');
        }, KILL_GRACE_MS);
        killEscalationTimer.unref?.();
      }
    }, timeoutMs);
    timeoutTimer.unref?.();

    child.on('error', (err) => {
      spawnError = err;
      void finalize(null, null);
    });
    child.on('exit', () => {
      if (exitWallMs === null) {
        exitWallMs = Number(process.hrtime.bigint() - startedNs) / 1e6;
      }
    });
    child.on('close', (code, signal) => {
      void finalize(code, signal);
    });
  });
}

async function invokeSample({
  arm,
  pair,
  slot,
  rawCommand,
  cwd,
  timeoutMs,
  platform,
  timeBin,
  runner,
}) {
  if (runner) {
    const resolvedRunner = path.resolve(runner);
    const runnerArgs = [
      '--arm',
      arm,
      '--pair',
      String(pair),
      '--slot',
      String(slot),
      '--cmd',
      rawCommand,
    ];
    const execCmd =
      resolvedRunner.endsWith('.mjs') || resolvedRunner.endsWith('.js')
        ? process.execPath
        : runner;
    const execArgs =
      resolvedRunner.endsWith('.mjs') || resolvedRunner.endsWith('.js')
        ? [resolvedRunner, ...runnerArgs]
        : runnerArgs;

    const result = await spawnInProcessGroup(execCmd, execArgs, {
      cwd,
      env: process.env,
      timeoutMs,
    });
    if (result.error) {
      return {
        arm,
        pair,
        slot,
        exit_code: null,
        wall_ms: null,
        peak_rss_bytes: null,
        error: `runner spawn error: ${result.error.message}`,
      };
    }
    if (result.timedOut) {
      return {
        arm,
        pair,
        slot,
        exit_code: null,
        wall_ms: roundWallMs(result.wallMs),
        peak_rss_bytes: null,
        error: `runner timed out after ${timeoutMs}ms (process group terminated)`,
      };
    }
    if (result.status !== 0) {
      return {
        arm,
        pair,
        slot,
        exit_code: result.status,
        wall_ms: null,
        peak_rss_bytes: null,
        error: (result.stderr || result.stdout || `runner exited ${result.status}`).trim(),
      };
    }
    let payload;
    try {
      payload = JSON.parse((result.stdout ?? '').trim());
    } catch (err) {
      return {
        arm,
        pair,
        slot,
        exit_code: result.status,
        wall_ms: null,
        peak_rss_bytes: null,
        error: `invalid JSON from runner: ${err.message}`,
      };
    }
    const exitCode = payload.exit_code ?? 0;
    const wallMs = typeof payload.wall_ms === 'number' ? payload.wall_ms : null;
    const rssBytes = typeof payload.peak_rss_bytes === 'number' ? payload.peak_rss_bytes : null;
    return {
      arm,
      pair,
      slot,
      exit_code: exitCode,
      wall_ms: wallMs,
      peak_rss_bytes: rssBytes,
      error: exitCode !== 0 ? (payload.error ?? `command exited with code ${exitCode}`) : null,
    };
  }

  const parsedCmd = parseCommandSpec(rawCommand);
  const timeFlag = defaultTimeFlag(platform);
  const env = { ...process.env, ...parsedCmd.env };
  const result = await spawnInProcessGroup(timeBin, [timeFlag, parsedCmd.cmd, ...parsedCmd.args], {
    cwd,
    env,
    timeoutMs,
  });

  if (result.error) {
    return {
      arm,
      pair,
      slot,
      exit_code: null,
      wall_ms: roundWallMs(result.wallMs),
      peak_rss_bytes: null,
      error: `command execution error: ${result.error.message}`,
    };
  }

  if (result.timedOut) {
    return {
      arm,
      pair,
      slot,
      exit_code: null,
      wall_ms: roundWallMs(result.wallMs),
      peak_rss_bytes: null,
      error: `command timed out after ${timeoutMs}ms (process group terminated)`,
    };
  }

  const peakRssBytes = parsePeakRssBytes(result.stderr, platform);
  const exitCode = result.status;
  let error = null;
  if (exitCode !== 0) {
    error = `command exited with code ${exitCode}${result.signal ? ` (signal ${result.signal})` : ''}`;
  } else if (peakRssBytes === null) {
    error = `failed to parse peak RSS from ${timeBin} ${timeFlag} stderr on platform "${platform}"`;
  }

  return {
    arm,
    pair,
    slot,
    exit_code: exitCode,
    wall_ms: roundWallMs(result.wallMs),
    peak_rss_bytes: peakRssBytes,
    error,
  };
}

export function computePairedStats(samples, pairs) {
  if (!Array.isArray(samples) || samples.length === 0) {
    return { valid: false, error: 'zero samples collected' };
  }
  if (samples.length !== pairs * 4) {
    return {
      valid: false,
      error: `expected ${pairs * 4} samples for ${pairs} ABBA pair(s), got ${samples.length}`,
    };
  }

  const pairStats = [];
  const allBaseMs = [];
  const allHeadMs = [];
  const allBaseRss = [];
  const allHeadRss = [];

  for (let p = 0; p < pairs; p++) {
    const slice = samples.slice(p * 4, p * 4 + 4);
    const expectedOrder = ['A', 'B', 'B', 'A'];
    for (let s = 0; s < 4; s++) {
      if (slice[s].arm !== expectedOrder[s]) {
        return {
          valid: false,
          error: `broken ABBA ordering at pair ${p} slot ${s}: expected ${expectedOrder[s]}, got ${slice[s].arm}`,
        };
      }
      if (slice[s].exit_code !== 0 || slice[s].error) {
        return {
          valid: false,
          error: `sample failed at pair ${p} slot ${s} (${slice[s].arm}): ${slice[s].error ?? `exit ${slice[s].exit_code}`}`,
        };
      }
      if (
        typeof slice[s].wall_ms !== 'number' ||
        !Number.isFinite(slice[s].wall_ms) ||
        slice[s].wall_ms <= 0
      ) {
        return {
          valid: false,
          error: `invalid wall_ms at pair ${p} slot ${s}: ${slice[s].wall_ms}`,
        };
      }
      if (
        typeof slice[s].peak_rss_bytes !== 'number' ||
        !Number.isFinite(slice[s].peak_rss_bytes) ||
        slice[s].peak_rss_bytes <= 0
      ) {
        return {
          valid: false,
          error: `invalid peak_rss_bytes at pair ${p} slot ${s}: ${slice[s].peak_rss_bytes}`,
        };
      }
    }

    const baseMs = (slice[0].wall_ms + slice[3].wall_ms) / 2;
    const headMs = (slice[1].wall_ms + slice[2].wall_ms) / 2;
    const latencyDeltaPct = ((headMs - baseMs) / baseMs) * 100;

    const baseRss = (slice[0].peak_rss_bytes + slice[3].peak_rss_bytes) / 2;
    const headRss = (slice[1].peak_rss_bytes + slice[2].peak_rss_bytes) / 2;
    const rssDeltaPct = ((headRss - baseRss) / baseRss) * 100;

    allBaseMs.push(slice[0].wall_ms, slice[3].wall_ms);
    allHeadMs.push(slice[1].wall_ms, slice[2].wall_ms);
    allBaseRss.push(slice[0].peak_rss_bytes, slice[3].peak_rss_bytes);
    allHeadRss.push(slice[1].peak_rss_bytes, slice[2].peak_rss_bytes);

    pairStats.push({
      pair: p,
      base_ms: round3(baseMs),
      head_ms: round3(headMs),
      latency_delta_pct: round3(latencyDeltaPct),
      base_rss_bytes: Math.round(baseRss),
      head_rss_bytes: Math.round(headRss),
      rss_delta_pct: round3(rssDeltaPct),
    });
  }

  const baseMedianMs = median(pairStats.map((p) => p.base_ms));
  const headMedianMs = median(pairStats.map((p) => p.head_ms));
  const latencyDeltaPct = median(pairStats.map((p) => p.latency_delta_pct));

  const baseMedianRssBytes = median(pairStats.map((p) => p.base_rss_bytes));
  const headMedianRssBytes = median(pairStats.map((p) => p.head_rss_bytes));
  const rssDeltaPct = median(pairStats.map((p) => p.rss_delta_pct));

  return {
    valid: true,
    pair_stats: pairStats,
    summary: {
      base_median_ms: round3(baseMedianMs),
      head_median_ms: round3(headMedianMs),
      latency_delta_pct: round3(latencyDeltaPct),
      raw_base_median_ms: round3(median(allBaseMs)),
      raw_head_median_ms: round3(median(allHeadMs)),
      base_median_rss_bytes: Math.round(baseMedianRssBytes),
      head_median_rss_bytes: Math.round(headMedianRssBytes),
      rss_delta_pct: round3(rssDeltaPct),
      raw_base_median_rss_bytes: Math.round(median(allBaseRss)),
      raw_head_median_rss_bytes: Math.round(median(allHeadRss)),
    },
  };
}

export async function runAbbaBench(options) {
  const baseCmd = options.baseCmd;
  const headCmd = options.headCmd;
  if (!baseCmd || !String(baseCmd).trim()) throw new Error('--base-cmd is required');
  if (!headCmd || !String(headCmd).trim()) throw new Error('--head-cmd is required');

  const pairs = options.pairs ?? 3;
  const warmup = options.warmup ?? 0;
  const maxLatencyRegressionPct = options.maxLatencyRegressionPct ?? 10;
  const maxRssRegressionPct = options.maxRssRegressionPct ?? 10;
  const cwd = path.resolve(options.cwd ?? process.cwd());
  const timeoutMs = options.timeoutMs ?? 120_000;
  const platform = options.platform ?? process.platform;
  const timeBin = options.timeBin ?? '/usr/bin/time';
  const runner = options.runner ?? null;

  if (!Number.isInteger(pairs) || pairs < 1) {
    throw new Error(`--pairs must be an integer >= 1 (got ${pairs})`);
  }
  if (!Number.isInteger(warmup) || warmup < 0) {
    throw new Error(`--warmup must be an integer >= 0 (got ${warmup})`);
  }
  if (!Number.isFinite(maxLatencyRegressionPct) || maxLatencyRegressionPct < 0) {
    throw new Error(`--max-latency-regression-pct must be a finite number >= 0`);
  }
  if (!Number.isFinite(maxRssRegressionPct) || maxRssRegressionPct < 0) {
    throw new Error(`--max-rss-regression-pct must be a finite number >= 0`);
  }

  const execSample = options.sampleFn ?? invokeSample;

  for (let w = 0; w < warmup; w++) {
    for (const [arm, rawCommand] of [
      ['A', baseCmd],
      ['B', headCmd],
    ]) {
      const warmResult = await execSample({
        arm,
        pair: -(w + 1),
        slot: arm === 'A' ? 0 : 1,
        rawCommand,
        cwd,
        timeoutMs,
        platform,
        timeBin,
        runner,
      });
      if (warmResult.exit_code !== 0 || warmResult.error) {
        const receipt = buildFailureReceipt({
          status: 'failed_command',
          reasons: [`warmup ${w} (${arm}) failed: ${warmResult.error ?? `exit ${warmResult.exit_code}`}`],
          baseCmd,
          headCmd,
          pairs,
          warmup,
          maxLatencyRegressionPct,
          maxRssRegressionPct,
          platform,
          samples: [],
          executionOrder: [],
        });
        writeReceipt(options.receiptOut, receipt);
        return receipt;
      }
    }
  }

  const schedule = buildAbbaSchedule(pairs);
  const samples = [];
  const executionOrder = [];

  for (const step of schedule) {
    const rawCommand = step.arm === 'A' ? baseCmd : headCmd;
    const sample = await execSample({
      arm: step.arm,
      pair: step.pair,
      slot: step.slot,
      rawCommand,
      cwd,
      timeoutMs,
      platform,
      timeBin,
      runner,
    });
    samples.push(sample);
    executionOrder.push(sample.arm);

    if (sample.exit_code !== 0 || sample.error) {
      const receipt = buildFailureReceipt({
        status: 'failed_command',
        reasons: [
          `sample failed at pair ${step.pair} slot ${step.slot} (${step.arm}): ${sample.error ?? `exit ${sample.exit_code}`}`,
        ],
        baseCmd,
        headCmd,
        pairs,
        warmup,
        maxLatencyRegressionPct,
        maxRssRegressionPct,
        platform,
        samples,
        executionOrder,
      });
      writeReceipt(options.receiptOut, receipt);
      return receipt;
    }
  }

  const stats = computePairedStats(samples, pairs);
  if (!stats.valid) {
    const receipt = buildFailureReceipt({
      status: 'failed_zero_work',
      reasons: [stats.error],
      baseCmd,
      headCmd,
      pairs,
      warmup,
      maxLatencyRegressionPct,
      maxRssRegressionPct,
      platform,
      samples,
      executionOrder,
    });
    writeReceipt(options.receiptOut, receipt);
    return receipt;
  }

  const reasons = [];
  let latencyRegressed = false;
  let rssRegressed = false;

  if (
    !Number.isFinite(stats.summary.latency_delta_pct) ||
    stats.summary.latency_delta_pct > maxLatencyRegressionPct
  ) {
    latencyRegressed = true;
    reasons.push(
      `paired median latency regression ${stats.summary.latency_delta_pct}% exceeds max ${maxLatencyRegressionPct}%`,
    );
  }
  if (
    !Number.isFinite(stats.summary.rss_delta_pct) ||
    stats.summary.rss_delta_pct > maxRssRegressionPct
  ) {
    rssRegressed = true;
    reasons.push(
      `paired median peak RSS regression ${stats.summary.rss_delta_pct}% exceeds max ${maxRssRegressionPct}%`,
    );
  }

  const passed = reasons.length === 0;
  let status = 'passed';
  if (latencyRegressed && rssRegressed) status = 'failed_latency_and_rss_regression';
  else if (latencyRegressed) status = 'failed_latency_regression';
  else if (rssRegressed) status = 'failed_rss_regression';

  const receipt = {
    schema_version: 1,
    gate: 'abba-bench',
    status,
    passed,
    platform,
    base_cmd: baseCmd,
    head_cmd: headCmd,
    pairs,
    warmup,
    sample_count: samples.length,
    thresholds: {
      max_latency_regression_pct: maxLatencyRegressionPct,
      max_rss_regression_pct: maxRssRegressionPct,
    },
    execution_order: executionOrder,
    summary: stats.summary,
    pair_stats: stats.pair_stats,
    samples,
    reasons,
  };

  writeReceipt(options.receiptOut, receipt);
  return receipt;
}

function buildFailureReceipt({
  status,
  reasons,
  baseCmd,
  headCmd,
  pairs,
  warmup,
  maxLatencyRegressionPct,
  maxRssRegressionPct,
  platform,
  samples,
  executionOrder,
}) {
  return {
    schema_version: 1,
    gate: 'abba-bench',
    status,
    passed: false,
    platform,
    base_cmd: baseCmd,
    head_cmd: headCmd,
    pairs,
    warmup,
    sample_count: samples.length,
    thresholds: {
      max_latency_regression_pct: maxLatencyRegressionPct,
      max_rss_regression_pct: maxRssRegressionPct,
    },
    execution_order: executionOrder,
    summary: null,
    pair_stats: [],
    samples,
    reasons,
  };
}

function writeReceipt(receiptOut, receipt) {
  if (!receiptOut) return;
  const resolved = path.resolve(receiptOut);
  fs.mkdirSync(path.dirname(resolved), { recursive: true });
  fs.writeFileSync(resolved, JSON.stringify(receipt, null, 2) + '\n', 'utf8');
}

function parseIntArg(raw, flagName, min) {
  const n = Number(raw);
  if (!Number.isInteger(n) || n < min) {
    throw new Error(`invalid ${flagName} "${raw}": expected integer >= ${min}`);
  }
  return n;
}

function parseNonNegativeFloat(raw, flagName) {
  const n = Number(raw);
  if (!Number.isFinite(n) || n < 0) {
    throw new Error(`invalid ${flagName} "${raw}": expected finite number >= 0`);
  }
  return n;
}

function printHelp() {
  process.stdout.write(
    [
      'Usage: node scripts/abba-bench.mjs --base-cmd <cmd> --head-cmd <cmd> [options]',
      '',
      'Options:',
      '  --base-cmd <cmd>                    Baseline (A) command to benchmark',
      '  --head-cmd <cmd>                    Candidate (B) command to benchmark',
      '  --pairs <N>                         Number of A-B-B-A pairs (default: 3)',
      '  --warmup <W>                        Warmup A/B runs before timing (default: 0)',
      '  --max-latency-regression-pct <P>    Max allowed latency increase % (default: 10)',
      '  --max-rss-regression-pct <M>        Max allowed peak RSS increase % (default: 10)',
      '  --cwd <dir>                         Working directory (default: cwd)',
      '  --timeout-ms <ms>                   Per-sample timeout ms (default: 120000)',
      '  --platform <darwin|linux>           Override platform RSS parser',
      '  --time-bin <path>                   Override /usr/bin/time binary',
      '  --runner <path>                     Pluggable runner executable or .mjs script',
      '  --receipt-out <path>                Write structured JSON receipt to file',
      '  -h, --help                          Show this help',
      '',
    ].join('\n'),
  );
}

async function main(argv) {
  const { values } = parseArgs({
    args: argv,
    allowPositionals: false,
    options: {
      'base-cmd': { type: 'string' },
      'head-cmd': { type: 'string' },
      pairs: { type: 'string' },
      warmup: { type: 'string' },
      'max-latency-regression-pct': { type: 'string' },
      'max-rss-regression-pct': { type: 'string' },
      cwd: { type: 'string' },
      'timeout-ms': { type: 'string' },
      platform: { type: 'string' },
      'time-bin': { type: 'string' },
      runner: { type: 'string' },
      'receipt-out': { type: 'string' },
      help: { type: 'boolean', short: 'h', default: false },
    },
  });

  if (values.help) {
    printHelp();
    return;
  }

  const receipt = await runAbbaBench({
    baseCmd: values['base-cmd'],
    headCmd: values['head-cmd'],
    pairs: values.pairs != null ? parseIntArg(values.pairs, '--pairs', 1) : 3,
    warmup: values.warmup != null ? parseIntArg(values.warmup, '--warmup', 0) : 0,
    maxLatencyRegressionPct:
      values['max-latency-regression-pct'] != null
        ? parseNonNegativeFloat(
            values['max-latency-regression-pct'],
            '--max-latency-regression-pct',
          )
        : 10,
    maxRssRegressionPct:
      values['max-rss-regression-pct'] != null
        ? parseNonNegativeFloat(values['max-rss-regression-pct'], '--max-rss-regression-pct')
        : 10,
    cwd: values.cwd ?? process.cwd(),
    timeoutMs:
      values['timeout-ms'] != null ? parseIntArg(values['timeout-ms'], '--timeout-ms', 1) : 120_000,
    platform: values.platform ?? process.platform,
    timeBin: values['time-bin'] ?? '/usr/bin/time',
    runner: values.runner ?? null,
    receiptOut: values['receipt-out'] ?? null,
  });

  process.stdout.write(JSON.stringify(receipt, null, 2) + '\n');
  if (!receipt.passed) process.exitCode = 1;
}

function findReceiptOutArg(argv) {
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === '--receipt-out' && i + 1 < argv.length) return argv[i + 1];
    if (argv[i].startsWith('--receipt-out=')) return argv[i].slice('--receipt-out='.length);
  }
  return null;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const cliArgs = process.argv.slice(2);
  try {
    await main(cliArgs);
  } catch (err) {
    const errorReceipt = {
      schema_version: 1,
      gate: 'abba-bench',
      status: 'failed_error',
      passed: false,
      reasons: [err instanceof Error ? err.message : String(err)],
    };
    try {
      writeReceipt(findReceiptOutArg(cliArgs), errorReceipt);
    } catch {
      // Preserve primary error reporting on stdout.
    }
    process.stdout.write(JSON.stringify(errorReceipt, null, 2) + '\n');
    process.exitCode = 1;
  }
}
