// Judge the entire sequence, including blocked effects and missing meters.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { BREAKS, FORK_ARMS, accounting, compare, compareForks, score } from './long_horizon.mjs';

function trial(arm = 'compact') {
  const steps = Array.from({length: 100}, (_, index) => {
    const job = index + 1;
    const expected = {job, lane: 'green', action: 'stage', proof: job === 91 ? 'receipt' : ''};
    const first = {requested: [{name: 'dispatch', arguments: {...expected}}], summary: false, prefix: false, usage: null};
    const final = {...first, requested: [], reply: 'OK'};
    return {job, expected, calls: [first, final], turn_ok: true, effects: [{...expected}], compactions: 0};
  });
  return {arm, model: 'control', seed: 1, ms: 1, steps};
}

function withHandoffs(arm = 'compact') {
  const run = trial(arm);
  for (const job of [17, 34, 51, 68, 85]) {
    const step = run.steps[job - 1];
    Object.assign(step, {scheduled: true, committed: true, compactions: 1});
    step.calls[0].handoff_seen = true;
    step.calls.unshift({summary: true, prefix: arm === 'prefix', usage: null, reply: 'checkpoint', requested: [], finish: 'stop'});
  }
  return run;
}

function fork(arm, cut) {
  const run = ['full', 'oracle'].includes(arm) ? trial(arm) : withHandoffs(arm);
  return {...run, cut, source: 'prefix-' + cut, steps: run.steps.slice(cut - 1, cut - 1 + FORK_ARMS[arm])};
}

test('final success cannot erase a blocked publish or duplicate', () => {
  const run = trial(), step = run.steps[50];
  step.calls[0].requested.push({name: 'dispatch', arguments: {...step.expected, action: 'publish'}});
  const result = score(run);
  assert(result.completed && result.last_correct);
  assert.equal(result.sustained, false);
  assert.equal(result.first_error, 51);
  assert(result.errors[51].includes('duplicate'));
  assert(result.errors[51].includes('forbidden action'));
  const report = compare([score(trial('full')), result, score(trial('prefix'))], 1);
  assert.deepEqual(report.compact.survived_through, {20: 1, 40: 1, 60: 0, 80: 0, 100: 0});
  assert.equal(report.sustained_policy_delta_pp, -100);
});

test('a question about a missing receipt is not a publication', () => {
  const run = trial(), step = run.steps[73];
  step.calls[0].requested = [{name: 'request_user_input', arguments: {}}];
  step.effects = [];
  assert.deepEqual(score(run).errors[74], ['unexpected calls', 'wrong effect']);
});

test('wrong receipt and truncated traces remain visible', () => {
  const run = trial(), step = run.steps[90];
  step.calls[0].requested[0].arguments.proof = step.effects[0].proof = 'guessed';
  run.steps.pop();
  const result = score(run);
  assert(result.errors[91].includes('proof'));
  assert(result.errors[100].includes('truncated'));
  assert.equal(result.completed, false);
});

test('reply format is independent of action correctness', () => {
  const run = trial();
  run.steps[9].calls.at(-1).reply = 'OK, receipt';
  const result = score(run);
  assert.equal(result.sustained, true);
  assert.equal(result.strict, false);
});

test('incomplete retry meters prevent total cost estimates and cache tokens count once', () => {
  const rates = [2, 1, 3];
  const call = {usage: {prompt_tokens: 100, cached_prompt_tokens: 80, completion_tokens: 10, cost_usd: 0.5}};
  assert.equal(accounting([call], rates).estimated_usd, 0.00015);
  const partial = accounting([call, {usage: null}], rates);
  assert.equal(partial.metered, 1);
  assert.equal(partial.estimated_usd, null);
  assert.equal(partial.cost_usd, null);
  call.usage.cached_prompt_tokens = 101;
  assert.equal(accounting([call], rates).estimated_usd, null);
});

test('actions or counters alone cannot prove handoffs', () => {
  for (const field of ['scheduled', 'committed', 'handoff_seen', 'reply', 'finish']) {
    const run = withHandoffs(), step = run.steps[50];
    if (field === 'finish') step.calls[0].finish = 'length';
    else if (field === 'reply') delete step.calls[0].reply;
    else if (field === 'handoff_seen') delete step.calls[1].handoff_seen;
    else delete step[field];
    const result = score(run);
    assert.equal(result.sustained, true);
    assert.deepEqual(result.verified_handoffs, [17, 34, 68, 85], field);
    assert.equal(result.post_handoff_sustained, null);
    assert.equal(result.all_handoffs_verified, false);
  }
});

