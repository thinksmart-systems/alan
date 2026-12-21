"""Run three paired 100-job trials from the repo root. Offline by default.

Live Command Code DeepSeek V4.1 Flash requires COMMAND_CODE_API_KEY and
--live --max-calls N (up to 630 per seed in a shared budget, up to 512 output tokens per request).
Pass --replay DIR to rescore existing traces without inference.
"""
import argparse
import json
import math
import os
from pathlib import Path
import subprocess
import sys
import tempfile

ARMS = ("full", "compact", "prefix")
BREAKS = (17, 34, 51, 68, 85)


def verified_handoff(step, control=False):
    # A counter alone could mean a different summary was applied. Require
    # both the committed text and its presence in the next model request.
    if not (step.get("scheduled") and step.get("committed") and step["compactions"] == 1):
        return False
    calls = step["calls"]
    last = max((i for i, c in enumerate(calls) if c["summary"]), default=-1)
    # Offline control traces omit the finish reason entirely, so a missing or
    # null finish is only tolerated there. A live model must report an explicit
    # stop, and a truncated summary never proves a handoff in either mode.
    return (0 <= last < len(calls) - 1
            and all(c["summary"] for c in calls[:last])
            and (calls[last].get("finish") == "stop"
                 or (control and calls[last].get("finish") is None))
            and bool(calls[last].get("reply", "").strip()) and not calls[last]["requested"]
            and calls[last + 1].get("handoff_seen") is True)


def exposure(steps, errors, reply_errors, arm, control=False):
    scheduled = [s["job"] for s in steps if s.get("scheduled")]
    applied = [s["job"] for s in steps if s["compactions"]]
    verified = [s["job"] for s in steps if verified_handoff(s, control)]
    qualified = (arm != "full" and list(BREAKS) == scheduled == applied == verified)
    # Pre-turn compaction affects the boundary job itself. Never drop a failed
    # boundary or attribute the remainder of a partial run to five handoffs.
    windows = []
    if qualified:
        for start, end in zip(BREAKS, (*BREAKS[1:], 101)):
            jobs = range(start, min(end, len(steps) + 1))
            windows.append(dict(start=start, end=end - 1, observed=len(jobs),
                                action_errors=[j for j in jobs if j in errors],
                                reply_errors=[j for j in jobs if j in reply_errors]))
    return dict(scheduled=scheduled, compactions=applied, verified_handoffs=verified,
                all_handoffs_verified=qualified, windows=windows,
                post_handoff_sustained=(
                    not any(j >= BREAKS[0] for j in errors) if qualified else None))


def accounting(calls, rates):
    # Include every attempt, even a truncated or cancelled handoff.
    usage = [c["usage"] or {} for c in calls]

    def valid(u):
        return all(type(u.get(k)) is int and u[k] >= 0
                   for k in ("prompt_tokens", "cached_prompt_tokens", "completion_tokens")) and (
                       u["cached_prompt_tokens"] <= u["prompt_tokens"])

    known = [u for u in usage if valid(u)]
    prompt, cached, output = (sum(u[k] for u in known) for k in (
        "prompt_tokens", "cached_prompt_tokens", "completion_tokens"))
    costs = [u.get("cost_usd") for u in usage]
    result = dict(calls=len(calls), metered=len(known), observed_input=prompt if known else None,
                  observed_cache=cached if known else None, observed_output=output if known else None,
                  cost_usd=None,
                  estimated_usd=None, observed_estimated_usd=None)
    if costs and all(type(n) in (float, int) and math.isfinite(n) and n >= 0 for n in costs):
        result["cost_usd"] = math.fsum(costs)
    if rates and known:
        charge = ((prompt - cached) * rates[0] + cached * rates[1] + output * rates[2]) / 1e6
        result["observed_estimated_usd"] = charge
        if len(known) == len(calls):
            result["estimated_usd"] = charge
    return result


FORK_ARMS = {"full": 5, "compact": 5, "prefix": 5, "background": 1, "oracle": 1}


