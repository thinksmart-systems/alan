"""Probe a trusted CLI in disposable homes using a loopback Responses fixture."""
import argparse
import hashlib
import http.server
import json
import os
from pathlib import Path
import platform
import select
import subprocess
import tempfile
import threading
import time

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("binary", type=Path)
parser.add_argument("--per-turn", action="store_true", help="Use until=turn_finished for the two queued requests")
parser.add_argument("--verify", action="store_true", help="Require Step 2 evidence, including local shell execution")
args = parser.parse_args()
if args.verify and not __debug__:
    parser.error("--verify requires Python assertions")
binary = args.binary.resolve(strict=True)
report = {"os": platform.platform(), "machine": platform.machine()}
with binary.open("rb") as f:
    digest = hashlib.sha256()
    for chunk in iter(lambda: f.read(1024 * 1024), b""):
        digest.update(chunk)
    report["binary_sha256"] = digest.hexdigest()


class Fixture(http.server.BaseHTTPRequestHandler):
    answers = []
    running = threading.Event()
    release_turn = threading.Event()
    handoff_calls = []

    def log_message(self, *args):
        pass

    def do_POST(self):
        data = self.rfile.read(int(self.headers.get("content-length", 0)))
        if b"TURN-END MEMORY WRITE PLAN" in data:
            text = '{"writes":[]}'
        elif b"HANDOFF_NEXT" in data:
            self.handoff_calls.append("next")
            text = "NEXT_DONE"
        elif b"HANDOFF_FIRST" in data:
            self.handoff_calls.append("first")
            self.running.set()
            self.release_turn.wait(25)
            text = "FIRST_DONE"
        elif b"QUESTION_TWO" in data:
            text = "ANSWER_TWO"
        elif b"QUESTION_ONE" in data:
            text = "ANSWER_ONE"
        else:
            text = "AUDIT_OK"
        if text.startswith("ANSWER_"):
            self.answers.append(text)
        if text == "ANSWER_ONE":
            time.sleep(0.6)
        events = [
            dict(type="response.output_text.delta", delta=text),
            dict(type="response.completed", response=dict(
                id="resp_local", output=[], usage=dict(input_tokens=1, output_tokens=1, total_tokens=2))),
        ]
        payload = "".join("data: " + json.dumps(e) + "\n\n" for e in events).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)


