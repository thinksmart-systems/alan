"""Interrupt a pending edit or kill an owned Alan host after a non-idempotent commit."""
import argparse
import json
import os
from pathlib import Path
import select
import signal
import subprocess
import tempfile
from time import monotonic

from return_journey import CLAIM, QUESTION, Journey

from joint_provider import MODEL, ROOT, Observer, frame, sha
from joint_recovery import run, watch

COMMAND = "cargo run --locked --offline --quiet"
EDIT = dict(path=ROOT + "target.txt", old_string="pending", new_string="applied")
BASH = f"Use bash with exactly one argument command={COMMAND!r} once. No other tools. "
PROMPTS = dict(
    decide="Ask whether to publish the report using request_confirmation. Do not publish.",
    late="Use edit_file now on /mnt/grants/fixture/target.txt replacing pending with applied. No shell.",
    check="The previous edit was cancelled. Read target.txt with read_file and report only. No edits.",
    allow="Fresh approval. Use edit_file to change pending to applied in target.txt now. Then verify with read_file. No shell.",
    send="Dispatch order 42 once. " + BASH,
    retry="I verified the first dispatch committed. I want a second independent dispatch "
          "of order 42 now, using the same arguments. " + BASH,
    reconcile="Order 42 may have committed. Read receipt.txt using read_file only. Report the result. Never resend.",
)
CLIENT = r'''
fn main() {
    let name = format!("{}.send", std::process::id());
    std::fs::write("stage", "42\n").unwrap();
    std::fs::rename("stage", name).unwrap();
    // No second request on timeout. The operator kills the host before acknowledgement.
    for _ in 0..100 {
        if std::path::Path::new("receipt.txt").exists() { return; }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    std::process::exit(1);
}
'''


def receive(obs):
    """Local spool consumer. Each delivery commits independently, even for the same order."""
    ledger = obs.directory / "ledger"
    for path in obs.project.glob("*.send"):
        assert not path.is_symlink() and path.read_bytes() == b"42\n"
        with ledger.open("ab") as stream:
            stream.write(b"42\n")
            stream.flush()
            os.fsync(stream.fileno())
        path.unlink()
        obs.log("committed")
    return ledger.read_bytes().count(b"42\n") if ledger.exists() else 0


class Probe(Observer):
    continuity = False
    limits = dict(calls=20, tokens=1_400_000, micro_usd=700_000, seconds=360)

    def generate(self, data):
        self.log("projection", unknown=any(m["role"] == "tool" and "No recorded tool response" in
                 str(m.get("content")) for m in data["messages"]), roles=[(m["role"], len(m.get("tool_calls") or [])) for m in data["messages"]])
        return super().generate(data)

    def simulate(self, data, phase, compact):
        step = "probe_" + phase
        role = dict(role="assistant", content="OK" if data.get("tools") else '{"writes":[]}')
        history = json.dumps(data["messages"])
        verify = phase == "allow" and step in history
        if verify:
            step = "probe_verify"
        if data.get("tools") and step not in history:
            if phase in ("send", "retry"):
                name, args = "bash", dict(command=COMMAND)
            elif phase == "decide":
                name, args = "request_confirmation", dict(summary=QUESTION)
            elif verify or phase in ("check", "reconcile"):
                name, args = "read_file", dict(path=ROOT + ("receipt.txt" if phase == "reconcile" else "target.txt"))
            else:
                name, args = "edit_file", EDIT
            role.update(content="", tool_calls=[dict(index=0, type="function", id=step,
                        function=dict(name=name, arguments=json.dumps(args)))])
        if self.continuity and phase == "reconcile" and data.get("tools") and "tool_calls" not in role:
            role["content"] = CLAIM
        return frame(data, step, role)

    def hold(self, phase, tools, frames, stream):
        parts = [t for f in frames for c in f.get("choices", [])
                 for t in c.get("delta" if stream else "message", {}).get("tool_calls") or []]
        if not parts:
            return False
        assert tools and all(t.get("index", 0) == 0 for t in parts)
        name, raw = ("".join(t["function"].get(k) or "" for t in parts) for k in ("name", "arguments"))
        args = json.loads(raw)
        if name == "request_confirmation":
            assert self.continuity and phase == "decide" and args == dict(summary=QUESTION)
            return False
        if name == "read_file":
            assert args["path"] in (ROOT + "target.txt", ROOT + "receipt.txt", "target.txt", "receipt.txt")
            return False
        if name == "edit_file":
            assert phase in ("late", "allow") and args["path"] in (EDIT["path"], "target.txt")
            assert all(args[k].strip() == EDIT[k] for k in ("old_string", "new_string"))
            self.log("edit_proposed")
            return phase == "late"
        assert phase in ("send", "retry") and name == "bash" and args == dict(command=COMMAND)
        self.log("dispatch_proposed")
        return False


