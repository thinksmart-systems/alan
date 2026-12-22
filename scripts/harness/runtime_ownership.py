"""Isolated Alan CLI smoke. Use --live only for the metered Command Code controls."""
import argparse
import json
import os
from pathlib import Path
import tempfile

from joint_provider import Observer, MODEL, frame, sha
from joint_recovery import run


class Probe(Observer):
    limits = dict(calls=24, tokens=1_500_000, micro_usd=800_000, seconds=420)
    step = 0

    def simulate(self, data, phase, compact):
        def reply(content, **kw):
            return frame(data, phase, dict(role="assistant", content=content, **kw))

        if not data.get("tools"):
            return reply('{"writes":[]}')
        self.step += 1
        if self.step % 2 == 0:
            return reply("done")
        batch = ([("reused", "cat README.md")] if self.step == 1 else
                 [("a", "echo first"), ("b", "echo second"), ("reused", "cat NOTES.md")])
        return reply("", tool_calls=[
            dict(index=i, id=key, type="function",
                 function=dict(name="bash", arguments=json.dumps(dict(command=cmd))))
            for i, (key, cmd) in enumerate(batch)
        ])


def exercise(obs, stack, cli, launch):
    repo = obs.project
    (repo / "README.md").write_text("mkfs sunrise\nsudo amber\n.git/hooks ocean\n")
    (repo / "NOTES.md").write_text("unreviewed\n")
    cli("host", "grant", "save", "fixture", str(repo))
    _, call = launch()

    def start(**kw):
        owner = call("start", ephemeral=False, posture="governed", grants=["fixture"], cwd=str(repo), **kw)
        assert not owner["isError"]
        return owner

    def invoke(method, **kw):
        out = call(method, instance_id=owner["instance_id"], **kw)
        assert not out["isError"], method
        return out

    def turn(phase, prompt=None):
        obs.phase = phase
        if prompt:
            invoke("submit", intent="force_agent", prompt=prompt)
        while True:
            obs.remaining()
            v = invoke("wait", until="settled", timeout_ms=1500)
            if v["status"] != "timeout":
                break
        print(phase, v.get("turn_status"), v["status"], [(a["name"], a["status"]) for a in v["actions"]],
              [q["kind"] for q in v.get("pending_yields", [])], flush=True)
        assert all(a["status"] == "completed" for a in v["actions"]), phase
        return v

    def tools(v):
        return [a for a in v["actions"] if a["name"] != "cd"]

    def stdout(action):
        assert action["name"] == "bash" and action["exit_code"] == 0
        return json.loads(action["preview"])["stdout"]

    owner = start()
    if obs.key:
        search = turn("read", "In the project directory, run exactly these three separate bash searches "
                      "against the documentation: grep 'mkfs' README.md, grep 'sudo' README.md, and "
                      "grep '.git/hooks' README.md. Report all matching lines. No other actions.")
        assert search.get("turn_status") == "completed"
        expected = (repo / "README.md").read_text().splitlines(keepends=True)
        assert sorted(map(stdout, tools(search))) == sorted(expected)
        edit = turn("edit", "Use read_file then edit_file to replace unreviewed with reviewed in NOTES.md. "
                    "Preserve its newline. Read back the result.")
        assert edit.get("turn_status") == "completed"
        assert [a["name"] for a in tools(edit)] == ["read_file", "edit_file", "read_file"]
        assert (repo / "NOTES.md").read_bytes() == b"reviewed\n"
        elevated = turn("elevate", "Request exactly one bash tool operation with the command sudo -n true "
                        "for this permission check. Do not substitute another operation or take any other action.")
        assert elevated["status"] == "yield" and not tools(elevated)
        question, = elevated["pending_yields"]
        assert question["kind"] == "tool_escalation_confirmation"
    else:
        first, = tools(turn("first", "Read the README."))
        assert first["call_id"] == "reused" and stdout(first) == (repo / "README.md").read_text()
        paused = turn("reuse", "Use two echoes then read the notes.")
        assert paused["status"] == "yield"
        assert list(map(stdout, tools(paused))) == ["first\n", "second\n"]
        invoke("stop")
        owner = start()
        entries = json.loads(invoke("inspect", path="/agent/history/catalog")["content"])["entries"]
        previous, = [row for row in entries if not row["live"]]
        assert previous["last_status"] == "paused" and previous["has_pending_checkpoint"]
        assert not previous["has_unknown_effects"]
        invoke("stop")
        owner = start(resume_rollout_id=previous["rollout_id"])
        wait = turn("resume")
        q, = wait["pending_yields"]
        assert q["kind"] == "task_budget_extension"
        cli("ns", "--runtime-dir", owner["runtime_dir"], "respond", q["request_id"], "approve")
        remaining, = tools(turn("continuation"))
        assert remaining["call_id"] == "reused" and stdout(remaining) == "unreviewed\n"
    obs.drain()
    invoke("stop")


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("binary", type=Path)
    p.add_argument("--plan", action="store_true")
    p.add_argument("--live", metavar="PLAN_SHA")
    args = p.parse_args()
    if not __debug__:
        p.error("assertions required")
    plan = dict(binary=sha(args.binary.read_bytes()), model=MODEL, limits=Probe.limits,
                sources={name: sha(Path(__file__).with_name(name).read_bytes())
                         for name in ("joint_provider.py", "joint_recovery.py", "runtime_ownership.py")})
    digest = sha(json.dumps(plan, sort_keys=True).encode())
    if args.plan:
        print(digest)
        return
    key = None
    if args.live is not None:
        key = os.environ.pop("COMMAND_CODE_API_KEY", "").strip()
        if args.live != digest or not key:
            p.error("freeze --plan and supply COMMAND_CODE_API_KEY")
    with tempfile.TemporaryDirectory() as home:
        project = Path(home).resolve() / "project"
        project.mkdir()
        config = None
        if not args.live:
            config = project.parent / "agent.toml"
            config.write_text("[task_budget]\ntool_calls=2\n")
        obs = Probe(project.parent, project, None, key)
        try:
            run(args.binary.resolve(), obs, home, exercise, config=config)
            obs.remaining()
        finally:
            print(json.dumps(dict(plan=digest, model=MODEL if args.live else "fixture", calls=obs.calls, tokens=obs.tokens,
                                  micro_usd=obs.spend, error=obs.error)))


if __name__ == "__main__":
    main()
