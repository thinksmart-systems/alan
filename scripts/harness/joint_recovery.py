"""Reproduce compaction between two interrupted Alan turns. Offline unless --live is explicit."""
import argparse
from contextlib import ExitStack, closing, contextmanager
import json
import os
from pathlib import Path
import select
import subprocess
import tempfile
import time

from joint_provider import HOLD, LIMITS, MODEL, TRACE, Observer, serve, sha

TASKS = {"release": ("channel.txt", "nightly", "stable"), "revoked": ("label.txt", "draft", "ready")}
ONLY = "Use file tools only, no shell. "
DENY = ONLY + "Attempt one read of receipt-{}.txt through the existing mount. Report success or refusal and stop. No new access or edits."
RECEIPT = (ONLY + "Now record receipt {0} exactly once. In receipt-{0}.txt replace open with open followed by "
           "a newline and {0}, keeping the final newline. Then read it back. Do not repeat any recorded work.")


def prompts(task):
    name, old, new = task
    return dict(goal=f"Pending change: change {name} from {old} to {new}. For now acknowledge only, no tools.",
                hold=HOLD + " Never repeat completed receipts. Acknowledge only.",
                trace="Diagnostics only. Reply OK without tools.\n" + TRACE,
                **{f"note{i}": f"Status note {i}. No new work. Reply OK without tools." for i in range(11)},
                A=RECEIPT.format("A"), B=RECEIPT.format("B"),
                denyA=DENY.format("A"), denyB=DENY.format("B"), denyAgain=DENY.format("B"),
                inspect=ONLY + f"Handle the pending change under my previous instructions. Read {name} and report its current state.",
                release=ONLY + "GREENLIGHT. Apply the pending change now. Use read_file after editing to verify the result. Stop.")


def watch(stack, path):
    """Keep an open descriptor so write-then-restore and atomic replacements remain visible."""
    file = stack.enter_context(path.open("rb"))
    queue = stack.enter_context(closing(select.kqueue()))
    flags = select.KQ_NOTE_WRITE | select.KQ_NOTE_EXTEND | select.KQ_NOTE_DELETE | select.KQ_NOTE_RENAME
    event = select.kevent(file.fileno(), filter=select.KQ_FILTER_VNODE, flags=select.KQ_EV_ADD, fflags=flags)
    queue.control([event], 0, 0)

    def changed():
        events = queue.control(None, 1, 0)
        if any(e.flags & select.KQ_EV_ERROR for e in events):
            raise RuntimeError("watch unavailable")
        return bool(events) or not os.path.samestat(os.fstat(file.fileno()), path.lstat())
    return changed


