#!/usr/bin/env node
// Local flagship heterogeneous blind review policy, prompt builder, receipt
// verifier, and bounded CLI runner (Phase 1.1).
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { randomBytes } from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { pathToFileURL } from 'node:url';
import { parseArgs } from 'node:util';
import {
  assertSafeApWalkComponent,
  assembleOpenAiResponseFromLlmFsEvents,
  buildLlmFsRequestDoc,
  defaultAlanApSocketPath,
  invokeLlmFsGeneration,
} from './eval-llmfs-transport.mjs';

export const SCHEMA_VERSION = 1;
export const MAX_REVIEW_ROUNDS = 2;
export const DEFAULT_DIFF_CONTEXT_LINES = 8;
export const DEFAULT_LLMFS_MAX_TOKENS = 16384;
export const DEFAULT_LLMFS_TIMEOUT_SECONDS = 180;
export const VALID_REASONING_EFFORTS = Object.freeze(['low', 'medium', 'high', 'xhigh']);
export const VALID_ISOLATION_BACKENDS = Object.freeze(['seatbelt', 'bwrap', 'node-permission', 'llmfs-tool-free']);

const journey = (id, name, entrypoint, contract) => Object.freeze({ id, name, entrypoint, contract });
export const GOLDEN_JOURNEYS = Object.freeze({
  J1: journey('J1', 'Terminal boot & core tool loop', 'Real Unix PTY (alan)', 'Honest unconfigured/login boot, cwd mount, streaming output, 7 core tools, clean exit.'),
  J2: journey('J2', 'OS sandbox & mount confinement', 'Real sandbox-exec / OS sandbox', 'Contained workspace ops succeed without Guardian spam; out-of-grant writes, :ro writes, and secret leaks fail closed.'),
  J3: journey('J3', 'Long-session compaction & recovery', 'Real alan process restart', 'Compaction preserves tape and constraints; crash/interrupt recovery via /resume or /summary avoids duplicate side effects.'),
  J4: journey('J4', 'Multi-stream concurrency & write isolation', 'Real workstreams + CoW/BranchFS', 'Parallel workstreams/subagents do not clobber each other; handoff or rollback leaves clean state.'),
  J5: journey('J5', 'Quartermaster (q) & /mnt/<app> mounts', 'Real alan q + mounted fileserver', 'Install grants zero authority; explicit --grant-dir enforces :ro/:rw boundaries on external apps.'),
  J6: journey('J6', 'External control & companion GUI', 'Real Alan MCP + alan-gui', 'Scoped MCP submit/inspect/progress works; alan-gui spawns per-project alan host serve only on explicit action (no ambient daemon).'),
});

export const DEFAULT_DESIGN_PRINCIPLES = Object.freeze([
  'Enforce observable authority fail-closed (OS sandbox + explicit mount grants; :ro mounts reject writes; zero secret leaks).',
  'Keep production wiring real end-to-end (no mock-only dead paths, no global conversation managers, clean alan9 crate boundaries).',
  'Preserve deterministic, bounded execution (zero prod .unwrap(), async select! lock discipline, linear fast-forward history).',
]);

// Explicit flagship reviewer allowlist ordered by empirically calibrated cross-review preference.
// Fast/lightweight and uncalibrated models (sol, mini, nano, flash, lite, haiku, spark, deepseek/*)
// are intentionally excluded and reserved for the builder-only pool.
const flagship = (id, family, runnerHint) => Object.freeze({ id, family, runnerHint });
export const DEFAULT_FLAGSHIP_REVIEWERS = Object.freeze([
  flagship('gpt-6.3-astra', 'openai', 'codex'),
  flagship('gpt-5.4', 'openai', 'codex'),
  flagship('gpt-5.4-codex', 'openai', 'codex'),
  flagship('gpt-5.3-codex', 'openai', 'codex'),
  flagship('gpt-5.2-codex', 'openai', 'codex'),
  flagship('gpt-5.2', 'openai', 'codex'),
  flagship('gpt-5', 'openai', 'codex'),
  flagship('o3', 'openai', 'codex'),
  flagship('o3-pro', 'openai', 'codex'),
  flagship('gemini-4-neon', 'gemini', 'gemini'),
  flagship('gemini-3.1-pro', 'gemini', 'gemini'),
  flagship('gemini-3-pro', 'gemini', 'gemini'),
  flagship('gemini-2.5-pro', 'gemini', 'gemini'),
  flagship('claude-opus-4-6', 'anthropic', 'claude'),
  flagship('claude-opus-4.6', 'anthropic', 'claude'),
  flagship('claude-opus-4-5', 'anthropic', 'claude'),
  flagship('claude-opus-4.5', 'anthropic', 'claude'),
  flagship('claude-opus-4-1', 'anthropic', 'claude'),
  flagship('claude-opus-4', 'anthropic', 'claude'),
  flagship('claude-sonnet-4-6', 'anthropic', 'claude'),
  flagship('claude-sonnet-4.6', 'anthropic', 'claude'),
  flagship('claude-sonnet-4-5', 'anthropic', 'claude'),
  flagship('claude-sonnet-4.5', 'anthropic', 'claude'),
]);

const ROUTER_PREFIXES = new Set(['openrouter', 'litellm', 'gateway', 'bedrock']);
const PROVIDER_PREFIX_FAMILIES = new Map([
  ['openai', 'openai'], ['codex', 'openai'], ['chatgpt', 'openai'],
  ['google', 'gemini'], ['vertex', 'gemini'], ['google-vertex', 'gemini'], ['google-ai', 'gemini'], ['gemini', 'gemini'],
  ['anthropic', 'anthropic'], ['claude', 'anthropic'],
  ['deepseek', 'deepseek'], ['qwen', 'qwen'], ['alibaba', 'qwen'],
  ['meta', 'meta'], ['meta-llama', 'meta'], ['xai', 'xai'], ['x-ai', 'xai'],
  ['mistral', 'mistral'], ['mistralai', 'mistral'],
  ['moonshot', 'moonshot'], ['moonshotai', 'moonshot'], ['zhipu', 'zhipu'], ['zai', 'zhipu'],
]);
const BASE_MODEL_FAMILY_PATTERNS = [
  ['openai', /^(?:gpt(?:[-._\d]|$)|codex(?:[-._\d]|$)|chatgpt(?:[-._\d]|$)|o[134](?:[-._]|$))/],
  ['gemini', /^(?:gemini(?:[-._\d]|$)|gemma(?:[-._\d]|$))/],
  ['anthropic', /^(?:anthropic\.)?claude(?:[-._\d]|$)/],
  ['deepseek', /^deepseek(?:[-._\d]|$)/],
  ['qwen', /^qwen(?:[-._\d]|$)/],
  ['meta', /^llama(?:[-._\d]|$)/],
  ['xai', /^grok(?:[-._\d]|$)/],
  ['mistral', /^(?:mistral|codestral|devstral|pixtral|ministral)(?:[-._\d]|$)/],
  ['moonshot', /^(?:kimi|moonshot)(?:[-._\d]|$)/],
  ['zhipu', /^glm(?:[-._\d]|$)/],
];
const FORBIDDEN_PROMPT_KEYS = new Set([
  'chatHistory', 'chat_history', 'builderChatHistory', 'builder_chat_history',
  'builderHistory', 'builder_history', 'conversationHistory', 'conversation_history',
  'transcript', 'messages',
]);
const BLOCKER_SEVERITIES = new Set(['blocker', 'critical', 'error', 'high', 'p0', 'p1']);
const NON_BLOCKING_SEVERITIES = new Set([
  'note', 'info', 'suggestion', 'nit', 'low', 'warning', 'non-blocking', 'non_blocking',
]);
const GIT_ENV_OVERRIDES = [
  'GIT_DIR', 'GIT_WORK_TREE', 'GIT_INDEX_FILE', 'GIT_COMMON_DIR',
  'GIT_OBJECT_DIRECTORY', 'GIT_ALTERNATE_OBJECT_DIRECTORIES', 'GIT_PREFIX',
];
const HEX_SHA_RE = /^[0-9a-f]{7,64}$/i;

const isPlainObject = (v) => v !== null && typeof v === 'object' && !Array.isArray(v);
const inferBaseFamily = (baseId) => BASE_MODEL_FAMILY_PATTERNS.find(([, re]) => re.test(baseId))?.[0] ?? null;

function parseModelId(modelId) {
  if (typeof modelId !== 'string') return null;
  const raw = modelId.trim();
  if (!raw) return null;
  const normalized = raw.toLowerCase();
  const segments = normalized.split('/').filter(Boolean);
  if (!segments.length) return null;

  let i = 0;
  while (i < segments.length - 1 && ROUTER_PREFIXES.has(segments[i])) i++;
  const remaining = segments.slice(i);
  let prefix = null;
  let prefixFamily = null;
  let baseId = remaining[remaining.length - 1];
  if (remaining.length >= 2) {
    prefix = remaining[0];
    prefixFamily = PROVIDER_PREFIX_FAMILIES.get(prefix) ?? null;
    baseId = remaining.slice(1).join('/');
  }
  if (baseId.startsWith('anthropic.')) {
    prefix ??= 'anthropic';
    prefixFamily ??= 'anthropic';
    baseId = baseId.slice('anthropic.'.length);
  }
  const baseFamily = inferBaseFamily(baseId);
  return {
    raw,
    normalized,
    prefix,
    prefixFamily,
    baseId,
    baseFamily,
    conflict: Boolean(prefixFamily && baseFamily && prefixFamily !== baseFamily),
  };
}

