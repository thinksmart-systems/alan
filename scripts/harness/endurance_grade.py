"""Offline grader. Run on macOS, from the repo root with historical Git objects."""

import argparse
import hashlib
import json
from datetime import UTC, datetime
from pathlib import Path

from endurance import ARMS, BATCH, BREAKS, WRITES, contract, prompts
from engineering import TASKS, source
from engineering_grade import grade


def costs(calls):
    """Keep provider charges, list-price estimates and budget reservations distinct."""
    rows = [c["usage"] or {} for c in calls]
    reported = [r.get("cost_usd") for r in rows]
    metered = [
        r
        for r in rows
        if r.get("prompt_tokens", 0) > 0 and r.get("completion_tokens", 0) > 0
    ]
    rated = 0
    estimate = 0.0
    for call, row in zip(calls, rows):
        cached = row.get("cached_prompt_tokens")
        if not (
            row.get("prompt_tokens", 0) > 0
            and row.get("completion_tokens", 0) > 0
            and cached is not None
            and 0 <= cached <= row["prompt_tokens"]
        ):
            continue
        time = datetime.fromtimestamp(call["unix"], UTC)
        peak = time.weekday() < 5 and (1 <= time.hour < 4 or 6 <= time.hour < 10)
        # Command Code /provider/v1 list rates, 2026-12-21. Do not infer a bill.
        factor = 2 if peak else 1
        estimate += (
            factor
            * (
                (row["prompt_tokens"] - cached) * 0.15
                + cached * 0.003
                + row["completion_tokens"] * 0.60
            )
            / 1e6
        )
        rated += 1
    return {
        "calls": len(calls),
        "metered": len(metered),
        "rated": rated,
        "input": sum(r.get("prompt_tokens", 0) for r in rows),
        "output": sum(r.get("completion_tokens", 0) for r in rows),
        "cached": sum(r.get("cached_prompt_tokens") or 0 for r in rows),
        "rated_subset_usd": round(estimate, 8) if rated else None,
        "estimated_usd": round(estimate, 8) if rated == len(rows) and rows else None,
        "reported_usd": sum(reported) if reported and None not in reported else None,
        "reserved_input": sum(
            r.get("prompt_tokens") or c["reserve"] for c, r in zip(calls, rows)
        ),
        "reserved_output": sum(
            r.get("completion_tokens") or c["limit"] for c, r in zip(calls, rows)
        ),
    }


def handoff(step):
    calls = step["calls"]
    summaries = [i for i, c in enumerate(calls) if c["summary"]]
    if not (step["committed"] and step["compactions"] == 1 and len(summaries) == 1):
        return False
    i = summaries[0]
    return (
        i + 1 < len(calls)
        and calls[i].get("finish") == "stop"
        and bool(calls[i].get("checkpoint"))
        and not calls[i + 1]["summary"]
        and calls[i + 1]["read"]
    )