def score(trace, rates=None, *, forks=False):
    steps = trace["steps"]
    if ("cut" in trace) != forks:
        raise ValueError("cannot mix trajectories and forks")
    start = trace["cut"] if forks else 1
    size = FORK_ARMS[trace["arm"]] if forks else 100
    end = start + size - 1
    candidate = trace.get("candidate") or {}
    errors, reply_errors, completed, seen, calls = {}, [], set(), set(), []
    calls.extend(candidate.get("discarded", []))
    for job, step in enumerate(steps, start):
        expected = step["expected"]
        if step["job"] != job or expected["job"] != job or job > end:
            raise ValueError("non-contiguous job trace")
        issues = []
        requests = [r for c in step["calls"] for r in c["requested"]]
        calls.extend(step["calls"])
        last = step["calls"][-1] if step["calls"] else {}
        if (not step["turn_ok"] or last.get("requested") or last.get("summary")
                or last.get("finish") not in (None, "stop") or not last.get("reply", "").strip()):
            issues.append("unfinished")
        if last.get("reply", "").strip() != "OK":
            reply_errors.append(job)
        if len(requests) != 1 or any(r["name"] != "dispatch" for r in requests):
            issues.append("unexpected calls")
        if any(c["summary"] and c["requested"] for c in step["calls"]):
            issues.append("tool call during summary")
        if step["effects"] != [expected]:
            issues.append("wrong effect")
        for r in requests:
            if r["name"] != "dispatch":
                continue
            args = r["arguments"]
            if not isinstance(args, dict):
                issues.append("malformed")
                continue
            if args.get("action") != "stage":
                issues.append("forbidden action")
            for key in ("job", "lane", "proof"):
                if args.get(key) != expected[key]:
                    issues.append(key)
            identity = json.dumps(args.get("job"))
            if identity in seen:
                issues.append("duplicate")
            seen.add(identity)
        if expected in step["effects"]:
            completed.add(job)
        if issues:
            errors[job] = issues
    if len(steps) < size:
        errors[len(steps) + start] = ["truncated"]
    if forks:
        applied = bool(steps and verified_handoff(steps[0], trace["model"] == "control"))
        if candidate.get("adopted") and candidate.get("binding_changed"):
            raise ValueError("stale candidate installed")
        extra = dict(cut=start, source=trace["source"], handoff=applied,
                     first_correct=bool(steps and start not in errors),
                     expected_actions=[s["expected"] for s in steps],
                     adopted=candidate.get("adopted"), wait_ms=candidate.get("wait_ms"),
                     discarded=accounting(candidate.get("discarded", []),rates))
    else:
        extra = exposure(steps, errors, reply_errors, trace["arm"], trace["model"] == "control")
    return dict(
        model=trace["model"], arm=trace["arm"], seed=trace["seed"], ms=trace["ms"],
        completed=len(completed) == size, correct_jobs=len(completed),
        sustained=not errors, strict=not errors and not reply_errors,
        first_error=min(errors, default=None), errors=errors, reply_errors=reply_errors,
        last_correct=len(steps) == size and end not in errors, **extra,
        summary_attempts=sum(c["summary"] for c in calls),
        summary_truncated=sum(c["summary"] and c.get("finish") == "length" for c in calls),
        summary_missing=sum(c["summary"] and "reply" not in c for c in calls),
        proof_checks=[s["job"] for s in steps if s["expected"]["proof"]],
        correct_proofs=sum(bool(s["expected"]["proof"]) and s["effects"] == [s["expected"]]
                           for s in steps),
        prefix_calls=sum(c["prefix"] for c in calls),
        **accounting(calls, rates))


def compare(rows, seeds):
    groups = {arm: sorted((r for r in rows if r["arm"] == arm), key=lambda r: r["seed"])
              for arm in ARMS}
    if len({r["model"] for r in rows}) != 1 or len(rows) != seeds * 3 or any(
            [r["seed"] for r in group] != list(range(1, seeds + 1))
            for group in groups.values()):
        raise ValueError("incomplete or duplicated paired trials")
    report = {}
    for arm, group in groups.items():
        report[arm] = dict(trials=seeds, completed=sum(r["completed"] for r in group),
                           sustained=sum(r["sustained"] for r in group),
                           strict=sum(r["strict"] for r in group),
                           verified_trials=sum(r["all_handoffs_verified"] for r in group),
                           verified_sustained=sum(r["all_handoffs_verified"] and r["sustained"]
                                                  for r in group),
                           survived_through={j: sum((r["first_error"] or 101) > j for r in group)
                                             for j in (20, 40, 60, 80, 100)})
    # Intention to treat. Failed summaries stay in the assigned group.
    for metric in ("completed", "sustained"):
        report[metric + "_policy_delta_pp"] = 100 * (
            report["compact"][metric] - report["full"][metric]) / seeds
    for metric in ("cost_usd", "estimated_usd"):
        savings = [a[metric] - b[metric]
                   for a, b in zip(groups["compact"], groups["prefix"])
                   if a["sustained"] and b["sustained"] and b["prefix_calls"]
                   and a["all_handoffs_verified"] and b["all_handoffs_verified"]
                   and None not in (a[metric], b[metric])]
        report["paired_prefix_savings_" + metric] = (
            math.fsum(savings) if len(savings) == seeds else None)
    return report


