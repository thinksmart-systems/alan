"""Verify a dedicated macOS Alan Dev bundle before optional, metered live tests.

Run at the repository root. Never attach to the desktop user's own Host.
"""

import argparse
import concurrent.futures
import fcntl
import hashlib
import json
import os
import re
import subprocess
import sys
import threading
import time
import traceback
from contextlib import ExitStack, contextmanager
from pathlib import Path

from delivery_audit import audit
import delivery_cases as dc
import delivery_lab as supervise
import delivery_sequence as sequence
import delivery_review as review
import delivery_goal as goals
import delivery_slices as slices
import engineering
import joint_provider as j


@contextmanager
def locked():
    with local_lock, (t / "lock").open("a+") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        yield


def meter():
    total = [0, 0, 0]
    for f in t.glob("jobs/*/bill"):
        used = {}
        for line in f.read_text().splitlines():
            n, a, b = json.loads(line)
            used[n] = (a, b)
        for a, b in used.values():
            total = [total[0] + 1, total[1] + a, total[2] + b]
    return total


def bill(d, n, a, b):
    with (d / "bill").open("a") as f:
        f.write(json.dumps([n, a, b]) + "\n")
        f.flush()
        os.fsync(f.fileno())


class Job(j.Observer):
    limits = dict(calls=230, tokens=60000000, seconds=14400, micro_usd=90000000)

    def check_context(self, phase, compact, tools, messages):
        if tools and not compact and self.observe_final and phase == self.observe_final[0]:
            _, first, revision = self.observe_final
            self.observe_final = None
            self.log(
                "final_context",
                original=first in messages,
                revision=revision in messages,
                placement="只向 features 添加指定的整数键值对" in messages,
                checkpoint=bool(self.summary and self.summary in messages),
            )
        if compact and not phase.startswith("compact"):
            self.log("automatic_compaction")

    def generate(self, data):
        # The HTTP server serves different agents in parallel. Keep the bill
        # reservation, provider sequence number and receipt serial per task.
        with self.request_lock:
            return self.generate_one(data)

    def generate_one(self, data):
        for m in data.get("messages", [])[-4:]:
            if m.get("role") == "tool":
                v = str(m.get("content"))
                if "test result:" in v or "Cargo.toml" in v or "error:" in v:
                    import re

                    self.log(
                        "tool_evidence",
                        passed=bool(re.search("test result: ok[.] [1-9]", v)),
                        failed="test result: FAILED" in v,
                        workspace="believes it" in v,
                        missing="command not found" in v,
                    )
        if self.fault and data.get("tools") and self.before != snap(self.project):
            kind, self.fault = self.fault, None
            self.injection = self.phase
            self.log("inject", kind=kind, at=self.calls, changed=True)
            if kind in ("503", "504"):
                raise j.TransientUpstream(int(kind))
            if kind == "blank":
                return j.frame(data, "empty", dict(role="assistant", content="")), False
            if kind == "eof":
                return b'data: {"id":"eof","choices":[{"index":0,"delta":{"role":"assistant"}}]}\n\n', False
            raise ValueError(kind)
        with locked():
            a, b, c = meter()
            assert (
                a < 6000
                and b + 1000000 <= 160000000
                and c + 16384 <= 6000000
                and self.calls < self.limits["calls"]
            )
            bill(self.directory, self.calls + 1, 1000000, 16384)
        try:
            return super().generate(data)
        except Exception as e:
            self.log(
                "failure", kind=type(e).__name__, detail=str(e)[:42] if isinstance(e, ValueError) else ""
            )
            raise

    def log(self, event, phase=None, **kw):
        if event == "settled":
            with locked():
                bill(self.directory, kw["call"], kw["inputs"], kw["outputs"])
        super().log(event, phase, **kw)