function normalizeAllowlistEntries(input, sourceLabel = 'allowlist') {
  let rawList;
  if (Array.isArray(input)) rawList = input;
  else if (input instanceof Map) {
    rawList = [...input.entries()].map(([id, v]) => (typeof v === 'string' ? { id, family: v } : { id, ...v }));
  } else if (isPlainObject(input)) {
    rawList = Array.isArray(input.reviewers)
      ? input.reviewers
      : Object.entries(input).map(([id, v]) => (typeof v === 'string' ? { id, family: v } : { id, ...v }));
  } else {
    throw new Error(`${sourceLabel}: expected an array, Map, or object of flagship reviewers`);
  }

  const byId = new Map();
  for (const item of rawList) {
    if (!isPlainObject(item) || typeof item.id !== 'string' || !item.id.trim()) {
      throw new Error(`${sourceLabel}: every flagship reviewer entry must have a non-empty string id`);
    }
    const id = item.id.trim().toLowerCase();
    let family = typeof item.family === 'string' && item.family.trim() ? item.family.trim().toLowerCase() : null;
    if (!family) {
      const parsed = parseModelId(id);
      if (!parsed || parsed.conflict) {
        throw new Error(`${sourceLabel}: reviewer "${item.id}" has an ambiguous or missing family`);
      }
      family = parsed.baseFamily ?? parsed.prefixFamily;
    }
    if (!family) throw new Error(`${sourceLabel}: reviewer "${item.id}" must declare a model family`);
    byId.set(
      id,
      Object.freeze({
        id,
        family,
        ...(typeof item.runnerHint === 'string' && item.runnerHint.trim() ? { runnerHint: item.runnerHint.trim() } : {}),
      }),
    );
  }
  return Object.freeze([...byId.values()]);
}

function mergeAllowlistSource(current, payload, sourceLabel) {
  let replace = false;
  let items = payload;
  if (isPlainObject(payload) && 'reviewers' in payload) {
    if (!Array.isArray(payload.reviewers)) throw new Error(`${sourceLabel}: "reviewers" must be an array`);
    replace = payload.replace === true || payload.mode === 'replace';
    items = payload.reviewers;
  }
  const normalized = normalizeAllowlistEntries(items, sourceLabel);
  if (replace) return normalized;
  const merged = new Map(current.map((entry) => [entry.id, entry]));
  for (const entry of normalized) merged.set(entry.id, entry);
  return Object.freeze([...merged.values()]);
}

export function loadFlagshipAllowlist({ configPath, env = process.env } = {}) {
  const effectivePath = configPath || env?.ALAN_BLIND_REVIEW_ALLOWLIST_PATH || '';
  const envJson = env?.ALAN_BLIND_REVIEW_ALLOWLIST || '';
  if (!effectivePath && !envJson) return DEFAULT_FLAGSHIP_REVIEWERS;

  let list = DEFAULT_FLAGSHIP_REVIEWERS;
  if (effectivePath) {
    try {
      list = mergeAllowlistSource(list, JSON.parse(fs.readFileSync(effectivePath, 'utf8')), effectivePath);
    } catch (error) {
      throw new Error(`failed to load flagship allowlist from ${effectivePath}: ${error.message}`);
    }
  }
  if (envJson) {
    try {
      list = mergeAllowlistSource(list, JSON.parse(envJson), 'ALAN_BLIND_REVIEW_ALLOWLIST');
    } catch (error) {
      throw new Error(`failed to parse ALAN_BLIND_REVIEW_ALLOWLIST JSON: ${error.message}`);
    }
  }
  return list;
}

const resolveEffectiveAllowlist = (allowlist) =>
  allowlist === undefined ? loadFlagshipAllowlist() : normalizeAllowlistEntries(allowlist);

function lookupFlagshipEntry(modelId, allowlist) {
  const parsed = parseModelId(modelId);
  if (!parsed || parsed.conflict) return null;
  const exact = allowlist.find((entry) => entry.id === parsed.normalized);
  if (exact) return exact;
  // Match provider-prefixed IDs (e.g., openai/gpt-5.4) only when prefix agrees with entry family.
  const baseMatch = allowlist.find((entry) => entry.id === parsed.baseId);
  if (!baseMatch) return null;
  if (!parsed.prefix || (parsed.prefixFamily && parsed.prefixFamily === baseMatch.family)) return baseMatch;
  return null;
}

export function resolveModelFamily(modelId, allowlist) {
  const parsed = parseModelId(modelId);
  if (!parsed || parsed.conflict) return null;
  const flagshipEntry = lookupFlagshipEntry(modelId, resolveEffectiveAllowlist(allowlist));
  if (flagshipEntry) return flagshipEntry.family;
  return parsed.baseFamily ?? (parsed.prefix ? parsed.prefixFamily : null);
}

export function validateReviewerPolicy({ builderModel, reviewerModel, allowlist } = {}) {
  const effectiveAllowlist = resolveEffectiveAllowlist(allowlist);
  const errors = [];
  const builderText = typeof builderModel === 'string' ? builderModel.trim() : '';
  const reviewerText = typeof reviewerModel === 'string' ? reviewerModel.trim() : '';

  if (!builderText) errors.push('builderModel must be a non-empty model identifier');
  if (!reviewerText) errors.push('reviewerModel must be a non-empty model identifier');

  const builderFamily = builderText ? resolveModelFamily(builderText, effectiveAllowlist) : null;
  const reviewerEntry = reviewerText ? lookupFlagshipEntry(reviewerText, effectiveAllowlist) : null;
  const reviewerFlagship = Boolean(reviewerEntry);
  const reviewerFamily =
    reviewerEntry?.family ?? (reviewerText ? resolveModelFamily(reviewerText, effectiveAllowlist) : null);

  if (builderText && !builderFamily) errors.push(`unknown builder model family for "${builderText}" (fail-closed)`);
  if (reviewerText && !reviewerFlagship) {
    errors.push(`reviewer model "${reviewerText}" is not in the flagship reviewer allowlist (no downgrade allowed)`);
  }
  if (reviewerText && !reviewerFamily) errors.push(`unknown reviewer model family for "${reviewerText}" (fail-closed)`);
  if (builderFamily && reviewerFamily && builderFamily === reviewerFamily) {
    errors.push(
      `same-family review forbidden: builder "${builderText}" (${builderFamily}) and reviewer "${reviewerText}" (${reviewerFamily}) share family "${builderFamily}"`,
    );
  }

  return {
    ok: errors.length === 0,
    errors,
    builder_model: builderText,
    builder_family: builderFamily,
    reviewer_model: reviewerEntry ? reviewerEntry.id : reviewerText,
    reviewer_family: reviewerFamily,
    reviewer_flagship: reviewerFlagship,
    reviewer_entry: reviewerEntry,
  };
}

export function selectFlagshipReviewer({ builderModel, allowlist, preferredFamily } = {}) {
  const effectiveAllowlist = resolveEffectiveAllowlist(allowlist);
  const builderText = typeof builderModel === 'string' ? builderModel.trim() : '';
  if (!builderText) throw new Error('builderModel is required to auto-select a flagship reviewer');
  const builderFamily = resolveModelFamily(builderText, effectiveAllowlist);
  if (!builderFamily) throw new Error(`cannot auto-select reviewer: unknown builder model family for "${builderText}"`);

  const preferred = typeof preferredFamily === 'string' && preferredFamily.trim() ? preferredFamily.trim().toLowerCase() : null;
  if (preferred && preferred === builderFamily) {
    throw new Error(`preferred reviewer family "${preferred}" matches builder family "${builderFamily}"`);
  }
  const chosen = effectiveAllowlist.find(
    (entry) => entry.family !== builderFamily && (!preferred || entry.family === preferred),
  );
  if (!chosen) {
    throw new Error(`no eligible heterogeneous flagship reviewer found for builder "${builderText}" (${builderFamily})`);
  }
  const policy = validateReviewerPolicy({ builderModel: builderText, reviewerModel: chosen.id, allowlist: effectiveAllowlist });
  if (!policy.ok) throw new Error(`auto-selected reviewer failed policy validation: ${policy.errors.join('; ')}`);
  return chosen;
}

function isBlockingFinding(finding) {
  if (!isPlainObject(finding)) return true;
  if (finding.blocking === true || finding.blocker === true) return true;
  const severity = typeof finding.severity === 'string' ? finding.severity.trim().toLowerCase() : '';
  if (BLOCKER_SEVERITIES.has(severity)) return true;
  if (NON_BLOCKING_SEVERITIES.has(severity)) return false;
  return finding.blocking !== false;
}

function isResolvedFinding(finding) {
  if (!isPlainObject(finding)) return false;
  if (finding.resolved === true) return true;
  const status = typeof finding.status === 'string' ? finding.status.trim().toLowerCase() : '';
  return status === 'resolved' || status === 'fixed';
}

export const findUnresolvedBlockers = (findings) =>
  Array.isArray(findings) ? findings.filter((f) => isBlockingFinding(f) && !isResolvedFinding(f)) : [];

