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


def final_config(folder, name, n):
    """Separate a wrong JSON parent from a lost value, without repairing or rescoring a trial."""
    import delivery_sequence as seq

    case, repetition = name.split("-")
    idx = int(case.removeprefix("long").removeprefix("multi"))
    _, path, _, expected, receipt = seq.stages(idx, int(repetition), n == 24, "unused")
    features = expected[-1][0]
    answer = (folder / f"answer-{n - 1}").read_text()
    try:
        text = seq.snapshot(folder / "files")[path]
        actual = json.loads(text, object_pairs_hook=seq.unique)
    except (ValueError, KeyError, OSError):
        return "invalid", receipt in answer
    desired = dict(schema=1, features=features)
    if json.dumps(actual, sort_keys=True) == json.dumps(desired, sort_keys=True):
        return "exact", receipt in answer
    top = dict(schema=1, seal=features.pop("seal"), features=features)
    if json.dumps(actual, sort_keys=True) == json.dumps(top, sort_keys=True):
        return "seal_at_root", receipt in answer
    return "other", receipt in answer


def audit(folder):
    score = json.loads((folder / "delivery.json").read_text())
    log = folder / "events.jsonl"
    events = [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []
    charges = [e for e in events if e["event"] == "settled"]
    turns = [e for e in events if e["event"] == "turn"]
    n = score["turns"]
    staged = n > 1
    case = score["name"].split("-")[0]
    completed = len(turns) == n and all(e["status"] == "completed" and e["body"] for e in turns)
    summaries, transferred = handoffs(events)
    actions = [name for e in turns for name, status in e["actions"] if status == "completed"]
    injected = [e for e in events if e["event"] == "inject"]
    after = next((e for e in turns if injected and e["phase"] == injected[0]["phase"]), None)
    recovered = bool(
        after
        and len(injected) == 1
        and after["status"] == "completed"
        and after["body"]
        and after["actions"].count(["edit_file", "completed"]) == 1
    )
    functional = bool(
        score["verified"]
        and completed
        and (not staged or recovered)
        and (not case.startswith("long") or summaries == transferred == score.get("before_fault") == 12)
    )
    # This stricter check is separate from the functional score. It makes deviations
    # such as list_dir or extra prose on an intermediate DONE visible.
    constrained = staged or not (folder / "files" / "Cargo.toml").exists()
    extras = sum(name not in {"read_file", "edit_file"} for name in actions) if constrained else 0
    deviations = sum(
        (folder / ("answer-" + str(i))).read_text().strip() != "DONE" for i in range(min(len(turns), n - 1))
    )
    config, receipt = final_config(folder, score["name"], n) if completed and n in (4, 24) else ("", "")
    presence = next((e for e in events if e["event"] == "final_context"), {})
    return dict(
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
        passed=sum(score["checked"]),
        code=bool(score["code"] and (not staged or len(turns) == n)),
        scope=score["scope"],
        answered=completed,
        functional=functional,
        extra_tools=extras,
        off_format=deviations,
        compliant=functional and not extras and not deviations,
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