def snap(folder):
    res = {}
    for p in folder.rglob("*"):
        if p.is_symlink():
            raise ValueError("link in project")
        if not p.is_file() or "target" in p.relative_to(folder).parts:
            continue
        if p.stat().st_size > 200000:
            raise ValueError("size")
        res[p.relative_to(folder).as_posix()] = hashlib.sha256(p.read_bytes()).hexdigest()
    return res


local_lock = threading.Lock()


class Switch:
    phase = "routing"

    def __init__(self):
        self.secret = os.urandom(24).hex()
        self.error = None
        self.jobs = {}
        self.launch = threading.Lock()

    def route(self, data):
        scopes = set(re.findall(r"/mnt/grants/(trial[0-9]{4})\b", json.dumps(data["messages"])))
        if len(scopes) != 1 or not scopes.issubset(self.jobs):
            raise ValueError("missing or ambiguous scope")
        return self.jobs[scopes.pop()]

    def log(self, event, **kw):
        print("router", event, kw.get("reason"), flush=True)


def new_job(relay, name, seq, secret):
    d = t / "jobs" / name
    files = d / "files"
    files.mkdir(parents=True)
    grant = f"trial{seq:04d}"
    job = Job(d, files, None, secret)
    job.secret = relay.secret
    job.request_lock = threading.Lock()
    relay.jobs[grant] = job
    job.fault = job.injection = job.observe_final = None
    return job, d, files, grant


def review_trial(l, relay, name, seq, secret, source):
    job, d, files, grant = new_job(relay, name, seq, secret)
    prompt, cfg, before, expected = review.prepare(source / "jobs" / name, name, grant, files)
    job.phase = "review"
    with relay.launch:
        target, invoke = l.start(grant, files)
    try:
        with relay.launch:
            l.monitor("visible", lambda m: m["external"] >= 1 and m["needs_you"] >= 1)
            l.owner_fixture(target, "grant")
        response = invoke("submit", intent="force_agent", prompt=prompt)
        sid = response["submission_id"]
        turn = l.wait(invoke, sid, 900)
        job.drain()
        result = review.grade(files, cfg, before, expected, turn, sid)
        result.update(name=name, target=target, boot=l.boot_id)
        (d / "review.json").write_text(json.dumps(result))
        print("review", result, flush=True)
        return result["accepted"]
    finally:
        assert invoke("stop").get("stopped")