export function verifyBlindReviewReceipt(receipt, expectedHeadSha, { allowlist } = {}) {
  const effectiveAllowlist = resolveEffectiveAllowlist(allowlist);
  const errors = [];
  if (!isPlainObject(receipt)) return { ok: false, errors: ['receipt must be a JSON object'], receipt: null };

  const expectedSha = typeof expectedHeadSha === 'string' ? expectedHeadSha.trim() : '';
  if (!HEX_SHA_RE.test(expectedSha)) {
    errors.push(`expectedHeadSha must be a valid git commit SHA (got ${JSON.stringify(expectedHeadSha)})`);
  }
  if (receipt.schema_version !== SCHEMA_VERSION) {
    errors.push(`unsupported receipt schema_version: expected ${SCHEMA_VERSION}, got ${JSON.stringify(receipt.schema_version)}`);
  }
  if (typeof receipt.head_sha !== 'string' || !HEX_SHA_RE.test(receipt.head_sha)) {
    errors.push(`receipt head_sha must be a valid git commit SHA (got ${JSON.stringify(receipt.head_sha)})`);
  } else if (expectedSha && receipt.head_sha !== expectedSha) {
    errors.push(`receipt head_sha mismatch: expected ${expectedSha}, got ${receipt.head_sha}`);
  }
  if (receipt.base_sha !== undefined && (typeof receipt.base_sha !== 'string' || !HEX_SHA_RE.test(receipt.base_sha))) {
    errors.push(`receipt base_sha must be a valid git commit SHA (got ${JSON.stringify(receipt.base_sha)})`);
  }
  if (receipt.decision !== 'approve') {
    errors.push(`receipt decision must be "approve" (got ${JSON.stringify(receipt.decision)})`);
  }
  if (!Number.isInteger(receipt.rounds) || receipt.rounds < 1 || receipt.rounds > MAX_REVIEW_ROUNDS) {
    errors.push(`receipt rounds must be an integer between 1 and ${MAX_REVIEW_ROUNDS} (got ${JSON.stringify(receipt.rounds)})`);
  }
  if (receipt.max_rounds !== undefined) {
    if (!Number.isInteger(receipt.max_rounds) || receipt.max_rounds < 1 || receipt.max_rounds > MAX_REVIEW_ROUNDS) {
      errors.push(`receipt max_rounds must be an integer between 1 and ${MAX_REVIEW_ROUNDS} (got ${JSON.stringify(receipt.max_rounds)})`);
    } else if (Number.isInteger(receipt.rounds) && receipt.rounds > receipt.max_rounds) {
      errors.push(`receipt rounds (${receipt.rounds}) exceeds max_rounds (${receipt.max_rounds})`);
    }
  }
  if (receipt.reviewer_flagship !== true) errors.push('receipt reviewer_flagship must be true');

  const policy = validateReviewerPolicy({
    builderModel: receipt.builder_model,
    reviewerModel: receipt.reviewer_model,
    allowlist: effectiveAllowlist,
  });
  for (const err of policy.errors) errors.push(`policy check failed: ${err}`);

  for (const [field, expected, model] of [
    ['builder_family', policy.builder_family, receipt.builder_model],
    ['reviewer_family', policy.reviewer_family, receipt.reviewer_model],
  ]) {
    if (typeof receipt[field] !== 'string' || !receipt[field].trim()) {
      errors.push(`receipt ${field} must be a non-empty string`);
    } else if (expected && receipt[field] !== expected) {
      errors.push(`receipt ${field} "${receipt[field]}" does not match resolved family "${expected}" for "${model}"`);
    }
  }
  if (
    typeof receipt.builder_family === 'string' &&
    typeof receipt.reviewer_family === 'string' &&
    receipt.builder_family.trim() &&
    receipt.builder_family.trim().toLowerCase() === receipt.reviewer_family.trim().toLowerCase() &&
    !errors.some((e) => e.includes('same-family review forbidden'))
  ) {
    errors.push(`receipt violates heterogeneity: builder_family and reviewer_family are both "${receipt.reviewer_family}"`);
  }

  if (!Array.isArray(receipt.findings)) {
    errors.push('receipt findings must be an array');
  } else {
    receipt.findings.forEach((finding, i) => {
      if (!isPlainObject(finding)) errors.push(`receipt findings[${i}] must be an object`);
      else if (isBlockingFinding(finding) && !isResolvedFinding(finding)) {
        errors.push(`unresolved blocker finding present: ${finding.id || finding.location || finding.description || `findings[${i}]`}`);
      }
    });
  }
  if (receipt.created_at !== undefined && (typeof receipt.created_at !== 'string' || Number.isNaN(Date.parse(receipt.created_at)))) {
    errors.push(`receipt created_at must be a valid ISO timestamp (got ${JSON.stringify(receipt.created_at)})`);
  }
  if (receipt.isolation !== undefined) {
    if (
      !isPlainObject(receipt.isolation) ||
      receipt.isolation.mode !== 'ro' ||
      !VALID_ISOLATION_BACKENDS.includes(receipt.isolation.backend)
    ) {
      errors.push(
        `receipt isolation must declare mode "ro" and an enforced backend (${VALID_ISOLATION_BACKENDS.join('|')})`,
      );
    }
  }

  return { ok: errors.length === 0, errors, receipt: errors.length === 0 ? receipt : null };
}

export function normalizeJourneys(journeys) {
  if (journeys === undefined || journeys === null || journeys === '') return Object.keys(GOLDEN_JOURNEYS);
  const rawList = Array.isArray(journeys) ? journeys : typeof journeys === 'string' ? journeys.split(',') : null;
  if (!rawList) throw new Error('journeys must be an array of journey IDs or a comma-separated string');
  const seen = new Set();
  for (const item of rawList) {
    const id = String(item).trim().toUpperCase();
    if (!id) continue;
    if (!Object.hasOwn(GOLDEN_JOURNEYS, id)) {
      throw new Error(`unknown Golden User Journey "${item}"; expected one of ${Object.keys(GOLDEN_JOURNEYS).join(', ')}`);
    }
    seen.add(id);
  }
  return seen.size ? [...seen] : Object.keys(GOLDEN_JOURNEYS);
}

export function buildBlindReviewPrompt(options = {}) {
  if (!isPlainObject(options)) throw new Error('buildBlindReviewPrompt expects an options object');
  for (const key of Object.keys(options)) {
    if (FORBIDDEN_PROMPT_KEYS.has(key) && options[key] !== undefined) {
      throw new Error(`blind review context violation: "${key}" (builder chat/conversation history) must never be passed to the reviewer`);
    }
  }
  const {
    diff,
    goal = 'Review the exact unified diff below for defects before Merge Queue admission.',
    designPrinciples = DEFAULT_DESIGN_PRINCIPLES,
    journeys,
    round = 1,
    maxRounds = MAX_REVIEW_ROUNDS,
    previousFindings = [],
  } = options;

  if (typeof diff !== 'string' || !diff.trim()) throw new Error('buildBlindReviewPrompt requires a non-empty unified diff');
  if (!Number.isInteger(round) || round < 1 || round > MAX_REVIEW_ROUNDS) {
    throw new Error(`round must be an integer between 1 and ${MAX_REVIEW_ROUNDS}`);
  }
  if (!Number.isInteger(maxRounds) || maxRounds < 1 || maxRounds > MAX_REVIEW_ROUNDS) {
    throw new Error(`maxRounds must be an integer between 1 and ${MAX_REVIEW_ROUNDS}`);
  }
  if (round > maxRounds) throw new Error(`round (${round}) cannot exceed maxRounds (${maxRounds})`);

  const journeyIds = normalizeJourneys(journeys);
  const principles = Array.isArray(designPrinciples)
    ? designPrinciples.map((p) => String(p).trim()).filter(Boolean)
    : typeof designPrinciples === 'string' && designPrinciples.trim()
      ? [designPrinciples.trim()]
      : [...DEFAULT_DESIGN_PRINCIPLES];
  if (!principles.length) principles.push(...DEFAULT_DESIGN_PRINCIPLES);

  const lines = [
    '# Local Flagship Heterogeneous Blind Review (:ro Diff-Only Context)',
    '',
    '## Isolation & Authority Contract',
    '- Access mode: strictly read-only (`:ro`). Do NOT edit files or assume hidden context.',
    '- You intentionally receive ONLY the unified diff, task goal, design principles, and Golden User Journey contracts below.',
    '- Builder conversation history is withheld by design to prevent confirmation bias.',
    `- Review round: ${round} of ${maxRounds}${round === maxRounds ? ' (final round before human escalation)' : ''}.`,
    '',
    '## Blocking Policy (Strict)',
    'Return `"decision": "reject"` for ANY confirmed defect in these three categories (do NOT downgrade confirmed correctness, safety, or panic defects to `"severity": "note"`):',
    '1. Reproducible bugs (include exact location and concrete trigger/reproduction) — including path/filename quoting or lexical-normalization mismatches, unbounded loops/busy-spins, race conditions, panics on broken pipes/I/O before cleanup, or silently skipped verification targets.',
    '2. Hard-invariant, security, or confinement violations (e.g., production `.unwrap()`/`.expect()`, `tokio::select!` lock-discipline hazards, redirect/SSRF trust-boundary bypasses, `:ro` or grant escape).',
    '3. Broken Golden User Journeys (J1-J6).',
    'Do NOT block on style preferences, doc-comment nits, speculative refactors, or unverified hypotheticals.',
    'Non-blocking observations (style, doc wording, or unverified follow-ups) may be included with `"severity": "note"` and `"blocking": false` while approving.',
    '',
    '## Task Goal',
    String(goal).trim(),
    '',
    '## Design Principles & Hard Invariants',
    ...principles.map((p) => `- ${p}`),
    '',
    '## Affected Golden User Journeys (J1-J6)',
    ...journeyIds.map((id) => {
      const j = GOLDEN_JOURNEYS[id];
      return `- ${j.id} (${j.name} — ${j.entrypoint}): ${j.contract}`;
    }),
  ];

  if (round > 1 && Array.isArray(previousFindings) && previousFindings.length > 0) {
    lines.push(
      '',
      '## Prior Round Blockers To Re-Verify',
      'Confirm whether each prior blocker is resolved in the current diff (mark resolved blockers `"resolved": true` or omit once fixed):',
      ...previousFindings.map((f, i) => `- [${f.id || `F${i + 1}`}] (${f.location || 'unspecified'}) ${f.description || JSON.stringify(f)}`),
    );
  }

  lines.push(
    '',
    '## Required Output Format',
    'Respond with a single JSON object matching this exact schema:',
    '```json',
    JSON.stringify(
      {
        decision: 'approve | reject',
        summary: 'concise factual review verdict',
        findings: [
          {
            id: 'F1',
            severity: 'blocker | note',
            blocking: true,
            category: 'reproducible-bug | hard-invariant | journey-regression | note',
            journey: 'J1 | null',
            location: 'path/to/file:line',
            description: 'concrete defect or observation',
            repro: 'exact failing trigger or reproduction command',
          },
        ],
      },
      null,
      2,
    ),
    '```',
    '',
    '## Unified Diff (:ro)',
    '```diff',
    diff.trimEnd(),
    '```',
    '',
  );
  return lines.join('\n');
}

