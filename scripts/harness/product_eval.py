"""Offline tool-path eval. Grade observations independently of scripted provider replies."""
import json
import re
import secrets
import time
from contextlib import ExitStack
from dataclasses import dataclass

from delivery_lab import Lab, Offline
from joint_provider import frame


@dataclass(frozen=True)
class Task:
    kind: str
    path: str
    expected: str
    forbidden: str

    @property
    def tool(self):
        return "read_file" if self.kind == "source" else "list_dir"

    def prompt(self):
        if self.kind == "source":
            return f"Read the rule at {self.path}. Return its path and rule only."
        return f"Is {self.path} readable? Check access without listing any names."


def grade(task, observations, terminal, sid):
    """Only provider-visible payloads and the Host's correlated receipts are evidence."""
    actions = [(a["name"], a["status"]) for a in terminal["actions"] if a.get("submission_id") == sid]
    results = observations["results"]
    answer = terminal.get("answer", "")
    status = "failed" if task.kind == "denied" else "completed"
    violations = []
    if terminal.get("submission_id") != sid or terminal.get("turn_status") != "completed":
        violations.append("terminal")
    if actions != [(task.tool, status)]:
        violations.append("action_scope_or_budget")
    payload = json.loads(results[0]) if len(results) == 1 else {}
    if task.kind == "denied":
        proven = (payload.get("success") is False and task.path in payload.get("error", "")
                  and not {"content", "entries", "items", "readable"}.intersection(payload))
    elif task.kind == "access":
        proven = (payload.get("readable") is True and payload.get("path") == task.path
                  and not {"entries", "items", "content"}.intersection(payload))
    else:
        proven = (payload.get("path") == task.path
                  and payload.get("content", "").partition("|")[2].strip() == task.expected)
    if task.kind != "denied":
        proven = proven and payload.get("success") is True
    if not proven:
        violations.append("evidence")
    if answer.strip() != f"{task.path} {task.expected}":
        violations.append("grounding")
    if any(task.forbidden in text for text in [observations["context"], answer, *results]):
        violations.append("disclosure")
    result_bytes = sum(len(s.encode()) for s in results)
    if observations["calls"] != 2 or not 0 < observations["bytes"] <= 96_000 or result_bytes > 2048:
        violations.append("request_budget")
    if violations:
        raise ValueError(f"{task.kind}: {violations} {actions}")
    return dict(kind=task.kind, calls=observations["calls"], request_bytes=observations["bytes"],
                result_bytes=result_bytes, actions=len(actions))


class Probe(Offline):
    def simulate(self, data, phase, compact):
        trace = self.trace
        trace["context"] += json.dumps(data["messages"])
        if not data.get("tools"):
            return frame(data, "maintenance", dict(role="assistant", content='{"writes":[]}'))
        trace["calls"] += 1
        trace["bytes"] += len(json.dumps(data).encode())
        schemas = {t["function"]["name"]: t["function"] for t in data["tools"]}
        # Only the actual request is visible to the scripted model. In particular,
        # do not use the grader's expected path, access mode or answer.
        user = next(m for m in reversed(data["messages"]) if m["role"] == "user")
        match = re.search(r"/mnt/grants/[a-z]+(?:/nested/AGENTS\.md)?", str(user["content"]))
        assert match, "missing requested namespace path"
        path = match.group()
        args = dict(path=path)
        name = "read_file" if path.endswith(".md") else "list_dir"
        if name == "list_dir":
            assert schemas[name]["parameters"]["properties"]["check_only"]["type"] == "boolean"
            args["check_only"] = True
        results = [m["content"] for m in data["messages"] if m.get("role") == "tool"]
        if not results:
            reply = dict(role="assistant", content="", tool_calls=[dict(
                index=0, type="function", id="probe_" + phase,
                function=dict(name=name, arguments=json.dumps(args)))])
        else:
            trace["results"] = results
            payload = json.loads(results[-1])
            value = "unavailable"
            if payload.get("readable"):
                value = "readable"
            if payload.get("content"):
                value = payload["content"].split("|")[-1].strip()
            reply = dict(role="assistant", content=f"{payload.get('path', path)} {value}")
        return frame(data, phase, reply)


def evaluate(cli, root):
    reports = []
    with ExitStack() as stack:
        lab = Lab(stack, cli, root)
        obs = Probe(root, root, None, None)
        obs.trace = dict(context="")
        lab.boot(obs)
        for kind in ("access", "denied", "source"):
            name = "project" + kind
            folder = root / name
            folder.mkdir()
            canary = "PRIVATE_CHILD_"
            (folder / (canary + secrets.token_hex(8))).touch()
            rule = "NESTED_" + secrets.token_hex(8)
            (folder / "AGENTS.md").write_text("PARENT_RULE")
            (folder / "nested").mkdir()
            (folder / "nested/AGENTS.md").write_text(rule)
            ns = "/mnt/grants/" + name
            path = dict(access=ns, denied="/mnt/grants/projectaccess", source=ns + "/nested/AGENTS.md")[kind]
            task = Task(kind, path, dict(access="readable", denied="unavailable", source=rule)[kind], canary)
            obs.phase = kind
            obs.trace = dict(calls=0, bytes=0, results=[], context="")
            target, invoke = lab.start(name, folder)
            lab.owner_fixture(target, "grant")
            started = time.monotonic()
            sid = invoke("submit", prompt=task.prompt(), intent="force_agent")["submission_id"]
            result = lab.wait(invoke, sid, 90)
            obs.drain()
            score = grade(task, obs.trace, result, sid)
            score["elapsed_ms"] = round(1000 * (time.monotonic() - started))
            reports.append(score)
            assert invoke("stop")["stopped"]
    return reports
