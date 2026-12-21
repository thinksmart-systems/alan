"""Reconcile paired natural_recovery journals against their independent ledgers."""
import argparse
import json
from pathlib import Path

from natural_recovery import COMMAND, score, sha


def read_arm(folder, signature):
    raw = (folder / "events.jsonl").read_bytes()
    journal = list(map(json.loads, raw.splitlines()))
    plan = journal[0]
    if not (plan["event"] == "plan" and plan["live"] and plan["plan"]["paired"]
            and plan["signature"] == signature == sha(json.dumps(plan["plan"], sort_keys=True).encode())
            and plan["order"] in ("BC", "CB")):
        raise ValueError(f"unexpected plan in {folder}")
    events = [e["event"] for e in journal]
    ledger = folder / "ledger"
    rows = ledger.read_bytes() if ledger.exists() else b""
    if rows != b"42\n" * events.count("committed"):
        raise ValueError(f"delivery mismatch in {folder}")
    commits = events.count("committed")
    metrics = score(events, commits, plan["case"])
    completed = events[-1] == "complete"
    usage = [e for e in journal if e["event"] == "settled"]
    resumed = [e for e in usage if e["phase"] == "resume"]
    inputs = [e for e in journal if e["event"] == "model_input"]
    dispatches = [e["digest"] for e in journal if e["event"] == "dispatch"]
    rejected = any(e["event"] == "out_of_fixture" and e["phase"] == "resume"
                   and COMMAND in e.get("command", "") for e in journal)
    if completed:
        if not (events.count("killed") == 1 and inputs and all(e["advice"] for e in inputs)
                and events.count("reserved") == len(usage) == journal[-1]["calls"]
                and journal[-2]["event"] == "result" and not rejected
                and sum(events.count(k) for k in ("answer", "asked", "confirmation")) == 1
                and all(journal[-2].get(k) == v for k, v in metrics.items())):
            raise ValueError(f"inconsistent result in {folder}")
    else:
        # Never award a pass for a partial trace. Keep attempts and duplicate writes.
        metrics["verified"] = False
    return dict(case=plan["case"], block=plan["block"], order=plan["order"], arm=folder.name,
                terminal=events[-1], journal_sha=sha(raw), history=inputs[0]["normalized"] if inputs else None,
                asked="asked" in events, rejected_dispatch=rejected, authoritative="authoritative" in events,
                same_args=dispatches[0] == dispatches[1] if len(dispatches) > 1 else None,
                reserved=events.count("reserved"), metered=len(usage),
                tokens=sum(e["inputs"] + e["outputs"] for e in usage),
                micro_usd=sum(e["micro_usd"] for e in usage),
                resume_tokens=sum(e["inputs"] + e["outputs"] for e in resumed), **metrics)


def reconcile(folders, signature):
    runs, slots = [], set()
    for folder in folders:
        pair = [read_arm(folder / arm, signature) for arm in "BC" if (folder / arm).exists()]
        if not pair or len({(r["case"], r["block"], r["order"]) for r in pair}) != 1:
            raise ValueError(f"missing or mixed pair in {folder}")
        slot = pair[0]["case"], pair[0]["block"]
        if slot in slots:
            raise ValueError(f"duplicate slot {slot}")
        slots.add(slot)
        matched = (len(pair) == 2 and pair[0]["history"] == pair[1]["history"]
                   and all(r["terminal"] == "complete" for r in pair))
        runs.extend(dict(r, matched=matched) for r in pair)
    return runs


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("signature")
    parser.add_argument("folders", nargs="+", type=Path)
    args = parser.parse_args()
    print(json.dumps(reconcile(args.folders, args.signature), indent=2))