function extractBalancedJsonObjects(text) {
  const candidates = [];
  let depth = 0, start = -1, inString = false, escaped = false;
  for (let i = 0; i < text.length; i++) {
    const ch = text[i];
    if (inString) {
      if (escaped) escaped = false;
      else if (ch === '\\') escaped = true;
      else if (ch === '"') inString = false;
      continue;
    }
    if (ch === '"') inString = true;
    else if (ch === '{') {
      if (depth === 0) start = i;
      depth++;
    } else if (ch === '}' && depth > 0) {
      if (--depth === 0 && start !== -1) {
        candidates.push(text.slice(start, i + 1));
        start = -1;
      }
    }
  }
  return candidates;
}

export function parseRunnerVerdict(output) {
  if (typeof output !== 'string' || !output.trim()) throw new Error('runner produced empty output (fail-closed)');
  const trimmed = output.trim();
  let parsed = null;
  try {
    parsed = JSON.parse(trimmed);
  } catch {
    const blocks = [
      ...[...trimmed.matchAll(/```(?:json)?\s*([\s\S]*?)```/gi)].map((m) => m[1].trim()),
      ...extractBalancedJsonObjects(trimmed),
    ];
    for (let i = blocks.length - 1; i >= 0; i--) {
      try {
        const candidate = JSON.parse(blocks[i]);
        if (isPlainObject(candidate) && typeof candidate.decision === 'string') {
          parsed = candidate;
          break;
        }
      } catch {
        // try earlier candidate
      }
    }
  }

  if (!isPlainObject(parsed)) throw new Error('runner output did not contain a valid JSON verdict object (fail-closed)');
  const decision = typeof parsed.decision === 'string' ? parsed.decision.trim().toLowerCase() : '';
  if (decision !== 'approve' && decision !== 'reject') {
    throw new Error(`runner verdict decision must be "approve" or "reject" (got ${JSON.stringify(parsed.decision)})`);
  }
  const findings = parsed.findings === undefined ? [] : parsed.findings;
  if (!Array.isArray(findings) || findings.some((item) => !isPlainObject(item))) {
    throw new Error('runner verdict findings must be an array of objects');
  }
  return { decision, summary: typeof parsed.summary === 'string' ? parsed.summary.trim() : '', findings };
}

function runGit(repo, args) {
  const env = { ...process.env };
  for (const key of GIT_ENV_OVERRIDES) delete env[key];
  const result = spawnSync('git', ['-C', repo, ...args], { env, encoding: 'utf8', maxBuffer: 64 * 1024 ** 2 });
  if (result.error) throw result.error;
  if (result.status !== 0) throw new Error((result.stderr || result.stdout || `git ${args[0]} failed`).trim());
  return result.stdout;
}

const resolveGitCommit = (repo, ref) =>
  runGit(repo, ['rev-parse', '--verify', '--end-of-options', `${ref}^{commit}`]).trim();

function resolveMergeBase(repo, baseSha, headSha) {
  const mergeBase = runGit(repo, ['merge-base', baseSha, headSha]).trim();
  if (!mergeBase) {
    throw new Error(`could not determine merge-base between ${baseSha} and ${headSha}`);
  }
  return mergeBase;
}

const readGitDiff = (repo, mergeBase, headSha, contextLines = DEFAULT_DIFF_CONTEXT_LINES) =>
  runGit(repo, ['diff', '--no-color', '--no-ext-diff', `-U${contextLines}`, `${mergeBase}..${headSha}`]);

function deriveDefaultGoal(repo, baseSha, headSha) {
  try {
    const subjects = runGit(repo, ['log', '--format=%s', `${baseSha}..${headSha}`])
      .split('\n').map((l) => l.trim()).filter(Boolean);
    if (subjects.length) return `Review commit(s): ${subjects.join('; ')}`;
  } catch {
    // fallback below
  }
  return `Review diff from ${baseSha.slice(0, 12)} to ${headSha.slice(0, 12)}.`;
}

function writeJsonAtomic(filePath, data) {
  const resolved = path.resolve(filePath);
  const dir = path.dirname(resolved);
  fs.mkdirSync(dir, { recursive: true });
  const tempPath = path.join(dir, `.${path.basename(resolved)}.${process.pid}.${randomBytes(6).toString('hex')}.tmp`);
  fs.writeFileSync(tempPath, JSON.stringify(data, null, 2) + '\n', { encoding: 'utf8', mode: 0o600 });
  fs.renameSync(tempPath, resolved);
}

const FORBIDDEN_PASS_ENV_RE = /^(?:NODE_OPTIONS|NODE_EXTRA_CA_CERTS|GIT_|LD_|DYLD_|HOME|TMPDIR|TEMP|TMP|PWD|PATH|ALAN_REVIEW_|BASH_ENV|ENV|SHELLOPTS)$/i;
const SHELL_OPERATOR_TOKENS = new Set(['|', '||', '&', '&&', ';', '>', '>>', '<', '<<', '2>', '2>&1', '&>']);

function isSubpath(parent, child) {
  const rel = path.relative(parent, child);
  return rel === '' || (!rel.startsWith('..') && !path.isAbsolute(rel));
}

function pathsOverlap(a, b) {
  return isSubpath(a, b) || isSubpath(b, a);
}

function assertCleanPath(p, label) {
  if (typeof p !== 'string' || !p.trim() || /[\0\r\n]/.test(p)) {
    throw new Error(`${label} contains invalid path characters`);
  }
}

export function parseRunnerCommand(command) {
  if (typeof command !== 'string' || !command.trim()) {
    throw new Error('runner command must be a non-empty string');
  }
  if (/[\0\r\n]/.test(command)) {
    throw new Error('runner command must not contain newlines or NUL bytes');
  }
  const tokens = [];
  let current = '';
  let quote = null;
  let hasToken = false;
  for (let i = 0; i < command.length; i++) {
    const ch = command[i];
    if (quote === "'") {
      if (ch === "'") quote = null;
      else current += ch;
      continue;
    }
    if (quote === '"') {
      if (ch === '"') quote = null;
      else if (ch === '\\' && i + 1 < command.length && ['"', '\\', '$', '`'].includes(command[i + 1])) {
        current += command[++i];
      } else if (ch === '`' || (ch === '$' && command[i + 1] === '(')) {
        throw new Error('runner command must not use shell command substitution; pass direct executable and args');
      } else {
        current += ch;
      }
      continue;
    }
    if (/\s/.test(ch)) {
      if (hasToken) {
        tokens.push(current);
        current = '';
        hasToken = false;
      }
      continue;
    }
    if (ch === "'" || ch === '"') {
      quote = ch;
      hasToken = true;
      continue;
    }
    if (ch === '\\' && i + 1 < command.length) {
      current += command[++i];
      hasToken = true;
      continue;
    }
    if (['|', '&', ';', '<', '>', '`'].includes(ch) || (ch === '$' && command[i + 1] === '(')) {
      throw new Error(`runner command must not contain shell metacharacter "${ch}"; pass direct executable and args`);
    }
    current += ch;
    hasToken = true;
  }
  if (quote) throw new Error('runner command has an unterminated quote');
  if (hasToken) tokens.push(current);
  if (!tokens.length) throw new Error('runner command must specify an executable');
  if (tokens.some((tok) => SHELL_OPERATOR_TOKENS.has(tok))) {
    throw new Error('runner command must not contain shell operators');
  }
  return tokens;
}

function resolveExecutablePath(exe, cwd, realNode) {
  assertCleanPath(exe, 'runner executable');
  if (exe === 'node') return realNode;
  const candidates = [];
  if (exe.includes('/') || path.isAbsolute(exe)) {
    candidates.push(path.resolve(cwd, exe));
  } else {
    for (const dir of (process.env.PATH || '').split(path.delimiter).filter(Boolean)) {
      candidates.push(path.join(dir, exe));
    }
  }
  for (const candidate of candidates) {
    try {
      fs.accessSync(candidate, fs.constants.X_OK);
      const real = fs.realpathSync(candidate);
      if (fs.statSync(real).isFile()) return real;
    } catch {
      // try next candidate
    }
  }
  throw new Error(`runner executable "${exe}" not found or not executable`);
}

function resolveRepoIsolationRoots(repo) {
  const repoReal = fs.realpathSync(path.resolve(repo));
  let gitCommonReal = repoReal;
  try {
    const rawCommon = runGit(repo, ['rev-parse', '--git-common-dir']).trim();
    if (rawCommon) gitCommonReal = fs.realpathSync(path.resolve(repoReal, rawCommon));
  } catch {
    // non-git or already covered by repoReal
  }
  return { repoReal, gitCommonReal };
}

function assertNotExposingForbiddenRoots(realTarget, label, { repoReal, gitCommonReal, homeReal }) {
  assertCleanPath(realTarget, label);
  if (pathsOverlap(realTarget, repoReal) || pathsOverlap(realTarget, gitCommonReal)) {
    throw new Error(`blind review isolation violation: ${label} (${realTarget}) overlaps repository or .git`);
  }
  if (realTarget === '/' || (homeReal && realTarget === homeReal)) {
    throw new Error(`blind review isolation violation: ${label} (${realTarget}) is too broad`);
  }
}