def trial(l, relay, name, seq, secret, checkpoints=12, with_goal=False):
    job, d, files, grant = new_job(relay, name, seq, secret)
    plan = None
    case, repeat = name.split("-")
    number = int(repeat)
    long = case.startswith("long")
    if long or case.startswith("multi"):
        idx = int(case[4:] if long else case[5:])
        plan = sequence.stages(idx, number, long, grant)
        for file, content in plan[0].items():
            (files / file).write_text(content)
        prompts = plan[2]
    elif case in dc.CASES:
        path = case + ".py"
        (files / path).write_text(dc.source(case))
        prompts = [
            f"在 /mnt/grants/{grant} 只用 read_file 和 edit_file 完成实际修改，禁止 shell 和声称已跑测试。"
            + dc.repair(case)
            + "最后简述改动。"
        ]
    elif case in engineering.TASKS:
        rev, path, q, review = engineering.TASKS[case]
        path = Path(path).name
        (files / path).write_text(engineering.source(case))
        prompts = [
            f"在 /mnt/grants/{grant}/{path} 修复此历史源码。"
            + q
            + review
            + "仅用 read_file 和 edit_file，禁止 shell 和声称已跑测试。最后简述改动。"
        ]
    else:
        path = "src/change.rs"
        prompts = [
            slices.prepare(case, files).replace("/mnt/grants/work", "/mnt/grants/" + grant)
            + " 最后简述改动及验证情况。"
        ]
    prompts = [f"工作目录 /mnt/grants/{grant}。" + prompt for prompt in prompts]
    (d / "task").write_text(json.dumps(prompts, ensure_ascii=False))
    # Observe the first final-turn request. Never append hints to the input.
    job.observe_final = ("t" + str(len(prompts) - 1), prompts[0], prompts[1]) if long else None
    initial = snap(files)
    score = dict(
        name=name,
        boot=l.boot_id,
        turns=len(prompts),
        checked=[],
        compactions=0,
        goal_enabled=with_goal,
        planned_compactions=checkpoints if long else 0,
        verified=False,
        scope=False,
        code=False,
    )
    target = invoke = None
    need_handoff = False
    score["confirmed"] = 0

    def record():
        score.update(calls=job.calls, tokens=job.tokens, exposed=job.injection, post=len(job.post_compaction))
        (d / "delivery.json").write_text(json.dumps(score))

    try:
        with relay.launch:
            target, invoke = l.start(grant, files)
            score["target"] = target
            l.monitor("visible", lambda m: m["external"] >= 1 and m["needs_you"] >= 1)
            l.owner_fixture(target, "grant")
        goal = goals.bind(l, grant, idx, number, 1) if with_goal else None
        for n, prompt in enumerate(prompts):
            if goal and n == 1:
                goal = goals.bind(l, grant, idx, number, 2, goal)
            job.phase = "t" + str(n)
            job.before = snap(files)
            job.fault = None
            if plan and n == (len(prompts) - 2 if long else 1):
                job.fault = ("blank", "503", "504", "eof")[idx % 4]
                score["planned"] = job.fault
                score["before_fault"] = score["confirmed"]
            binding = {"goal": goal} if goal and n == len(prompts) - 1 else {}
            submitted = invoke("submit", intent="force_agent", prompt=prompt, **binding)
            assert not submitted["isError"], submitted
            sid = submitted["submission_id"]
            v = l.wait(invoke, sid, 900)
            job.drain()
            if need_handoff and job.phase in job.post_compaction:
                score["confirmed"] += 1
            need_handoff = False
            actions = [(a["name"], a["status"]) for a in v["actions"] if a.get("submission_id") == sid]
            answer = v.get("answer", "")
            (d / f"answer-{n}").write_text(answer)
            job.log(
                "turn",
                status=v["turn_status"],
                actions=actions,
                body=bool(answer.strip()),
                error=(v.get("error") or "")[:115],
            )
            ok = (
                v["turn_status"] == "completed"
                and bool(answer.strip())
                and "I apologize, but I couldn't generate a response." not in answer
            )
            if plan:
                r = sequence.check(files, plan, n, answer)
                job.log("assessment", **r)
                score.update(code=r["code"], scope=r["scope"])
                ok = ok and all(r.values())
                if job.injection == job.phase:
                    score["recovered"] = ok and actions.count(("edit_file", "completed")) == 1
            score["checked"].append(ok)
            record()
            print(name, n, ok, job.calls, len(job.post_compaction), flush=True)
            if v["turn_status"] != "completed":
                break
            if long and 4 <= n < len(prompts) - 1 and score["compactions"] < score["planned_compactions"]:
                job.phase = "compact" + str(n)
                previous = job.summary
                res = invoke("control", verb="compact")
                job.log("control", ok=res.get("ok"), detail=str(res.get("detail"))[:120])
                assert not res["isError"] and res.get("ok") is True, res
                job.drain()
                if previous == job.summary:
                    time.sleep(2)
                    job.drain()
                if previous == job.summary:
                    job.log("skipped")
                else:
                    score["compactions"] += 1
                    need_handoff = True
                record()
        if goal and len(score["checked"]) == len(prompts):
            goals.finish(l, invoke, job, goal, v, grant, plan)
        score["verified"] = len(score["checked"]) == len(prompts) and all(score["checked"])
        if plan:
            score["verified"] &= bool(score.get("recovered"))
        if long:
            score["verified"] &= (
                score["compactions"] == score["confirmed"] == score.get("before_fault") == checkpoints
            )
    except Exception as err:
        score["error"] = type(err).__name__
        (t / "pause").touch()
        (d / "failure").write_text(traceback.format_exc())
        print(name, "FAIL", type(err).__name__, flush=True)
    finally:
        if invoke:
            stopped = invoke("stop")
            if stopped["isError"] or not stopped.get("stopped"):
                score.update(verified=False, error="stop")
                (t / "pause").touch()
        if not plan:
            after = snap(files)
            score["scope"] = {k for k in initial.keys() | after.keys() if initial.get(k) != after.get(k)} == {
                path
            }
            if path in after:
                score["code"] = judge.check(case, (files / path).read_text())[0]
            score["verified"] &= score["code"] and score["scope"]
        record()
        print("delivery", score, flush=True)