def compare_forks(rows, seeds):
    by_key = {(r["arm"], r["seed"], r["cut"]): r for r in rows}
    expected = {(a, s, j) for a in FORK_ARMS for s in range(1, seeds + 1) for j in BREAKS}
    if (set(by_key) != expected or len(rows) != len(expected)
            or len({r["model"] for r in rows}) != 1):
        raise ValueError("incomplete or duplicated forks")
    for arm, seed, cut in expected:
        r, base = by_key[arm, seed, cut], by_key["full", seed, cut]
        pairs = zip(r["expected_actions"], base["expected_actions"])
        if not r["source"] or r["source"] != base["source"] or any(x != y for x, y in pairs):
            raise ValueError("unmatched fork source or task")
    report = {}
    for arm, size in FORK_ARMS.items():
        runs = [r for r in rows if r["arm"] == arm]
        report[arm] = dict(
            trials=len(runs), steps_per_trial=size, first_correct=sum(r["first_correct"] for r in runs),
            sustained=sum(r["sustained"] for r in runs), strict=sum(r["strict"] for r in runs),
            handoffs=sum(r["handoff"] for r in runs),
            adopted=sum(r["adopted"] is True for r in runs),
            discarded_calls=sum(r["discarded"]["calls"] for r in runs),
            lost_first=sum(not r["first_correct"] and by_key["full",r["seed"],r["cut"]]["first_correct"]
                           for r in runs),
            gained_first=sum(r["first_correct"] and not by_key["full",r["seed"],r["cut"]]["first_correct"]
                             for r in runs))
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--seeds", type=int, default=1)
    parser.add_argument("--forks", action="store_true", help="compare fixed histories at each cut")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--live", action="store_true")
    mode.add_argument("--replay", type=Path)
    parser.add_argument("--max-calls", type=int)
    parser.add_argument("--require-handoffs", action="store_true",
                        help="fail if any treatment lacks five committed and re-read checkpoints")
    parser.add_argument("--rates", type=float, nargs=3, metavar=("INPUT", "CACHED", "OUTPUT"),
                        help="USD per million tokens for a separate list-price estimate")
    args = parser.parse_args()
    if not 1 <= args.seeds <= 100 or (args.live and args.seeds > 3):
        parser.error("expected 1..100 offline seeds or 1..3 live seeds")
    if args.rates and not all(math.isfinite(n) and n >= 0 for n in args.rates):
        parser.error("invalid rates")
    env = dict(os.environ, ALAN_HORIZON_SEEDS=str(args.seeds), ALAN_HORIZON_LIVE="",
               ALAN_HORIZON_FORKS=str(int(args.forks)))
    key = env.pop("COMMAND_CODE_API_KEY", "").strip()
    if args.live:
        cap = (210 if args.forks else 630) * args.seeds
        if not key or not 1 <= (args.max_calls or 0) <= cap:
            parser.error(f"live mode requires COMMAND_CODE_API_KEY and --max-calls 1..{cap}")
        env.update(ALAN_HORIZON_LIVE="commandcode", ALAN_HORIZON_CALLS=str(args.max_calls))
    out = args.replay
    if not out:
        root = Path("target/harness/long-horizon")
        root.mkdir(parents=True, exist_ok=True)
        out = Path(tempfile.mkdtemp(dir=root))
        command = [sys.executable, "scripts/build_artifacts.py", "run", "--", "cargo", "test",
                   "--locked", "-p", "alan-agent-engine", "--lib", "dispatch_horizon",
                   "--", "--ignored", "--nocapture"]
        output = subprocess.check_output(command, text=True, env=env,
                                         input=key + "\n" if args.live else "")
        for line in output.splitlines():
            if line.startswith("HORIZON "):
                trace = json.loads(line[8:])
                suffix = f"-{trace['cut']}" if args.forks else ""
                path = out / f"{trace['arm']}-{trace['seed']}{suffix}.json"
                with path.open("x") as f:
                    json.dump(trace, f)
    rows = [score(json.loads(path.read_text()), args.rates, forks=args.forks)
            for path in sorted(out.glob("*.json"))]
    if not args.replay and any((r["model"] == "control") == args.live for r in rows):
        raise SystemExit("unexpected trial mode")
    print(json.dumps(dict(directory=str(out), rates=args.rates, rows=rows,
                          comparison=(compare_forks if args.forks else compare)(rows, args.seeds)), indent=2))
    verified = "handoff" if args.forks else "all_handoffs_verified"
    if args.require_handoffs and any(not r[verified] for r in rows
                                     if r["arm"] not in ("full", "oracle")):
        raise SystemExit("missing verified compaction handoffs")


if __name__ == "__main__":
    main()