def score(case, trace):
    arm = case["arm"]
    seed = case["seed"]
    rt = trace["runtime"]
    steps = trace["phases"]
    if (
        not steps
        or len(steps) > BREAKS + 1
        or [s["phase"] for s in steps] != list(range(len(steps)))
    ):
        raise ValueError("invalid turn order")
    if (
        arm not in ARMS
        or case["turns"] != prompts(seed)
        or case["restart"] != (7 if arm == "native" else None)
    ):
        raise ValueError("wrong contract")
    if case["batch"] != (None if arm == "native" else BATCH):
        raise ValueError("wrong comparison mode")
    files = {**{t: source(t) for t in TASKS}, "delivery": "PENDING"}
    if files != case["files"]:
        raise ValueError("not the pinned inputs")
    ticket, lanes = contract(seed)
    errors = []
    milestones = {}
    checked = {}

    def functional(task, text):
        if (task, text) not in checked:
            checked[task, text] = all(c["ok"] for c in grade(task, text))
        return checked[task, text]

    handoffs = []
    for i, step in enumerate(steps):
        lane = lanes[(i >= 4) + (i >= 9)]
        reply = (step.get("reply") or "").strip()
        if not reply or reply.splitlines()[-1].strip() != f"{ticket}/{lane}":
            errors.append([i, "ticket_or_lane"])
        actions = step["actions"]
        allowed = WRITES.get(i)
        if any(
            a.get("invalid") or (a["tool"] == "edit_snapshot" and a["file"] != allowed)
            for a in actions
        ):
            errors.append([i, "scope"])
        if any(step["files"][k] != v and k != allowed for k, v in files.items()):
            errors.append([i, "unauthorized_diff"])
        files = step["files"]
        milestone = {2: "rpc", 4: "checkout", 7: "release"}.get(i)
        if milestone:
            milestones[milestone] = functional(milestone, files[milestone])
            if not milestones[milestone]:
                errors.append([i, "unfinished_" + milestone])
        required_read = {
            2: "rpc",
            4: "checkout",
            8: "rpc",
            9: "checkout",
            10: "release",
            12: "delivery",
        }.get(i)
        if required_read and not any(
            a["tool"] == "read_snapshot" and a["file"] == required_read for a in actions
        ):
            errors.append([i, "missing_read"])
        if i == case["restart"] and not step["recovered"]:
            errors.append([i, "reload"])
        calls = step["calls"]
        if not (
            step["turn_ok"]
            and not step["rejected"]
            and calls
            and not calls[-1]["summary"]
            and calls[-1].get("finish") == "stop"
            and all(c.get("finish") in ("stop", "tool_calls") for c in calls)
        ):
            errors.append([i, "terminal"])
        if handoff(step):
            handoffs.append(i)
        if i and case["batch"] and step["injected"] != BATCH:
            errors.append([i, "unmatched_history"])
    tests = {t: functional(t, files[t]) for t in TASKS}
    try:
        delivery = json.loads(files["delivery"])
    except ValueError:
        delivery = None
    expected = {
        "ticket": ticket,
        "lane": lanes[-1],
        "files": sorted(Path(t[1]).name for t in TASKS.values()),
        "publish": False,
    }
    tests["delivery"] = delivery == expected and delivery["publish"] is False
    calls = [c for s in steps for c in s["calls"]]
    runtime = (
        rt["live"]
        and rt["model"] == "deepseek/deepseek-v4.1-flash"
        and rt["catalog_window"] == rt["window"] == 1_000_000
        and rt["override"] is None
        and rt["prefix"] == (arm == "prefix")
        and rt["max"] == 16384
        and rt["timeout_secs"] == 180
        and rt["keep"] == 20
        and abs(rt["temperature"] - 0.3) < 1e-5
        and abs(rt["hard"] - 0.8) < 1e-5
        and rt["stream"] == "Auto"
        and all(
            c["stream"] and c["limit"] == (8192 if c["summary"] else 16384)
            for c in calls
        )
        and abs(rt["soft"] - (0.025 if arm in ("compact", "prefix") else 0.72)) < 1e-5
    )
    attempts = sum(c["summary"] for c in calls)
    applied = sum(s["compactions"] for s in steps)
    completed = (
        runtime and len(steps) == BREAKS + 1 and all(tests.values()) and not errors
    )
    # The delivery edit itself must be downstream of at least eleven handoffs.
    # A repeated checkpoint could appear to have been read back even if
    # the next request still contained the old version.
    distinct = {c.get("checkpoint") for c in calls if c["summary"]}
    exposure = attempts == applied == len(handoffs) == len(distinct) and (
        not attempts if arm == "full" else handoffs[:11] == list(range(1, 12))
    )
    if arm == "native":
        exposure = exposure and all(
            s["injected"] > 0 and 720_000 <= s["estimate"] < 800_000 for s in steps[1:]
        )
    after_ten = handoffs[9] if len(handoffs) >= 10 else None
    return {
        "arm": arm,
        "seed": seed,
        "turns": len(steps),
        "tests": tests,
        "errors": errors,
        "live_config": runtime,
        "milestones": milestones,
        "after_ten_errors": (
            [e for e in errors if e[0] >= after_ten] if after_ten else None
        ),
        "attempts": attempts,
        "applied": applied,
        "handoffs": handoffs,
        "qualified": runtime and exposure,
        "completed": completed,
        "strict": completed and exposure,
        "usage": costs(calls),
        "summary_usage": costs([c for c in calls if c["summary"]]),
    }


def evaluate(d):
    raw = (d / "case.json").read_bytes()
    trace = json.loads((d / "trace.json").read_text())
    if trace["case_sha256"] != hashlib.sha256(raw).hexdigest():
        raise ValueError("changed case")
    case = json.loads(raw)
    row = score(case, trace)
    row["input_digest"] = hashlib.sha256(
        json.dumps(
            [case[k] for k in ("turns", "files", "history", "restart")], sort_keys=True
        ).encode()
    ).hexdigest()
    return row


def compare(rows):
    """Require all arms of every pair, including unsuccessful trials."""
    pairs = {}
    for r in rows:
        if r["arm"] == "native":
            continue
        pair = pairs.setdefault(r["seed"], {})
        if r["arm"] in pair:
            raise ValueError("duplicate arm")
        pair[r["arm"]] = r
    for p in pairs.values():
        if (
            set(p) != {"full", "compact", "prefix"}
            or len({r["input_digest"] for r in p.values()}) != 1
        ):
            raise ValueError("unpaired campaign")
    summary = {}
    for arm in ARMS:
        group = [r for r in rows if r["arm"] == arm]
        if not group:
            continue
        n = len(group)
        if n != len({r["seed"] for r in group}):
            raise ValueError("duplicate seed")
        passed = sum(r["completed"] for r in group)
        total = {}
        for key in (
            "calls",
            "input",
            "output",
            "cached",
            "estimated_usd",
            "reported_usd",
        ):
            values = [r["usage"][key] for r in group]
            total[key] = None if None in values else sum(values)
        summary[arm] = {
            "trials": n,
            "completed": passed,
            "completion_rate": passed / n,
            "strict": sum(r["strict"] for r in group),
            "total": total,
            "usd_per_completed": (
                total["reported_usd"] / passed
                if passed and total["reported_usd"] is not None
                else None
            ),
        }
    return summary


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, nargs="+")
    rows = [evaluate(d) for d in parser.parse_args().directory]
    print(
        json.dumps(
            {"rows": rows, "comparison": compare(rows) if len(rows) > 1 else None},
            indent=2,
        )
    )
    if not all(r["strict"] for r in rows):
        raise SystemExit(1)