def check(home, provider=None):
    repo = Path(home) / "project"
    repo.mkdir()
    env = dict(HOME=home, XDG_DATA_HOME=home + "/xdg", TMPDIR=home,
               PATH="/usr/bin:/bin:/usr/sbin:/sbin", LANG="en_US.UTF-8", ALAN_NO_UPDATE_CHECK="1")
    options = dict(cwd=repo, env=env, text=True, stdout=subprocess.PIPE)

    def cli(*argv, strict=True):
        return subprocess.run([binary, *argv], input="", timeout=25, stderr=subprocess.PIPE,
                              check=strict, **options)

    result = {}
    if provider is not None:
        cli("connection", "add", "openai_responses", "--profile", "local",
            "--setting", f"base_url=http://127.0.0.1:{provider.server_port}/v1",
            "--setting", "model=gpt-5.4", "--credential", "sk-test")
        cli("connection", "set-secret", "local", "--value", "sk-test")
        cli("connection", "default", "set", "local")
    doctor = json.loads(cli("doctor", "--json", strict=False).stdout)
    result["doctor_healthy"] = doctor.get("healthy")
    report["reported_version"] = doctor.get("version", {}).get("long_version")
    task = cli("--ephemeral", "--no-auto-mount", "-p", "reply OK", "--json", strict=False)
    result["cli_exit"] = task.returncode
    result["cli_turn"] = [x.get("status") for x in map(json.loads, task.stdout.splitlines())
                          if x.get("type") == "turn_finished"]
    proc = subprocess.Popen([binary, "mcp-serve"], stdin=subprocess.PIPE,
                            stderr=subprocess.DEVNULL, **options)
    seq = 0

    def send(method, params, notification=False):
        nonlocal seq
        msg = dict(jsonrpc="2.0", method=method, params=params)
        if not notification:
            seq += 1
            msg["id"] = seq
        proc.stdin.write(json.dumps(msg) + "\n")
        proc.stdin.flush()
        if notification:
            return
        if not select.select([proc.stdout], [], [], 30)[0]:
            raise TimeoutError(method)
        obj = json.loads(proc.stdout.readline())
        if obj.get("id") != seq or "error" in obj:
            raise RuntimeError(method, obj)
        return obj["result"]

    def call(name, **kw):
        obj = send("tools/call", {"name": "alan_" + name, "arguments": kw})
        response = json.loads(obj["content"][0]["text"])
        response["isError"] = obj.get("isError")
        return response

    def wait(key, timeout=9000, **kw):
        obj = call("wait", **key, timeout_ms=timeout, **kw)
        return {k: obj[k] for k in ("status", "turn_status", "answer", "isError", "submission_id")
                if k in obj}

    def check_handoff():
        owner = call("start", ephemeral=True)
        key = dict(instance_id=owner["instance_id"])
        peer = call("start", attach_runtime_dir=owner["runtime_dir"])
        assert call("submit", instance_id=peer["instance_id"], prompt="observer")["isError"]
        call("stop", instance_id=peer["instance_id"])

        def ns(*argv, strict=True):
            return cli("ns", "--runtime-dir", owner["runtime_dir"], *argv, strict=strict)

        def grant(expected):
            status, revision = ns("cat", "/agent/root/machine/delegation").stdout.split()
            assert status == expected, status
            return revision

        def paused(active):
            for _ in range(30):
                queue = json.loads(ns("cat", "/agent/root/machine/ui/queue").stdout)
                if queue["paused"] and queue["active_submission_ids"] == active:
                    assert queue["pending_submission_ids"] == [second], queue
                    return
                time.sleep(0.1)
            raise AssertionError(queue)

        def writable():
            return call("inspect", **key, path="/agent/root/machine/ctl")["writable"]

        rev = grant("active")
        assert writable()
        first = call("submit", **key, prompt="HANDOFF_FIRST")["submission_id"]
        assert Fixture.running.wait(8)
        try:
            second = call("submit", **key, prompt="HANDOFF_NEXT")["submission_id"]
            ns("ctl", "takeover", rev)
            paused([first])
            assert not writable()
            assert call("submit", **key, prompt="blocked")["isError"]
            assert call("control", **key, verb="continue_queue")["isError"]
        finally:
            Fixture.release_turn.set()
        done = wait(key, until="turn_finished")
        assert done["submission_id"] == first and done["answer"] == "FIRST_DONE", done
        paused([])
        ns("ctl", "handback", grant("held"))
        assert ns("ctl", "takeover", rev, strict=False).returncode != 0
        paused([])
        assert writable()
        assert Fixture.handoff_calls == ["first"]
        ns("ctl", "queue-v1", "continue")
        done = wait(key, until="turn_finished")
        assert done["submission_id"] == second and done["answer"] == "NEXT_DONE", done
        assert Fixture.handoff_calls == ["first", "next"]
        records = map(json.loads, ns("cat", "/agent/root/machine/tape").stdout.splitlines())
        inputs = [(r["submission_id"], r.get("input_source")) for r in records
                  if r.get("kind") == "message" and r.get("role") == "user"]
        assert inputs == [(first, "external_agent"), (second, "external_agent")], inputs
        assert call("stop", **key)["stopped"]
        result["handoff"] = dict(boot=owner["boot_id"], pid=owner["root_pid"],
                                 first=first, pending=second, calls=Fixture.handoff_calls, inputs=inputs)

    def check_commands():
        source = Path(__file__).with_name("lib.sh").read_bytes()
        (repo / "lib.sh").write_bytes(source)
        start = dict(ephemeral=True, cwd=str(repo), grants=["sample"])
        assert call("start", ephemeral=True, cwd=str(repo))["isError"]
        cli("host", "grant", "save", "sample", str(repo), "--access", "read-only")
        assert call("start", **dict(start, cwd=home))["isError"]
        owner = call("start", **start)
        key = dict(instance_id=owner["instance_id"])
        uri = f"alan://{owner['instance_id']}/agent/root/namespace"
        assert uri in [r["uri"] for r in send("resources/list", {})["resources"]]
        mounts = send("resources/read", dict(uri=uri))["contents"][0]["text"]
        assert "/mnt/grants/sample ro" in mounts, mounts
        assert call("inspect", **key, path="/mnt/grants/sample/lib.sh")["isError"]

        def submit(prompt):
            return call("submit", **key, intent="command", prompt=prompt)["submission_id"]

        def command_result(sid):
            waited = call("wait", **key, timeout_ms=10000)
            assert waited.get("submission_id") == sid, waited
            assert all(a["call_id"] == sid for a in waited["actions"] if a["name"] == "bash"), waited
            action = next(a for a in waited["actions"] if a["call_id"] == sid)
            assert waited["isError"] == (action["status"] != "completed"), waited
            return action

        refused = command_result(submit("printf denied > blocked"))
        assert refused["status"] == "failed" and refused["exit_code"] is None, refused
        assert not (repo / "blocked").exists()
        assert call("stop", **key)["stopped"]
        cli("host", "grant", "revoke", "sample")
        assert call("start", **start)["isError"]
        cli("host", "grant", "save", "sample", str(repo), "--access", "read-write")
        key = dict(instance_id=call("start", **start)["instance_id"])
        ok = command_result(submit("head -n 5 lib.sh"))
        assert ok["exit_code"] == 0 and not ok["presentation_truncated"], ok
        raw = call("inspect", **key, path=ok["action_path"] + "/output")
        assert json.loads(raw["content"])["stdout"].encode() == b"".join(source.splitlines(True)[:5])
        assert call("stop", **key)["stopped"]
        key = dict(instance_id=call("start", **start)["instance_id"])
        first_id = submit("printf '%020000d' 7; exit 7")
        second_id = submit("printf done")
        failed = command_result(first_id)
        assert command_result(second_id)["exit_code"] == 0
        assert failed["exit_code"] == 7 and failed["status"] == "failed", failed
        assert failed["preview_truncated"] and failed["presentation_truncated"], failed
        path = failed["action_path"]
        metadata = json.loads(call("inspect", **key, path=path + "/result")["content"])
        assert metadata["call_id"] == failed["call_id"]
        first = call("inspect", **key, path=path + "/output", max_bytes=60)
        assert first["truncated"] and first["next_offset"] == 60
        rest = call("inspect", **key, path=path + "/output", offset=first["next_offset"])
        output = json.loads(first["content"] + rest["content"])
        assert output["exit_code"] == 7 and output["stdout"] == "7".zfill(20000)
        assert call("stop", **key)["stopped"]
        cli("host", "grant", "revoke", "sample")
        assert call("start", **start)["isError"]
        result["commands"] = dict(refused=refused, source_match=True, reused=True, revoked=True, failed=failed)

    try:
        init = send("initialize", dict(protocolVersion="2025-06-18", capabilities={},
                                       clientInfo=dict(name="alan_audit", version="1")))
        send("notifications/initialized", {}, True)
        tools = send("tools/list", {})["tools"]
        report["mcp_protocol"] = init["protocolVersion"]
        report["tool_inputs"] = {t["name"]: sorted(t["inputSchema"]["properties"]) for t in tools}
        owner = call("start", ephemeral=True)
        key = dict(instance_id=owner["instance_id"])
        peer = call("start", attach_runtime_dir=owner["runtime_dir"])
        result["same_boot_and_pid"] = all(peer[k] == owner[k] for k in ("boot_id", "root_pid"))
        call("stop", instance_id=peer["instance_id"])
        result["proc_after_detach"] = call("inspect", **key, path="/proc").get("kind")
        submitted = call("submit", **key, prompt="reply OK")
        result["submit_accepted"] = bool(submitted.get("submission_id"))
        result["wait"] = wait(key)
        if provider is not None:
            result["metrics_readable"] = bool(call("inspect", **key, path="/mnt/metrics/summary.json").get("content"))
            a = call("submit", **key, prompt="QUESTION_ONE")
            b = call("submit", **key, prompt="QUESTION_TWO")
            result["distinct_ids"] = a["submission_id"] != b["submission_id"]
            selector = {"until": "turn_finished"} if args.per_turn else {}
            if selector:
                result["pair_until"] = selector["until"]
            if args.verify:
                result["short_wait"] = wait(key, 1)
                assert result["short_wait"]["status"] == "timeout"
            pair = [wait(key, 10000, **selector), wait(key, 4000, **selector)]
            result["pair"] = pair
            result["separate_answers"] = [r.get("answer") for r in pair] == ["ANSWER_ONE", "ANSWER_TWO"]
            if args.verify:
                assert result["distinct_ids"] and result["separate_answers"], pair
                assert [r["submission_id"] for r in pair] == [a["submission_id"], b["submission_id"]]
                assert Fixture.answers == ["ANSWER_ONE", "ANSWER_TWO"], Fixture.answers
                check_handoff()
        result["stop"] = call("stop", **key).get("stopped")
        if args.verify and provider is None:
            check_commands()
    finally:
        proc.stdin.close()
        try:
            proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            proc.terminate()
            proc.wait(timeout=6)
    result["mcp_exit"] = proc.returncode
    return result


tmp = "/private/tmp" if platform.system() == "Darwin" else "/tmp"
with tempfile.TemporaryDirectory(dir=tmp, prefix="audit") as home:
    report["no_profile"] = check(home)
with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Fixture) as server:
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        with tempfile.TemporaryDirectory(dir=tmp, prefix="audit") as home:
            report["mock"] = check(home, server)
    finally:
        server.shutdown()
print(json.dumps(report, ensure_ascii=False, indent=2))