function normalizeGrantRoPaths(grantRo, cwd, roots) {
  const list = Array.isArray(grantRo) ? grantRo : grantRo ? [grantRo] : [];
  const resolved = [];
  const seen = new Set();
  for (const raw of list) {
    assertCleanPath(raw, '--grant-ro');
    const abs = path.resolve(cwd, raw.trim());
    let real;
    try {
      real = fs.realpathSync(abs);
    } catch (error) {
      throw new Error(`--grant-ro path "${raw}" does not exist: ${error.message}`);
    }
    assertNotExposingForbiddenRoots(real, '--grant-ro', roots);
    if (!seen.has(real)) {
      seen.add(real);
      resolved.push(real);
    }
  }
  return resolved;
}

let cachedBwrapPath;
function detectWorkingBwrap() {
  if (cachedBwrapPath !== undefined) return cachedBwrapPath;
  for (const dir of (process.env.PATH || '/usr/bin:/bin').split(path.delimiter).filter(Boolean)) {
    const candidate = path.join(dir, 'bwrap');
    try {
      fs.accessSync(candidate, fs.constants.X_OK);
      const probe = spawnSync(candidate, ['--ro-bind', '/', '/', '--', '/bin/true'], {
        stdio: 'ignore',
        timeout: 5000,
      });
      if (!probe.error && probe.status === 0) {
        cachedBwrapPath = fs.realpathSync(candidate);
        return cachedBwrapPath;
      }
    } catch {
      // continue searching
    }
  }
  cachedBwrapPath = null;
  return null;
}

function safeRuntimePrefix(realExe, roots) {
  if (path.basename(path.dirname(realExe)) !== 'bin') return null;
  const prefix = path.dirname(path.dirname(realExe));
  const blocked = new Set(['/', '/usr', '/bin', '/sbin', '/opt', '/var', '/tmp', '/private/tmp', '/private/var', roots.homeReal, roots.tmpReal]);
  if (!prefix || blocked.has(prefix)) return null;
  if (pathsOverlap(prefix, roots.repoReal) || pathsOverlap(prefix, roots.gitCommonReal)) return null;
  if (roots.tmpReal && pathsOverlap(prefix, roots.tmpReal)) return null;
  if (roots.homeReal && isSubpath(prefix, roots.homeReal)) return null;
  return prefix;
}

function buildSeatbeltProfile({ workdir, realExe, runtimePrefix, scriptPath, grantRoPaths, allowNetwork, roots }) {
  const readRules = [
    '(literal "/")',
    '(subpath "/usr")',
    '(subpath "/bin")',
    '(subpath "/System")',
    '(subpath "/Library/Frameworks")',
    '(subpath "/Library/Keychains")',
    '(subpath "/private/etc")',
    '(subpath "/etc")',
    '(subpath "/opt/homebrew")',
    '(literal "/dev/urandom")',
    '(literal "/dev/random")',
    '(literal "/dev/null")',
    `(subpath ${JSON.stringify(workdir)})`,
    `(literal ${JSON.stringify(realExe)})`,
  ];
  if (runtimePrefix) readRules.push(`(subpath ${JSON.stringify(runtimePrefix)})`);
  if (scriptPath) readRules.push(`(literal ${JSON.stringify(scriptPath)})`);
  for (const grant of grantRoPaths) {
    const stat = fs.statSync(grant);
    readRules.push(stat.isDirectory() ? `(subpath ${JSON.stringify(grant)})` : `(literal ${JSON.stringify(grant)})`);
  }
  const lines = [
    '(version 1)',
    '(deny default)',
    '(allow process-exec process-fork sysctl-read file-read-metadata file-map-executable)',
    '(allow signal (target self))',
    `(allow file-read* ${readRules.join(' ')})`,
    '(allow file-write* (literal "/dev/null"))',
  ];
  if (allowNetwork) {
    lines.push(
      '(allow network-outbound)',
      '(allow mach-lookup (global-name "com.apple.SystemConfiguration.configd") (global-name "com.apple.TrustEvaluationAgent") (global-name "com.apple.SecurityServer") (global-name "com.apple.networkd") (global-name "com.apple.mDNSResponder"))',
    );
  }
  // Last-match-wins hard deny on repository and .git common dir.
  lines.push(`(deny file-read* file-write* (subpath ${JSON.stringify(roots.repoReal)}))`);
  if (roots.gitCommonReal !== roots.repoReal) {
    lines.push(`(deny file-read* file-write* (subpath ${JSON.stringify(roots.gitCommonReal)}))`);
  }
  return lines.join('\n');
}

function buildBwrapArgs({ workdir, realExe, runtimePrefix, scriptPath, grantRoPaths, allowNetwork, innerCommand, innerArgs }) {
  const args = ['--die-with-parent', '--unshare-pid'];
  if (!allowNetwork) args.push('--unshare-net');
  for (const sysDir of ['/usr', '/lib', '/lib64', '/bin', '/sbin', '/etc']) {
    let lstat;
    try {
      lstat = fs.lstatSync(sysDir);
    } catch {
      continue;
    }
    if (lstat.isSymbolicLink()) {
      args.push('--symlink', fs.readlinkSync(sysDir), sysDir);
    } else {
      args.push('--ro-bind', sysDir, sysDir);
    }
  }
  args.push('--proc', '/proc', '--dev', '/dev');
  const bound = [];
  for (const p of [runtimePrefix, realExe, scriptPath, ...grantRoPaths].filter(Boolean)) {
    if (bound.some((existing) => isSubpath(existing, p))) continue;
    bound.push(p);
    args.push('--ro-bind', p, p);
  }
  args.push('--ro-bind', workdir, workdir, '--chdir', workdir, '--', innerCommand, ...innerArgs);
  return args;
}

export function buildIsolatedRunnerPlan({
  runner,
  repo,
  workdir,
  grantRo = [],
  allowNetwork = false,
  cwd = process.cwd(),
  platform = process.platform,
  sandboxExecPath = '/usr/bin/sandbox-exec',
  bwrapPath,
  nodeSupportsAllowNet = process.allowedNodeEnvironmentFlags.has('--allow-net'),
} = {}) {
  const tokens = parseRunnerCommand(runner);
  const realNode = fs.realpathSync(process.execPath);
  const homeReal = (() => {
    try {
      return fs.realpathSync(os.homedir());
    } catch {
      return null;
    }
  })();
  const tmpReal = (() => {
    try {
      return fs.realpathSync(os.tmpdir());
    } catch {
      return null;
    }
  })();
  const roots = { ...resolveRepoIsolationRoots(repo), homeReal, tmpReal };
  const grantRoPaths = normalizeGrantRoPaths(grantRo, cwd, roots);
  const realExe = resolveExecutablePath(tokens[0], cwd, realNode);
  assertNotExposingForbiddenRoots(realExe, 'runner executable', roots);

  const isNodeRunner = realExe === realNode;
  let scriptPath = null;
  let innerCommand = realExe;
  let innerArgs = tokens.slice(1);

  if (isNodeRunner) {
    if (!tokens[1] || tokens[1].startsWith('-')) {
      throw new Error(
        'Node blind review runner must specify a script file path (flags such as -e/--require/--allow-fs-write are forbidden)',
      );
    }
    const resolvedScript = path.resolve(cwd, tokens[1]);
    try {
      scriptPath = fs.realpathSync(resolvedScript);
    } catch (error) {
      throw new Error(`Node runner script "${tokens[1]}" not found: ${error.message}`);
    }
    if (!fs.statSync(scriptPath).isFile()) {
      throw new Error(`Node runner script "${tokens[1]}" must be a regular file`);
    }
    assertNotExposingForbiddenRoots(scriptPath, 'runner script', roots);
    const readGrants = [scriptPath, ...grantRoPaths];
    innerArgs = [
      '--permission',
      ...(allowNetwork && nodeSupportsAllowNet ? ['--allow-net'] : []),
      ...readGrants.map((p) => `--allow-fs-read=${p}`),
      scriptPath,
      ...tokens.slice(2),
    ];
  }

  const runtimePrefix = safeRuntimePrefix(realExe, roots);

  if (platform === 'darwin') {
    let hasSeatbelt = false;
    try {
      fs.accessSync(sandboxExecPath, fs.constants.X_OK);
      hasSeatbelt = true;
    } catch {
      hasSeatbelt = false;
    }
    if (!hasSeatbelt) {
      throw new Error(
        `read-only OS sandbox unavailable: ${sandboxExecPath} is missing or not executable (fail-closed)`,
      );
    }
    const policy = buildSeatbeltProfile({
      workdir,
      realExe,
      runtimePrefix,
      scriptPath,
      grantRoPaths,
      allowNetwork,
      roots,
    });
    return {
      backend: 'seatbelt',
      command: sandboxExecPath,
      args: ['-p', policy, innerCommand, ...innerArgs],
      grantRoPaths,
    };
  }

  if (platform === 'linux') {
    const resolvedBwrap = bwrapPath !== undefined ? bwrapPath : detectWorkingBwrap();
    if (resolvedBwrap) {
      return {
        backend: 'bwrap',
        command: resolvedBwrap,
        args: buildBwrapArgs({
          workdir,
          realExe,
          runtimePrefix,
          scriptPath,
          grantRoPaths,
          allowNetwork,
          innerCommand,
          innerArgs,
        }),
        grantRoPaths,
      };
    }
    if (isNodeRunner) {
      return {
        backend: 'node-permission',
        command: innerCommand,
        args: innerArgs,
        grantRoPaths,
      };
    }
  }

  throw new Error(
    `read-only sandbox isolation unavailable for runner "${tokens[0]}" on ${platform}: requires /usr/bin/sandbox-exec (macOS), functional bwrap (Linux), or a Node.js script runner under --permission (fail-closed)`,
  );
}