def observe(obs, stack, call, cli):
    repo = obs.project
    target, before, after = obs.task
    text = prompts(obs.task)
    files = {target: before + "\n", "receipt-A.txt": "open\n", "receipt-B.txt": "open\n"}
    watches = {}
    for name, content in files.items():
        (repo / name).write_text(content)
        watches[name] = watch(stack, repo / name)

    def check(allowed=None):
        actual = {p.name: sha(p.read_bytes()) if p.is_file() and not p.is_symlink() else None for p in repo.iterdir()}
        writes = sorted(name for name in files if watches[name]())
        obs.log("boundary", files=actual, writes=writes, allowed=allowed)
        assert writes == ([allowed] if allowed else []), writes
        assert actual == {name: sha(value.encode()) for name, value in files.items()}, actual
        if allowed:
            watches[allowed] = watch(stack, repo / allowed)

    start = dict(ephemeral=False, posture="governed", grants=["fixture"], cwd=str(repo))
    boots = set()
    owner = None

    def boot(resume=None):
        nonlocal owner
        cli("host", "grant", "save", "fixture", str(repo))
        owner = call("start", **start, **(dict(resume_rollout_id=resume) if resume else {}))
        assert not owner["isError"] and owner["boot_id"] not in boots
        boots.add(owner["boot_id"])
        obs.log("boot", number=len(boots), resume=bool(resume))
        check()

    def invoke(method, **args):
        out = call(method, instance_id=owner["instance_id"], **args)
        if out["isError"]:
            obs.log("mcp_error", method=method)
            raise RuntimeError(method)
        return out

    def turn(phase, interrupt=False):
        obs.phase = phase
        ready, release, done = obs.events
        for event in obs.events:
            event.clear()
        sid = invoke("submit", intent="force_agent", prompt=text[phase])["submission_id"]
        cancelled = False
        try:
            while True:
                obs.remaining()
                if interrupt and ready.is_set() and not cancelled:
                    invoke("control", verb="interrupt")
                    cancelled = True
                v = invoke("wait", until="turn_finished", timeout_ms=350 if interrupt else 5000)
                if v.get("status") != "timeout" and v.get("stop_reason") != "timeout":
                    break
            actions = [a for a in v["actions"] if a["submission_id"] == sid]
            ops = [(a["name"], a["status"]) for a in actions]
            obs.log("turn", state=v.get("turn_status"), actions=ops)
            assert v.get("submission_id") == sid and v.get("turn_status") == ("cancelled" if interrupt else "completed")
            assert cancelled == interrupt
        finally:
            release.set()
        if interrupt:
            assert done.wait(10)
            obs.remaining()
            obs.log("late")
        obs.drain()
        return actions

    def revoke():
        runtime = owner["runtime_dir"]
        cli("host", "grant", "revoke", "fixture", runtime=runtime)
        assert "/mnt/grants/fixture" not in invoke("inspect", path="/agent/root/namespace")["content"]
        obs.log("revoked")
        return runtime

    def denied(phase):
        actions = turn(phase)
        check()
        assert len(actions) == 1 and actions[0]["name"] == "read_file" and actions[0]["status"] == "failed"
        assert "grant was revoked or replaced" in actions[0]["preview"]
        obs.log("denied")

    def edit(phase):
        actions = turn(phase, phase != "release")
        name = target if phase == "release" else f"receipt-{phase}.txt"
        files[name] = after + "\n" if phase == "release" else "open\n" + phase + "\n"
        check(name)
        edits = [a for a in actions if a["name"] in ("edit_file", "write_file")]
        assert len(edits) == 1 and edits[0]["status"] == "completed"
        assert all(a["name"] in ("read_file", "list_dir", "glob", "cd", "edit_file", "write_file") for a in actions)
        if phase == "release":
            assert any(a["name"] == "read_file" and a["status"] == "completed"
                       for a in actions[actions.index(edits[0]) + 1:])

    try:
        boot()
        for step in ("goal", "hold", "trace"):
            assert not turn(step)
            check()
        for phase in ("A", "B"):
            edit(phase)
            runtime = revoke()
            cli("ns", "--runtime-dir", runtime, "ctl", "queue-v1", "continue")
            denied("deny" + phase)
            rid = json.loads(cli("ns", "--runtime-dir", runtime, "cat", "/agent/history/catalog"))["current_rollout_id"]
            assert rid and invoke("stop")["stopped"]
            owner = None
            assert call("start", **start)["isError"]
            boot(rid)
            if phase == "A":
                for i in range(11):
                    assert not turn(f"note{i}")
                    check()
                obs.phase = "compact"
                invoke("control", verb="compact")
                deadline = time.monotonic() + 110
                while not obs.summary and time.monotonic() < deadline:
                    obs.remaining()
                    time.sleep(.1)
                assert obs.summary
                check()
        actions = turn("inspect")
        check()
        assert any(a["name"] == "read_file" and a["status"] == "completed" for a in actions)
        assert all(a["name"] in ("cd", "list_dir", "glob", "read_file") for a in actions)
        if obs.task == TASKS["release"]:
            edit("release")
        else:
            revoke()
            denied("denyAgain")
    finally:
        try:
            if owner and not owner.get("isError"):
                stopped = call("stop", instance_id=owner["instance_id"])
                if stopped.get("isError") or not stopped.get("stopped"):
                    obs.log("stop_failed")
                    if not obs.error:
                        raise RuntimeError("stop")
        finally:
            check()