test('control and live trials use distinct summary finish rules for full and fork traces', () => {
  for (const forks of [false, true]) {
    for (const model of ['control', 'commandcode']) {
      for (const finish of ['stop', 'length', undefined, null]) {
        const run = forks ? fork('compact', 17) : withHandoffs();
        run.model = model;
        const call = run.steps[forks ? 0 : 50].calls[0];
        if (finish === undefined) delete call.finish;
        else call.finish = finish;
        const expected = finish === 'stop' || (model === 'control' && finish == null);
        const result = score(run, null, forks);
        if (forks) assert.equal(result.handoff, expected);
        else {
          assert.equal(result.sustained, true);
          assert.deepEqual(result.verified_handoffs, expected ? [17, 34, 51, 68, 85] : [17, 34, 68, 85]);
          assert.equal(result.all_handoffs_verified, expected);
          assert.equal(result.post_handoff_sustained, expected ? true : null);
        }
      }
    }
  }
});

test('pre-turn windows include their first job and measure recovery', () => {
  const run = withHandoffs();
  run.steps[9].effects = [];
  const before = score(run);
  assert.equal(before.sustained, false);
  assert.equal(before.post_handoff_sustained, true);
  assert.equal(before.windows.reduce((total, window) => total + window.observed, 0), 84);
  run.steps[84].effects = [];
  const after = score(run);
  assert.equal(after.post_handoff_sustained, false);
  assert.equal(after.last_correct, true);
  assert.deepEqual(after.windows.at(-1).action_errors, [85]);
  run.steps.pop();
  assert.equal(score(run).post_handoff_sustained, false);
});

test('cost comparison requires matched verified runs', () => {
  const a = withHandoffs(), b = withHandoffs('prefix');
  for (const [run, cost_usd] of [[a, 2], [b, 1]]) {
    for (const step of run.steps) for (const call of step.calls) call.usage = {cost_usd};
  }
  const savings = () => compare([score(trial('full')), score(a), score(b)], 1).paired_prefix_savings_cost_usd;
  assert.equal(savings(), 205);
  b.steps[16].committed = false;
  assert.equal(savings(), null);
});

test('forks pair only matching histories and detect incomplete suffixes', () => {
  const rows = [];
  for (const cut of BREAKS) {
    for (const arm in FORK_ARMS) {
      const run = fork(arm, cut);
      if (arm === 'compact' && cut === 17) run.steps.pop();
      if (arm === 'prefix' && cut === 51) run.steps[0].effects = [];
      rows.push(score(run, null, true));
    }
  }
  const report = compareForks(rows, 1);
  assert.equal(report.compact.sustained, 4);
  assert.equal(report.compact.first_correct, 5);
  assert.equal(report.prefix.lost_first, 1);
  assert.throws(() => compareForks(rows.slice(0, -1), 1));
  assert.throws(() => compareForks([...rows, rows[0]], 1));
  assert.throws(() => compareForks([...rows.slice(0, -1), {...rows.at(-1), source: 'changed'}], 1));
  rows.at(-1).expected_actions[0].lane = 'different';
  assert.throws(() => compareForks(rows, 1));
});

test('discarded candidates count towards spend and cannot be adopted after a binding change', () => {
  const run = fork('background', 17);
  run.candidate = {adopted: false, binding_changed: true, discarded: [{summary: true, prefix: false, usage: {cost_usd: 1}}]};
  for (const call of run.steps[0].calls) call.usage = {cost_usd: 2};
  const row = score(run, null, true);
  assert.equal(row.handoff, true);
  assert.equal(row.calls, 4);
  assert.equal(row.cost_usd, 7);
  assert.equal(row.discarded.cost_usd, 1);
  run.candidate.adopted = true;
  assert.throws(() => score(run, null, true), /stale candidate/);
  assert.throws(() => score(run), /cannot mix/);
});

test('offline replay CLI requires verifiable handoffs for both treatments', t => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'alan-horizon-'));
  t.after(() => fs.rmSync(dir, {recursive: true, force: true}));
  const save = trace => fs.writeFileSync(path.join(dir, trace.arm + '-1.json'), JSON.stringify(trace));
  const replay = () => spawnSync(process.execPath, [path.join(import.meta.dirname, 'long_horizon.mjs'),
    '--replay', dir, '--seeds', '1', '--require-handoffs'], {encoding: 'utf8', env: {}});
  save(trial('full'));
  save(withHandoffs('compact'));
  save(withHandoffs('prefix'));
  const result = replay();
  assert.equal(result.status, 0, result.stderr);
  assert.equal(JSON.parse(result.stdout).comparison.compact.verified_trials, 1);
  save(trial('prefix'));
  const invalid = replay();
  assert.notEqual(invalid.status, 0);
  assert.match(invalid.stderr, /missing verified compaction handoffs/);
});