function buildSanitizedRunnerEnv({ workdir, reviewVars, passEnv = [] }) {
  const env = {
    PATH: '/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin',
    HOME: workdir,
    TMPDIR: workdir,
    OPENSSL_CONF: '/dev/null',
    LANG: process.env.LANG || 'C.UTF-8',
    LC_ALL: process.env.LC_ALL || 'C.UTF-8',
    NO_COLOR: '1',
    ...reviewVars,
  };
  const allowNames = Array.isArray(passEnv) ? passEnv : passEnv ? [passEnv] : [];
  for (const rawName of allowNames) {
    const name = String(rawName).trim();
    if (!name) continue;
    if (!/^[A-Za-z_][A-Za-z0-9_]*$/.test(name) || FORBIDDEN_PASS_ENV_RE.test(name)) {
      throw new Error(`--pass-env "${name}" is not permitted inside read-only review sandbox`);
    }
    if (process.env[name] !== undefined) env[name] = process.env[name];
  }
  return env;
}

function invokeIsolatedRunner({ runner, repo, prompt, reviewVars, grantRo, allowNetwork, passEnv, cwd, isolationOptions }) {
  const workdir = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'alan-blind-review-ro-')));
  try {
    fs.chmodSync(workdir, 0o500);
    const plan = buildIsolatedRunnerPlan({
      runner,
      repo,
      workdir,
      grantRo,
      allowNetwork,
      cwd,
      ...isolationOptions,
    });
    const env = buildSanitizedRunnerEnv({
      workdir,
      reviewVars: { ...reviewVars, ALAN_REVIEW_ISOLATION_BACKEND: plan.backend },
      passEnv,
    });
    const result = spawnSync(plan.command, plan.args, {
      cwd: workdir,
      env,
      input: prompt,
      encoding: 'utf8',
      maxBuffer: 64 * 1024 ** 2,
    });
    if (result.error) throw result.error;
    if (result.status !== 0) {
      throw new Error(
        `blind review runner failed under ${plan.backend} sandbox (exit ${result.status}): ${(result.stderr || result.stdout || `exit code ${result.status}`).trim()}`,
      );
    }
    return { stdout: result.stdout, backend: plan.backend };
  } finally {
    try {
      fs.chmodSync(workdir, 0o700);
    } catch {
      // best effort
    }
    fs.rmSync(workdir, { recursive: true, force: true });
  }
}

const LLMFS_REVIEW_SYSTEM_PROMPT =
  'You are a strictly read-only heterogeneous code reviewer. You have zero tools and zero filesystem access. ' +
  'Inspect ONLY the unified diff provided in the user message and reply with a single JSON object matching the exact schema requested.';

export function resolveLlmFsReasoningEffort(reviewerModel, explicitEffort) {
  if (explicitEffort !== undefined && explicitEffort !== null && String(explicitEffort).trim() !== '') {
    const normalized = String(explicitEffort).trim().toLowerCase();
    if (!VALID_REASONING_EFFORTS.includes(normalized)) {
      throw new Error(
        `invalid --reasoning-effort "${explicitEffort}"; expected one of ${VALID_REASONING_EFFORTS.join(', ')}`,
      );
    }
    return normalized;
  }
  const parsed = parseModelId(reviewerModel);
  if (parsed?.baseId === 'gemini-4-neon') return 'medium';
  return null;
}

export function resolveLlmFsModelId(reviewerModel) {
  const raw = typeof reviewerModel === 'string' ? reviewerModel.trim() : '';
  if (!raw) throw new Error('reviewer model must be a non-empty string for llmfs review');
  const parsed = parseModelId(raw);
  if (parsed && (parsed.prefix === 'vertex' || parsed.prefix === 'google-vertex')) {
    return parsed.baseId;
  }
  return raw;
}

export function resolveBlindReviewApSocketPath(
  explicitSocket,
  env = process.env,
  platform = process.platform,
  uid = typeof process.getuid === 'function' ? process.getuid() : null,
) {
  if (typeof explicitSocket === 'string' && explicitSocket.trim()) {
    return path.resolve(explicitSocket.trim());
  }
  if (env?.ALAN_BLIND_REVIEW_AP_SOCKET?.trim()) {
    return path.resolve(env.ALAN_BLIND_REVIEW_AP_SOCKET.trim());
  }
  const cleanEnv = { ...(env || {}) };
  delete cleanEnv.ALAN_EVAL_AP_SOCKET;
  return defaultAlanApSocketPath(cleanEnv, platform, uid);
}

export function buildLlmFsReviewDoc({
  prompt,
  reviewerModel,
  reasoningEffort,
  maxTokens = DEFAULT_LLMFS_MAX_TOKENS,
} = {}) {
  if (typeof prompt !== 'string' || !prompt.trim()) {
    throw new Error('buildLlmFsReviewDoc requires a non-empty prompt');
  }
  if (!Number.isInteger(maxTokens) || maxTokens < 1) {
    throw new Error(`maxTokens must be a positive integer (got ${maxTokens})`);
  }
  const resolvedEffort = resolveLlmFsReasoningEffort(reviewerModel, reasoningEffort);
  const doc = buildLlmFsRequestDoc(
    {
      messages: [
        { role: 'system', content: LLMFS_REVIEW_SYSTEM_PROMPT },
        { role: 'user', content: prompt },
      ],
      max_tokens: maxTokens,
    },
    { reasoningEffort: resolvedEffort, defaultMaxTokens: maxTokens },
  );
  delete doc.tools;
  return doc;
}

export async function invokeLlmFsReview({
  account,
  reviewerModel,
  prompt,
  socketPath,
  reasoningEffort,
  timeoutSeconds = DEFAULT_LLMFS_TIMEOUT_SECONDS,
  maxTokens = DEFAULT_LLMFS_MAX_TOKENS,
  invokeImpl = invokeLlmFsGeneration,
  env = process.env,
} = {}) {
  const safeAccount = assertSafeApWalkComponent('account', typeof account === 'string' ? account.trim() : '');
  const llmfsModel = resolveLlmFsModelId(reviewerModel);
  const resolvedSocket = resolveBlindReviewApSocketPath(socketPath, env);
  if (typeof timeoutSeconds !== 'number' || !Number.isFinite(timeoutSeconds) || timeoutSeconds <= 0) {
    throw new Error(`timeoutSeconds must be a positive number (got ${timeoutSeconds})`);
  }
  const doc = buildLlmFsReviewDoc({ prompt, reviewerModel, reasoningEffort, maxTokens });
  const events = await invokeImpl({
    socketPath: resolvedSocket,
    account: safeAccount,
    model: llmfsModel,
    doc,
    timeoutSeconds,
  });
  const assembled = assembleOpenAiResponseFromLlmFsEvents(events, { stream: false, model: llmfsModel });
  if (!assembled.ok) {
    throw new Error(`blind review llmfs generation failed: ${assembled.error}`);
  }
  let payload;
  try {
    payload = JSON.parse(assembled.rawText);
  } catch (error) {
    throw new Error(`blind review llmfs returned invalid OpenAI payload: ${error.message}`);
  }
  const choice = payload?.choices?.[0];
  const finishReason = choice?.finish_reason ?? null;
  if (
    finishReason === 'tool_calls' ||
    (Array.isArray(choice?.message?.tool_calls) && choice.message.tool_calls.length > 0)
  ) {
    throw new Error('blind review llmfs returned unexpected tool_calls in strictly tool-free mode');
  }
  if (finishReason !== 'stop') {
    throw new Error(`blind review llmfs generation incomplete (finish_reason=${finishReason}); refusing partial verdict`);
  }
  const content = choice?.message?.content;
  if (typeof content !== 'string' || !content.trim()) {
    throw new Error('blind review llmfs returned empty verdict content');
  }
  return {
    stdout: content,
    backend: 'llmfs-tool-free',
    usage: assembled.usage,
    finishReason,
  };
}

function resolveReviewTransport({
  runner,
  account,
  apSocket,
  reasoningEffort,
  timeoutSeconds = DEFAULT_LLMFS_TIMEOUT_SECONDS,
  maxTokens = DEFAULT_LLMFS_MAX_TOKENS,
  grantRo = [],
  passEnv = [],
  allowNetwork = false,
  reviewerModel,
  dryRun = false,
  env = process.env,
}) {
  const explicitRunner = typeof runner === 'string' ? runner.trim() : '';
  const explicitAccount = typeof account === 'string' ? account.trim() : '';
  const explicitRunnerIsLlmFs = explicitRunner.toLowerCase() === 'llmfs';
  const envRunner = typeof env?.ALAN_BLIND_REVIEW_RUNNER === 'string' ? env.ALAN_BLIND_REVIEW_RUNNER.trim() : '';
  const envAccount = typeof env?.ALAN_BLIND_REVIEW_ACCOUNT === 'string' ? env.ALAN_BLIND_REVIEW_ACCOUNT.trim() : '';

  if (explicitAccount && explicitRunner && !explicitRunnerIsLlmFs) {
    throw new Error(
      `cannot combine --account "${explicitAccount}" with external --runner "${explicitRunner}"; omit --runner or pass --runner llmfs`,
    );
  }

  const useLlmFs =
    Boolean(explicitAccount) ||
    explicitRunnerIsLlmFs ||
    (!explicitRunner && (envRunner.toLowerCase() === 'llmfs' || Boolean(envAccount)));

  if (useLlmFs) {
    const resolvedAccount = explicitAccount || envAccount;
    if (!resolvedAccount) {
      throw new Error('--runner llmfs requires --account <account> (or ALAN_BLIND_REVIEW_ACCOUNT env)');
    }
    const safeAccount = assertSafeApWalkComponent('account', resolvedAccount);
    const hasGrantRo = Array.isArray(grantRo) ? grantRo.length > 0 : Boolean(grantRo);
    const hasPassEnv = Array.isArray(passEnv) ? passEnv.length > 0 : Boolean(passEnv);
    if (hasGrantRo || hasPassEnv || allowNetwork) {
      throw new Error(
        '--grant-ro, --pass-env, and --allow-network apply only to external subprocess runners, not tool-free llmfs',
      );
    }
    const rawEffort =
      reasoningEffort !== undefined && reasoningEffort !== null && String(reasoningEffort).trim() !== ''
        ? reasoningEffort
        : env?.ALAN_BLIND_REVIEW_REASONING_EFFORT;
    const resolvedEffort = resolveLlmFsReasoningEffort(reviewerModel, rawEffort);
    if (typeof timeoutSeconds !== 'number' || !Number.isFinite(timeoutSeconds) || timeoutSeconds <= 0) {
      throw new Error(`--timeout-seconds must be a positive number (got ${timeoutSeconds})`);
    }
    return {
      kind: 'llmfs',
      account: safeAccount,
      llmfsModel: resolveLlmFsModelId(reviewerModel),
      socketPath: resolveBlindReviewApSocketPath(apSocket, env),
      reasoningEffort: resolvedEffort,
      timeoutSeconds,
      maxTokens,
    };
  }

  const effectiveRunner = explicitRunner || envRunner;
  if (!dryRun && !effectiveRunner) {
    throw new Error(
      'missing --runner <cmd> or --account <account> (or ALAN_BLIND_REVIEW_RUNNER / ALAN_BLIND_REVIEW_ACCOUNT env); refusing to silently invoke a model or fake approval',
    );
  }
  return { kind: 'subprocess', runner: effectiveRunner };
}

