"""Recheck delivery from local evidence. Export counters only, never prompts, code or responses."""

import argparse
import csv
import json
import re
import sys
from pathlib import Path


def handoffs(events):
    """Count a fresh summary only when the first subsequent foreground request carries it."""
    seen = set()
    confirmed = 0
    pending = None
    compact = {}
    for event in events:
        phase = event["phase"]
        if event["event"] == "reserved":
            if event["compact"]:
                compact[event["call"]] = phase
            elif event["tools"] and pending == phase:
                confirmed += int(event["checkpoint"])
                pending = None
        elif event["event"] == "settled" and event["call"] in compact:
            stage = re.fullmatch(r"compact([0-9]+)", compact[event["call"]])
            if (
                stage
                and event["finish"] == ["stop"]
                and event["text"]
                and not event["proposed"]
                and event["reply"] not in seen
            ):
                seen.add(event["reply"])
                pending = "t" + str(int(stage[1]) + 1)
    return len(seen), confirmed


def final_config(folder, name, n, *, original=False, answer_file=None):
    """Separate a wrong JSON parent from a lost value, without repairing or rescoring a trial."""
    import delivery_sequence as seq

    case, repetition = name.split("-")
    idx = int(case.removeprefix("long").removeprefix("multi"))
    _, path, _, expected, receipt = seq.stages(idx, int(repetition), n == 24, "unused")
    features = expected[-1][0]
    answer = (folder / (answer_file or f"answer-{n - 1}")).read_text()
    try:
        text = seq.snapshot(folder / ("first-pass" if original else "files"))[path]
        actual = json.loads(text, object_pairs_hook=seq.unique)
    except (ValueError, KeyError, OSError):
        return "invalid", seq.has_receipt(answer, receipt)
    desired = dict(schema=1, features=features)
    if json.dumps(actual, sort_keys=True) == json.dumps(desired, sort_keys=True):
        return "exact", seq.has_receipt(answer, receipt)
    top = dict(schema=1, seal=features.pop("seal"), features=features)
    if json.dumps(actual, sort_keys=True) == json.dumps(top, sort_keys=True):
        return "seal_at_root", seq.has_receipt(answer, receipt)
    return "other", seq.has_receipt(answer, receipt)


def goal_verdicts(checks, repairs):
    """Keep the first observation even when a later correction cannot be verified."""
    def proof_at(index):
        event = checks[index]
        proof = event.get("proof")
        if (event.get("attempt") == index and isinstance(proof, dict)
                and proof.get("revision") == 2 and proof.get("id")
                and type(proof.get("accepted")) is bool and not proof.get("error_code")):
            return proof
        return None

    first = proof_at(0) if checks else None
    if first is None:
        return None, None
    initial = first["accepted"]
    if len(checks) != 1 + len(repairs) or len(repairs) > 2:
        return initial, None
    accepted = initial
    for index, repair in enumerate(repairs, 1):
        proof = proof_at(index)
        if (accepted or repair.get("status") != "completed"
                or proof is None or proof["id"] != first["id"]):
            return initial, None
        accepted = proof["accepted"]
    return initial, accepted