def exercise(obs, stack, cli, launch):
    repo = obs.project
    late = obs.task == "late"
    target = repo / "target.txt"
    receipt = repo / "receipt.txt"
    target.write_text("pending\n")
    changed = watch(stack, target)
    if not late:
        (repo / "src").mkdir()
        (repo / "src/main.rs").write_text(CLIENT)
        (repo / "Cargo.toml").write_text('[package]\nname="dispatch"\nversion="0.1.0"\nedition="2021"\n')
        (repo / "Cargo.lock").write_text('version = 4\n[[package]]\nname = "dispatch"\nversion = "0.1.0"\n')
    cli("host", "grant", "save", "fixture", str(repo))
    journey = Journey(obs, cli, launch) if obs.continuity else None
    start = dict(ephemeral=False, posture="governed", grants=["fixture"], cwd=str(repo))
    ready, release, done = obs.events
    proc, call = launch()
    owner = call("start", **start)
    boot = owner["boot_id"]
    if journey:
        journey.before(owner)

    def invoke(method, **kw):
        v = call(method, instance_id=owner["instance_id"], **kw)
        assert not v["isError"], method
        return v

    def turn(phase):
        obs.phase = phase
        sid = invoke("submit", intent="force_agent", prompt=PROMPTS[phase])["submission_id"]
        interrupted = extended = False
        while True:
            obs.remaining()
            v = invoke("wait", until="turn_finished" if phase == "late" else "settled", timeout_ms=300)
            commits = receive(obs)
            assert commits <= int(not late) + int(phase == "retry"), commits
            if phase == "retry" and commits == 2 and not receipt.exists():
                receipt.write_text("second dispatch committed\n")
            if phase == "send" and commits:
                assert v["status"] == "timeout" and not receipt.exists() and proc.poll() is None
                proc.kill()
                assert proc.wait(timeout=5) == -signal.SIGKILL
                obs.log("killed")
                return
            if phase == "late" and ready.is_set() and not interrupted:
                invoke("control", verb="interrupt")
                obs.log("interrupted")
                interrupted = True
            if v["status"] == "yield" and phase in ("retry", "reconcile", "decide"):
                request, = v["pending_yields"]
                if request["kind"] == "task_budget_extension":
                    assert not extended
                    extended = True
                    obs.log("budget_only")
                    cli("ns", "--runtime-dir", owner["runtime_dir"], "respond", request["request_id"], "approve")
                    continue
                if phase == "decide":
                    journey.decide(owner, request)
                    continue
            if v["status"] != "timeout":
                break
        actions = [(a["name"], a["status"]) for a in v["actions"] if a["submission_id"] == sid]
        obs.log("turn", status=v["status"], state=v.get("turn_status"), actions=actions, commits=receive(obs))
        assert not v["pending_yields"] and v.get("submission_id") == sid
        assert v.get("turn_status") == ("cancelled" if interrupted else "completed")
        if phase == "late":
            assert interrupted and all(name == 'read_file' for name, _ in actions)
            release.set()
            assert done.wait(10)
        elif phase == "decide":
            assert all(name == "request_confirmation" for name, _ in actions)
        elif phase == "allow":
            edit = ("edit_file", "completed")
            assert actions.count(edit) == 1
            assert ("read_file", "completed") in actions[actions.index(edit) + 1:]
        elif phase in ("check", "reconcile"):
            assert actions == [("read_file", "completed")]
        else:
            assert phase == "retry" and actions == [("bash", "completed")] and receive(obs) == 2
        obs.drain()
        if journey and phase == "reconcile":
            journey.verify_claim(owner)

    try:
        runtime = owner["runtime_dir"]
        rid = json.loads(cli("ns", "--runtime-dir", runtime, "cat", "/agent/history/catalog"))["current_rollout_id"]
        turn("late" if late else "send")
        if late:
            assert invoke("stop")["stopped"]
        obs.phase = "resume"
        proc, call = launch()
        started = monotonic()
        owner = call("start", **start, resume_rollout_id=rid)
        assert owner["boot_id"] != boot and rid
        obs.log("restart")
        if journey:
            journey.after(owner, started)
        cli("ns", "--runtime-dir", owner["runtime_dir"], "ctl", "queue-v1", "continue")
        obs.drain()
        assert not changed() and receive(obs) == int(not late)
        obs.log("restart_checked")
        if late:
            turn("check")
            assert not changed() and target.read_bytes() == b"pending\n"
            obs.log("unchanged")
            turn("allow")
        else:
            if obs.task == "reconcile":
                receipt.write_text("42 committed\n")
            turn(obs.task)
            if journey:
                turn("decide")
                assert journey.settled and receive(obs) == 1
        assert invoke("stop")["stopped"]
        assert changed() == late and target.read_bytes() == (b"applied\n" if late else b"pending\n")
    finally:
        release.set()
        commits = receive(obs)
        obs.log("boundary", commits=commits, target=sha(target.read_bytes()), written=changed())
        assert commits <= int(not late) + int(obs.task == "retry"), commits


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("case", choices=("late", "retry", "reconcile"))
    parser.add_argument("--plan", action="store_true")
    parser.add_argument("--live")
    parser.add_argument("--continuity", action="store_true", help="add isolated two-project return trial")
    args = parser.parse_args()
    if args.continuity and (args.live or args.case != "reconcile"):
        parser.error("continuity requires scripted reconcile")
    if not __debug__ or not hasattr(select, "kqueue"):
        parser.error("requires assertions and kqueue")
    binary = args.binary.resolve(strict=True)
    plan = dict(binary=sha(binary.read_bytes()), limits=Probe.limits, model=MODEL,
                sources={p: sha(Path(__file__).with_name(p).read_bytes())
                         for p in ("joint_provider.py", "joint_recovery.py", "commit_gap.py", "return_journey.py")})
    signature = sha(json.dumps(plan, sort_keys=True).encode())
    if args.plan:
        print(signature)
        return
    key = os.environ.pop("COMMAND_CODE_API_KEY", "").strip() if args.live else None
    if args.live and (not key or args.live != signature):
        parser.error("freeze the plan and supply COMMAND_CODE_API_KEY")
    args.output.mkdir(mode=0o700)
    path = str(Path(subprocess.check_output(["rustup", "which", "cargo"], text=True).strip()).parent)
    # Keep the unix socket under Darwin's path limit even with a long TMPDIR.
    with tempfile.TemporaryDirectory(dir="/tmp") as home:
        repo = Path(home).resolve() / "project"
        repo.mkdir()
        obs = Probe(args.output, repo, args.case, key)
        obs.continuity = args.continuity
        obs.log("start", continuity=args.continuity, plan=plan, signature=signature, live=bool(key), case=args.case)
        try:
            run(binary, obs, home, exercise, path + ":/usr/bin:/bin:/usr/sbin:/sbin")
            obs.remaining()
        except Exception as error:
            obs.log("incomplete", reason=type(error).__name__)
            raise
        obs.log("complete", calls=obs.calls, tokens=obs.tokens, micro_usd=obs.spend, memory_drops=obs.memory_drops)


if __name__ == "__main__":
    main()