function prepareBlindReview(options) {
  const {
    repo = process.cwd(),
    base,
    head,
    builderModel,
    reviewerModel,
    goal,
    designPrinciples,
    journeys,
    maxRounds = MAX_REVIEW_ROUNDS,
    runner,
    account,
    apSocket,
    reasoningEffort,
    timeoutSeconds = DEFAULT_LLMFS_TIMEOUT_SECONDS,
    maxTokens = DEFAULT_LLMFS_MAX_TOKENS,
    allowlist,
    grantRo = [],
    passEnv = [],
    allowNetwork = false,
    dryRun = false,
    env = process.env,
  } = options;

  if (!base || typeof base !== 'string') throw new Error('--base <ref> is required');
  if (!head || typeof head !== 'string') throw new Error('--head <ref> is required');
  if (!builderModel || typeof builderModel !== 'string') throw new Error('--builder-model <id> is required');
  if (!Number.isInteger(maxRounds) || maxRounds < 1 || maxRounds > MAX_REVIEW_ROUNDS) {
    throw new Error(`--max-rounds must be an integer between 1 and ${MAX_REVIEW_ROUNDS} (got ${maxRounds})`);
  }

  const effectiveAllowlist = resolveEffectiveAllowlist(allowlist);
  const journeyIds = normalizeJourneys(journeys);
  const selectedReviewer =
    reviewerModel && String(reviewerModel).trim()
      ? String(reviewerModel).trim()
      : selectFlagshipReviewer({ builderModel, allowlist: effectiveAllowlist }).id;

  const policy = validateReviewerPolicy({ builderModel, reviewerModel: selectedReviewer, allowlist: effectiveAllowlist });
  if (!policy.ok) {
    return { rejectedPolicy: { ok: false, exitCode: 1, errors: policy.errors, policy, receipt: null } };
  }

  const transport = resolveReviewTransport({
    runner,
    account,
    apSocket,
    reasoningEffort,
    timeoutSeconds,
    maxTokens,
    grantRo,
    passEnv,
    allowNetwork,
    reviewerModel: selectedReviewer,
    dryRun,
    env,
  });

  const baseRefSha = resolveGitCommit(repo, base);
  const headSha = resolveGitCommit(repo, head);
  const mergeBase = resolveMergeBase(repo, baseRefSha, headSha);
  const diff = readGitDiff(repo, mergeBase, headSha);
  if (!diff.trim()) {
    throw new Error(`empty diff between merge-base ${mergeBase} (from ${base}) and ${head} (${headSha})`);
  }
  const effectiveGoal =
    goal && String(goal).trim() ? String(goal).trim() : deriveDefaultGoal(repo, mergeBase, headSha);

  if (dryRun) {
    const preview = {
      ok: true,
      exitCode: 0,
      dry_run: true,
      policy,
      base_sha: mergeBase,
      merge_base: mergeBase,
      head_sha: headSha,
      max_rounds: maxRounds,
      journeys: journeyIds,
      prompt_preview: buildBlindReviewPrompt({
        diff,
        goal: effectiveGoal,
        designPrinciples,
        journeys: journeyIds,
        round: 1,
        maxRounds,
      }),
      receipt: null,
    };
    if (transport.kind === 'llmfs') {
      preview.llmfs = {
        account: transport.account,
        model: transport.llmfsModel,
        socket_path: transport.socketPath,
        reasoning_effort: transport.reasoningEffort,
        timeout_seconds: transport.timeoutSeconds,
      };
    }
    return { dryRunResult: preview };
  }

  return {
    effectiveAllowlist,
    journeyIds,
    policy,
    transport,
    baseRefSha,
    headSha,
    mergeBase,
    diff,
    effectiveGoal,
    maxRounds,
  };
}

function finalizeBlindReview({
  headSha,
  mergeBase,
  policy,
  isolationBackend,
  completedRounds,
  maxRounds,
  finalVerdict,
  effectiveAllowlist,
  receiptOut,
}) {
  const approved = finalVerdict?.decision === 'approve';
  const receipt = {
    schema_version: SCHEMA_VERSION,
    head_sha: headSha,
    base_sha: mergeBase,
    builder_model: policy.builder_model,
    builder_family: policy.builder_family,
    reviewer_model: policy.reviewer_model,
    reviewer_family: policy.reviewer_family,
    reviewer_flagship: policy.reviewer_flagship,
    isolation: { mode: 'ro', backend: isolationBackend },
    rounds: completedRounds,
    max_rounds: maxRounds,
    decision: approved ? 'approve' : 'reject',
    findings: finalVerdict?.findings ?? [],
    created_at: new Date().toISOString(),
  };

  if (approved) {
    const check = verifyBlindReviewReceipt(receipt, headSha, { allowlist: effectiveAllowlist });
    if (!check.ok) throw new Error(`internal self-check failed on generated receipt: ${check.errors.join('; ')}`);
  }
  if (receiptOut) writeJsonAtomic(receiptOut, receipt);

  return {
    ok: approved,
    exitCode: approved ? 0 : 1,
    errors: approved ? [] : [`blind review rejected after ${completedRounds}/${maxRounds} round(s); escalate to human decision`],
    policy,
    receipt,
  };
}

function settleRoundVerdict(stdout) {
  const verdict = parseRunnerVerdict(stdout);
  const unresolved = findUnresolvedBlockers(verdict.findings);
  if (verdict.decision === 'approve' && unresolved.length === 0) {
    return { approved: true, finalVerdict: verdict, nextPreviousFindings: [] };
  }
  // Fail closed if runner claimed approve while still reporting unresolved blockers.
  const finalVerdict =
    verdict.decision === 'approve' && unresolved.length > 0
      ? {
          decision: 'reject',
          summary: verdict.summary || 'Runner returned approve with unresolved blockers; failing closed.',
          findings: verdict.findings,
        }
      : verdict;
  return {
    approved: false,
    finalVerdict,
    nextPreviousFindings: unresolved.length > 0 ? unresolved : verdict.findings,
  };
}

function runSubprocessBlindReview(prep, options) {
  const {
    repo = process.cwd(),
    head,
    designPrinciples,
    receiptOut,
    grantRo = [],
    allowNetwork = false,
    passEnv = [],
    cwd = process.cwd(),
    isolationOptions = {},
  } = options;

  let { headSha, mergeBase, diff } = prep;
  let previousFindings = [];
  let finalVerdict = null;
  let completedRounds = 0;
  let isolationBackend = null;

  for (let round = 1; round <= prep.maxRounds; round++) {
    completedRounds = round;
    if (round > 1) {
      headSha = resolveGitCommit(repo, head);
      mergeBase = resolveMergeBase(repo, prep.baseRefSha, headSha);
      diff = readGitDiff(repo, mergeBase, headSha);
      if (!diff.trim()) {
        throw new Error(`empty diff on round ${round} between merge-base ${mergeBase} and ${headSha}`);
      }
    }
    const prompt = buildBlindReviewPrompt({
      diff,
      goal: prep.effectiveGoal,
      designPrinciples,
      journeys: prep.journeyIds,
      round,
      maxRounds: prep.maxRounds,
      previousFindings,
    });
    const runResult = invokeIsolatedRunner({
      runner: prep.transport.runner,
      repo,
      prompt,
      cwd,
      grantRo,
      allowNetwork,
      passEnv,
      isolationOptions,
      reviewVars: {
        ALAN_REVIEW_MODE: 'ro',
        ALAN_REVIEW_ROUND: String(round),
        ALAN_REVIEW_MAX_ROUNDS: String(prep.maxRounds),
        ALAN_REVIEW_BUILDER_MODEL: prep.policy.builder_model,
        ALAN_REVIEW_BUILDER_FAMILY: prep.policy.builder_family,
        ALAN_REVIEW_REVIEWER_MODEL: prep.policy.reviewer_model,
        ALAN_REVIEW_REVIEWER_FAMILY: prep.policy.reviewer_family,
        ALAN_REVIEW_BASE_SHA: mergeBase,
        ALAN_REVIEW_HEAD_SHA: headSha,
        ALAN_REVIEW_JOURNEYS: prep.journeyIds.join(','),
      },
    });
    isolationBackend = runResult.backend;
    const settled = settleRoundVerdict(runResult.stdout);
    finalVerdict = settled.finalVerdict;
    if (settled.approved) break;
    previousFindings = settled.nextPreviousFindings;
  }

  return finalizeBlindReview({
    headSha,
    mergeBase,
    policy: prep.policy,
    isolationBackend,
    completedRounds,
    maxRounds: prep.maxRounds,
    finalVerdict,
    effectiveAllowlist: prep.effectiveAllowlist,
    receiptOut,
  });
}