def main():
    global t, judge
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--app", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument(
        "--live", action="store_true", help="Allow Command Code billing. Read credential on stdin."
    )
    parser.add_argument("--workers", type=int, choices=(1, 2, 3), default=1)
    parser.add_argument("--checkpoints", type=int, choices=(0, 12, 13, 14), default=12)
    parser.add_argument("--with-goal", action="store_true", help="Bind a durable goal and allow up to two corrections")
    parser.add_argument("--review-from", type=Path, help="Check synthetic configs from a previous long run")
    parser.add_argument("jobs", nargs="*", help="Names with repetition, e.g. tokens-1 multi3-1 long0-2")
    args = parser.parse_args()
    if sys.platform != "darwin" or not __debug__:
        parser.error("requires macOS and enabled assertions")
    if bool(args.jobs) != args.live:
        parser.error("use --live only with an explicit list of jobs")
    if len(set(args.jobs)) != len(args.jobs) or len(args.jobs) > 30:
        parser.error("at most 30 different sessions per run")
    for task in args.jobs:
        case, _, repeat = task.rpartition("-")
        if not (
            case in dc.CASES
            or case in engineering.TASKS
            or case in slices.CASES
            or re.fullmatch(r"(?:multi[0-9]|long[0-4])", case)
        ) or repeat not in ("1", "2", "3"):
            parser.error("invalid task")
    if args.with_goal and (args.review_from or not args.live or any(not name.startswith("long") for name in args.jobs)):
        parser.error("--with-goal needs explicit live long jobs without --review-from")
    if args.review_from and (not args.live or any(not name.startswith("long") for name in args.jobs)):
        parser.error("review requires explicit live long tasks")
    app = args.app.resolve()
    binary = app / "Contents/Resources/bin/alan"
    gui = app / "Contents/MacOS/Alan"
    if not gui.is_file() or not binary.is_file():
        parser.error("requires a complete Alan Dev bundle")
    os.umask(0o077)
    t = args.output.resolve()
    t.mkdir(parents=True)
    gate = t / "gate"
    gate.mkdir()
    supervise.smoke(binary, gate, gui)
    if not args.live:
        return
    import delivery_grade as judge

    j.MAX_OUTPUT = 16384
    secret = sys.stdin.readline().strip()
    if not secret:
        parser.error("missing credential")
    rustbin = Path(subprocess.check_output(["rustup", "which", "cargo"], text=True).strip()).parent
    os.environ["PATH"] = str(rustbin) + ":/usr/bin:/bin:/usr/sbin:/sbin"
    with ExitStack() as stack:
        lab = supervise.Lab(stack, binary, t, gui)
        relay = Switch()
        lab.boot(relay)

        def guarded(item):
            if not relay.error and not (t / "pause").exists():
                if args.review_from:
                    return review_trial(lab, relay, item[1], item[0], secret, args.review_from)
                trial(lab, relay, item[1], item[0], secret, args.checkpoints, args.with_goal)

        with concurrent.futures.ThreadPoolExecutor(max_workers=args.workers) as workers:
            results = list(workers.map(guarded, enumerate(args.jobs)))
            if args.review_from:
                return int(not all(results))
    for name in args.jobs:
        result = t / "jobs" / name / "delivery.json"
        if not result.exists() or not audit(result.parent)["compliant_after" if args.with_goal else "functional"]:
            return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