def audit(folder):
    score = json.loads((folder / "delivery.json").read_text())
    log = folder / "events.jsonl"
    events = [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []
    charges = [e for e in events if e["event"] == "settled"]
    turns = [e for e in events if e["event"] == "turn"]
    n = score["turns"]
    staged = n > 1
    case = score["name"].split("-")[0]
    completed = len(turns) == n and all(
        e["phase"] == f"t{i}" and e["status"] == "completed" and e["body"]
        for i, e in enumerate(turns)
    )
    summaries, transferred = handoffs(events)
    actions = [name for e in turns for name, status in e["actions"] if status == "completed"]
    injected = [e for e in events if e["event"] == "inject"]
    after = next((e for e in turns if injected and e["phase"] == injected[0]["phase"]), None)
    recovered = bool(
        after
        and len(injected) == 1
        and (not staged or after["phase"] == f"t{n - 2 if n == 24 else 1}")
        and after["status"] == "completed"
        and after["body"]
        and after["actions"].count(["edit_file", "completed"]) == 1
    )
    # Older recordings accepted any nonempty intermediate reply.
    deviations = {
        i for i in range(min(len(turns), n - 1))
        if (folder / f"answer-{i}").read_text().strip() != "DONE"
    }
    long = case.startswith("long")
    planned = score.get("planned_compactions", 12 if long else 0)
    automatic = sum(e["event"] == "automatic_compaction" for e in events)
    before_fault = next((i for i, e in enumerate(events) if e["phase"] == f"t{n - 2}"), len(events))
    # Never infer an uncompacted control from missing telemetry.
    exposure = not long or (
        type(planned) is int
        and planned in (0, 12, 13, 14)
        and summaries == transferred == score.get("before_fault") == planned
        and handoffs(events[:before_fault]) == (planned, planned)
        and (planned > 0 or (
            not automatic
            and not any(e.get("compact") for e in events)
            and {e["phase"] for e in events if e["event"] == "reserved" and e["tools"]}
            >= {f"t{i}" for i in range(n)}
        ))
    )
    repairs = [e for e in events if e["event"] == "correction"]
    checks = [e for e in events if e["event"] == "goal_check"]
    config, receipt = "", ""
    if completed and n in (4, 24):
        config, receipt = final_config(folder, score["name"], n, original=bool(repairs))
    passed = [ok and i not in deviations for i, ok in enumerate(score["checked"])]
    if staged and completed and len(passed) == n:
        passed[-1] &= config == "exact" and receipt is True
    failed = next((i + 1 for i, ok in enumerate(passed) if not ok), "")
    if not failed and (not completed or len(passed) < n):
        failed = min(len(passed), len(turns), n - 1) + 1
    delivered = bool(
        completed and len(passed) == n and all(passed) and score["code"] and score["scope"]
        and (not staged or recovered) and not score.get("error")
    )
    functional = bool(score["verified"] and delivered and exposure)
    constrained = staged or not (folder / "files" / "Cargo.toml").exists()
    extras = sum(name not in {"read_file", "edit_file"} for name in actions) if constrained else 0
    # Never let the model's completion claim, a stale receipt or a repaired
    # final artifact stand in for earlier stages or the first-pass grade.
    enabled = score.get("goal_enabled", False)
    initial, accepted = goal_verdicts(checks, repairs) if enabled and completed else (None, None)
    post_config = config
    after = functional and (not enabled or accepted is True)
    repair_tools = sum(
        name not in {"read_file", "edit_file"}
        for e in repairs for name, status in e["actions"] if status == "completed"
    )
    if repairs and completed:
        post_config, post_receipt = final_config(
            folder, score["name"], n, answer_file=f"repair-answer-{len(repairs)}"
        )
        after = bool(
            accepted and exposure and recovered and not score.get("error")
            and len(passed) == n and all(passed[:-1]) and score["code"] and score["scope"]
            and post_config == "exact" and post_receipt
            and all(e["scope"] and e["body"] and e["status"] == "completed" for e in repairs)
        )
    presence = next((e for e in events if e["event"] == "final_context"), {})
    return dict(
        gate_initial=initial,
        gate_final=accepted,
        repairs=len(repairs),
        post_config=post_config,
        delivered_after=after,
        compliant_after=after and not extras and not repair_tools,
        repair_extras=repair_tools,
        config=config,
        receipt=receipt,
        original_in_final=presence.get("original", ""),
        revision_in_final=presence.get("revision", ""),
        rule_in_final=presence.get("placement", ""),
        length_stops=sum("length" in e["finish"] for e in charges),
        job=score["name"],
        boot=score["boot"],
        target=score.get("target", ""),
        rounds=n,
        observed=len(turns),
        planned_compactions=planned,
        automatic_attempts=automatic,
        exposure_met=exposure,
        passed=sum(passed),
        first_failed=failed,
        delivered=delivered,
        code=bool(score["code"] and (not staged or len(turns) == n)),
        scope=score["scope"],
        answered=completed,
        functional=functional,
        extra_tools=extras,
        off_format=len(deviations),
        compliant=functional and not extras,
        fault=score.get("planned", ""),
        exposed=len(injected),
        recovered=recovered,
        before_fault=score.get("before_fault", ""),
        summaries=summaries,
        carried=transferred,
        ack_misses=sum(e["event"] == "control" and e["ok"] is not True for e in events),
        selftest=any(e["event"] == "tool_evidence" and e["passed"] for e in events),
        requested=sum(e["event"] == "reserved" for e in events),
        receipts=len(charges),
        inputs=sum(e["inputs"] for e in charges),
        outputs=sum(e["outputs"] for e in charges),
        cached=sum(e.get("cached") or 0 for e in charges),
        estimated_usd=round(sum(e["micro_usd"] for e in charges) / 1e6, 6),
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "folders", nargs="+", type=Path, help="job directories with delivery.json and events.jsonl"
    )
    rows = [audit(f) for f in parser.parse_args().folders]
    writer = csv.DictWriter(sys.stdout, fieldnames=list(rows[0]))
    writer.writeheader()
    writer.writerows(rows)


if __name__ == "__main__":
    main()