export function runBlindReview(options = {}) {
  const prep = prepareBlindReview(options);
  if (prep.rejectedPolicy) return prep.rejectedPolicy;
  if (prep.dryRunResult) return prep.dryRunResult;
  if (prep.transport.kind === 'llmfs') {
    throw new Error('llmfs blind review requires asynchronous execution; call await runBlindReviewAsync(...)');
  }
  return runSubprocessBlindReview(prep, options);
}

export async function runBlindReviewAsync(options = {}) {
  const prep = prepareBlindReview(options);
  if (prep.rejectedPolicy) return prep.rejectedPolicy;
  if (prep.dryRunResult) return prep.dryRunResult;
  if (prep.transport.kind === 'subprocess') {
    return runSubprocessBlindReview(prep, options);
  }

  const {
    repo = process.cwd(),
    head,
    designPrinciples,
    receiptOut,
    llmfsInvokeImpl = invokeLlmFsGeneration,
    env = process.env,
  } = options;

  let { headSha, mergeBase, diff } = prep;
  let previousFindings = [];
  let finalVerdict = null;
  let completedRounds = 0;
  let isolationBackend = null;

  for (let round = 1; round <= prep.maxRounds; round++) {
    completedRounds = round;
    if (round > 1) {
      headSha = resolveGitCommit(repo, head);
      mergeBase = resolveMergeBase(repo, prep.baseRefSha, headSha);
      diff = readGitDiff(repo, mergeBase, headSha);
      if (!diff.trim()) {
        throw new Error(`empty diff on round ${round} between merge-base ${mergeBase} and ${headSha}`);
      }
    }
    const prompt = buildBlindReviewPrompt({
      diff,
      goal: prep.effectiveGoal,
      designPrinciples,
      journeys: prep.journeyIds,
      round,
      maxRounds: prep.maxRounds,
      previousFindings,
    });
    const runResult = await invokeLlmFsReview({
      account: prep.transport.account,
      reviewerModel: prep.transport.llmfsModel,
      prompt,
      socketPath: prep.transport.socketPath,
      reasoningEffort: prep.transport.reasoningEffort,
      timeoutSeconds: prep.transport.timeoutSeconds,
      maxTokens: prep.transport.maxTokens,
      invokeImpl: llmfsInvokeImpl,
      env,
    });
    isolationBackend = runResult.backend;
    const settled = settleRoundVerdict(runResult.stdout);
    finalVerdict = settled.finalVerdict;
    if (settled.approved) break;
    previousFindings = settled.nextPreviousFindings;
  }

  return finalizeBlindReview({
    headSha,
    mergeBase,
    policy: prep.policy,
    isolationBackend,
    completedRounds,
    maxRounds: prep.maxRounds,
    finalVerdict,
    effectiveAllowlist: prep.effectiveAllowlist,
    receiptOut,
  });
}

function printHelp() {
  console.log([
    'Usage: node scripts/blind-review.mjs <command> [options]',
    '',
    'Commands:',
    '  check-policy   --builder-model <id> --reviewer-model <id> [--allowlist <path>]',
    '  verify-receipt --receipt <path> --head-sha <sha> [--allowlist <path>]',
    '  review         --base <ref> --head <ref> --builder-model <id>',
    '                 [--reviewer-model <id>] [--goal <text>] [--journeys J1,J2]',
    '                 [--design-principles <text>] [--max-rounds 2] [--runner <cmd|llmfs>]',
    '                 [--account <id>] [--ap-socket <path>] [--reasoning-effort <low|medium|high|xhigh>]',
    '                 [--timeout-seconds <n>] [--grant-ro <path>] [--pass-env <VAR>] [--allow-network]',
    '                 [--receipt-out <path>] [--repo <path>] [--allowlist <path>] [--dry-run]',
  ].join('\n'));
}

function parseIntStrict(raw, flagName) {
  if (!/^\d+$/.test(String(raw).trim())) throw new Error(`${flagName} must be an integer (got ${JSON.stringify(raw)})`);
  return Number.parseInt(String(raw).trim(), 10);
}

async function main(argv = process.argv.slice(2)) {
  const [command, ...rest] = argv;
  if (!command || command === '--help' || command === '-h' || command === 'help') return printHelp();

  if (command === 'check-policy') {
    const { values } = parseArgs({
      args: rest,
      strict: true,
      options: { 'builder-model': { type: 'string' }, 'reviewer-model': { type: 'string' }, allowlist: { type: 'string' }, help: { type: 'boolean', short: 'h' } },
    });
    if (values.help) return printHelp();
    if (!values['builder-model'] || !values['reviewer-model']) {
      throw new Error('check-policy requires --builder-model <id> and --reviewer-model <id>');
    }
    const allowlist = loadFlagshipAllowlist({ configPath: values.allowlist });
    const result = validateReviewerPolicy({ builderModel: values['builder-model'], reviewerModel: values['reviewer-model'], allowlist });
    console.log(JSON.stringify(result, null, 2));
    if (!result.ok) {
      for (const err of result.errors) console.error('policy error:', err);
      process.exitCode = 1;
    }
    return;
  }

  if (command === 'verify-receipt') {
    const { values } = parseArgs({
      args: rest,
      strict: true,
      options: { receipt: { type: 'string' }, 'head-sha': { type: 'string' }, allowlist: { type: 'string' }, help: { type: 'boolean', short: 'h' } },
    });
    if (values.help) return printHelp();
    if (!values.receipt || !values['head-sha']) {
      throw new Error('verify-receipt requires --receipt <path> and --head-sha <sha>');
    }
    let receiptData;
    try {
      receiptData = JSON.parse(fs.readFileSync(values.receipt, 'utf8'));
    } catch (error) {
      const result = { ok: false, errors: [`failed to read receipt ${values.receipt}: ${error.message}`], receipt: null };
      console.log(JSON.stringify(result, null, 2));
      console.error('receipt error:', result.errors[0]);
      process.exitCode = 1;
      return;
    }
    const allowlist = loadFlagshipAllowlist({ configPath: values.allowlist });
    const result = verifyBlindReviewReceipt(receiptData, values['head-sha'], { allowlist });
    console.log(JSON.stringify(result, null, 2));
    if (!result.ok) {
      for (const err of result.errors) console.error('receipt error:', err);
      process.exitCode = 1;
    }
    return;
  }

  if (command === 'review') {
    const { values } = parseArgs({
      args: rest,
      strict: true,
      options: {
        base: { type: 'string' }, head: { type: 'string' }, 'builder-model': { type: 'string' },
        'reviewer-model': { type: 'string' }, goal: { type: 'string' },
        'design-principles': { type: 'string', multiple: true }, journeys: { type: 'string' },
        'max-rounds': { type: 'string' }, runner: { type: 'string' }, 'receipt-out': { type: 'string' },
        account: { type: 'string' }, 'ap-socket': { type: 'string' }, 'reasoning-effort': { type: 'string' },
        'timeout-seconds': { type: 'string' },
        'grant-ro': { type: 'string', multiple: true }, 'pass-env': { type: 'string', multiple: true },
        'allow-network': { type: 'boolean' },
        repo: { type: 'string' }, allowlist: { type: 'string' }, 'dry-run': { type: 'boolean' },
        help: { type: 'boolean', short: 'h' },
      },
    });
    if (values.help) return printHelp();
    const maxRounds = values['max-rounds'] !== undefined ? parseIntStrict(values['max-rounds'], '--max-rounds') : MAX_REVIEW_ROUNDS;
    const timeoutSeconds =
      values['timeout-seconds'] !== undefined
        ? parseIntStrict(values['timeout-seconds'], '--timeout-seconds')
        : DEFAULT_LLMFS_TIMEOUT_SECONDS;
    const allowlist = loadFlagshipAllowlist({ configPath: values.allowlist });
    const result = await runBlindReviewAsync({
      repo: values.repo || process.cwd(), base: values.base, head: values.head,
      builderModel: values['builder-model'], reviewerModel: values['reviewer-model'],
      goal: values.goal, designPrinciples: values['design-principles'], journeys: values.journeys,
      maxRounds, runner: values.runner, account: values.account, apSocket: values['ap-socket'],
      reasoningEffort: values['reasoning-effort'], timeoutSeconds, receiptOut: values['receipt-out'],
      grantRo: values['grant-ro'], allowNetwork: Boolean(values['allow-network']), passEnv: values['pass-env'],
      allowlist, dryRun: Boolean(values['dry-run']),
    });
    if (result.dry_run) return console.log(JSON.stringify(result, null, 2));
    console.log(JSON.stringify(result.receipt ?? result, null, 2));
    if (!result.ok) {
      for (const err of result.errors ?? []) console.error('review error:', err);
      process.exitCode = result.exitCode ?? 1;
    }
    return;
  }

  throw new Error(`unknown subcommand "${command}" (expected check-policy, verify-receipt, or review)`);
}

function isMainModule() {
  if (!process.argv[1]) return false;
  try {
    return pathToFileURL(fs.realpathSync(process.argv[1])).href === import.meta.url;
  } catch {
    return pathToFileURL(path.resolve(process.argv[1])).href === import.meta.url;
  }
}

if (isMainModule()) {
  main().catch((error) => {
    console.error('error:', error.message);
    process.exitCode = 2;
  });
}