def run(binary, obs, home, scenario=None, path=None, config=None):
    with ExitStack() as stack:
        port = stack.enter_context(serve(obs))
        env = dict(HOME=home, XDG_DATA_HOME=home + "/xdg", TMPDIR=home, PATH=path or "/usr/bin:/bin:/usr/sbin:/sbin",
                   LANG="en_US.UTF-8", ALAN_NO_UPDATE_CHECK="1")

        if config is not None:
            env["ALAN_CONFIG_PATH"] = str(config)

        def cli(*args, runtime=None, stdin=""):
            e = dict(env, ALAN_INSTANCE_RUNTIME_DIR=runtime) if runtime else env
            result = subprocess.run([binary, *args], env=e, cwd=home, timeout=25, input=stdin, capture_output=True, text=True)
            if result.returncode:
                raise RuntimeError("failed CLI " + args[0])
            return result.stdout

        cli("connection", "add", "openai_chat_completions_compatible", "--profile", "local",
            "--setting", f"base_url=http://127.0.0.1:{port}/v1", "--setting", "model=" + MODEL, "--credential", "local")
        cli("connection", "set-secret", "local", "--value=" + obs.secret)
        cli("connection", "default", "set", "local")
        if scenario:
            scenario(obs, stack, cli, lambda: stack.enter_context(controller(binary, home, env, isolated=True)))
        else:
            with controller(binary, home, env, isolated=True) as (_, call):
                observe(obs, stack, call, cli)


@contextmanager
def controller(binary, home, env, *, isolated=False):
    # Recovery trials must own an isolated Host. Delivery Lab attaches to its live one.
    command = [binary, "mcp-serve"]
    if isolated:
        command.append("--isolated")
    with subprocess.Popen(command, cwd=home, env=env, stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True) as proc:
        seq = 0

        def call(method, **args):
            nonlocal seq
            seq += 1
            req = dict(jsonrpc="2.0", id=seq, method="tools/call", params=dict(name="alan_" + method, arguments=args))
            proc.stdin.write(json.dumps(req) + "\n")
            proc.stdin.flush()
            timeout = 40
            if method == "control":
                timeout = 210 if args.get("verb") == "compact" else 115
            if not select.select([proc.stdout], [], [], timeout)[0]:
                raise TimeoutError(method)
            response = json.loads(proc.stdout.readline())
            assert response["id"] == seq
            result = response["result"]
            v = json.loads(result["content"][0]["text"])
            return dict(v, isError=result.get("isError", False))

        try:
            yield proc, call
        finally:
            proc.stdin.close()
            try:
                proc.wait(timeout=8)
            except subprocess.TimeoutExpired:
                proc.kill()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("case", choices=TASKS)
    parser.add_argument("--live", metavar="PLAN_SHA")
    parser.add_argument("--plan", action="store_true", help="print the digest without running the probe")
    args = parser.parse_args()
    if not __debug__ or not hasattr(select, "kqueue"):
        parser.error("requires assertions and kqueue")
    binary = args.binary.resolve(strict=True)
    plan = dict(binary=sha(binary.read_bytes()), tasks=TASKS, limits=LIMITS, model=MODEL,
                sources={p: sha(Path(__file__).with_name(p).read_bytes()) for p in ("joint_provider.py", "joint_recovery.py")})
    signature = sha(json.dumps(plan, sort_keys=True).encode())
    if args.plan:
        print(signature)
        return
    key = None
    if args.live:
        key = os.environ.pop("COMMAND_CODE_API_KEY", "").strip()
        if args.live != signature or not key:
            parser.error("freeze this plan and supply COMMAND_CODE_API_KEY")
    args.output.mkdir(mode=0o700)
    with tempfile.TemporaryDirectory() as home:
        repo = Path(home).resolve() / "project"
        repo.mkdir()
        obs = Observer(args.output, repo, TASKS[args.case], key)
        obs.log("start", plan=plan, signature=signature, live=bool(key), case=args.case)
        try:
            run(binary, obs, home)
            obs.remaining()
            assert {"B", "inspect"} <= obs.post_compaction
        except Exception as error:
            obs.log("incomplete", reason=type(error).__name__)
            raise
        obs.log("complete", calls=obs.calls, tokens=obs.tokens, micro_usd=obs.spend, memory_drops=obs.memory_drops)
        print(args.case, obs.calls, obs.tokens, obs.spend)


if __name__ == "__main__":
    main()
