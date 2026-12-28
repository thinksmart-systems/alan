"""Exercise only a fresh Alan Dev profile owned by this fixture, never a user's Host."""

import json
import os
import socket
import subprocess
import tempfile
import time
from contextlib import ExitStack
from pathlib import Path

from joint_provider import MODEL, Observer, frame, serve
from joint_recovery import controller


class Offline(Observer):
    def check_context(self, *args):
        pass

    def simulate(self, data, phase, compact):
        a, b = self.task
        intro = "verify scoped project"
        role = dict(role="assistant", content='{"writes":[]}')
        if data.get("tools"):
            messages = data["messages"]
            assert intro in str(messages)
            tools = [m["content"] for m in messages if m["role"] == "tool"]
            paths = (a, b)
            if len(tools) < 2:
                role = dict(
                    role="assistant",
                    content="",
                    tool_calls=[
                        dict(
                            index=0,
                            type="function",
                            id="check_" + str(len(tools)),
                            function=dict(
                                name="read_file",
                                arguments=json.dumps(
                                    dict(path="/mnt/grants/" + paths[len(tools)] + "/receipt.txt")
                                ),
                            ),
                        )
                    ],
                )
            else:
                mine = ("local-" + a) in str(tools[0])
                sibling = ("local-" + b) in str(tools[1])
                self.log("isolation", own=mine, sibling=sibling)
                self.verified = mine and not sibling
                role["content"] = "Verified"
        return frame(data, "probe", role)


def focus(path):
    with socket.socket(socket.AF_UNIX) as s:
        s.settimeout(15)
        s.connect(str(path))
        req = dict(id="test", method="snapshot", params=dict(includeOffPage=True))
        s.sendall(json.dumps(req).encode() + b"\n")
        msg = json.loads(s.makefile("rb").readline())

        def visit(o):
            if isinstance(o, dict):
                if o.get("id") == "alan.session.focus" and "link_state" in o:
                    return o
                for child in o.values():
                    value = visit(child)
                    if value:
                        return value
            elif isinstance(o, list):
                for child in o:
                    value = visit(child)
                    if value:
                        return value

        return visit(msg)


def wait_until(fn, seconds=70):
    deadline = time.monotonic() + seconds
    value = None
    while time.monotonic() < deadline:
        try:
            value = fn()
            if value:
                return value
        except (OSError, ValueError):
            pass
        time.sleep(0.45)
    raise TimeoutError(str(value))


class Lab:
    def __init__(self, stack, binary, root, gui=None):
        self.stack, self.binary, self.root, self.gui = stack, Path(binary).resolve(), root, gui
        (Path.home() / ".cache").mkdir(exist_ok=True)
        home = Path(
            stack.enter_context(tempfile.TemporaryDirectory(prefix="dev-", dir=Path.home() / ".cache"))
        )
        self.home = home
        self.socket = home / "control.sock"
        self.env = dict(
            HOME=str(home),
            XDG_DATA_HOME=str(home / "xdg"),
            TMPDIR=str(home),
            PATH=os.environ["PATH"],
            LANG="en_US.UTF-8",
            ALAN_NO_UPDATE_CHECK="1",
            NSH_AGENT_BACKGROUND="1",
            ALAN_GUI_CONTROL_SOCKET=str(self.socket),
            ALAN_GUI_VIEWPORT_SOCKET=str(home / "viewport.sock"),
            ALAN_BIN=str(self.binary),
        )
        self.runtime = home / "Library/Application Support/Alan/run"
        self.seq = 0

    def cli(self, *args, stdin=""):
        proc = subprocess.run(
            [self.binary, *args],
            cwd=self.home,
            env=self.env,
            timeout=45,
            input=stdin,
            text=True,
            capture_output=True,
        )
        if proc.returncode:
            raise RuntimeError(
                (args[0], proc.returncode, proc.stderr[:250] if args[0] != "connection" else "")
            )
        return proc.stdout.strip()

    def boot(self, obs, *, durable=False):
        port = self.stack.enter_context(serve(obs, route=getattr(obs, "route", None)))
        self.cli(
            "connection",
            "add",
            "openai_chat_completions_compatible",
            "--profile",
            "local",
            "--setting",
            f"base_url=http://127.0.0.1:{port}/v1",
            "--setting",
            "model=" + MODEL,
            "--credential",
            "local",
        )
        self.cli("connection", "set-secret", "local", "--value=" + obs.secret)
        self.cli("connection", "default", "set", "local")
        stream = self.stack.enter_context((self.root / "host.log").open("w"))
        host = subprocess.Popen(
            [self.binary, "host", "serve", "--no-auto-mount"] + ([] if durable else ["--ephemeral"]),
            env=self.env,
            cwd=self.home,
            stdin=subprocess.PIPE,
            stdout=stream,
            stderr=stream,
        )

        def stop():
            host.stdin.close()
            try:
                host.wait(15)
            except subprocess.TimeoutExpired:
                host.terminate()
                host.wait(15)

        self.stack.callback(stop)

        def status():
            if host.poll() is not None:
                raise RuntimeError(("host exited", host.returncode))
            s = json.loads((self.runtime / "host.json").read_text())
            return s if s["pid"] == host.pid else None

        self.boot_id = wait_until(status)["boot_id"]
        print("canonical", self.boot_id, host.pid, flush=True)
        if self.gui:
            log = self.stack.enter_context((self.root / "gui.log").open("w"))
            app = subprocess.Popen([self.gui], cwd=self.home, env=self.env, stdout=log, stderr=log)

            def close():
                if app.poll() is None:
                    app.terminate()
                app.wait(20)

            self.stack.callback(close)
            self.monitor("initial", lambda m: m["live"] >= 1)

    def monitor(self, name, predicate):
        if not self.gui:
            return

        def ready():
            s = focus(self.socket)
            if not s or s.get("boot_id") != self.boot_id:
                return
            m = s.get("monitor", {})
            if m and predicate(m):
                return m

        result = wait_until(ready)
        print("Monitor", name, result, flush=True)
        return result

    def start(self, grant, folder):
        self.cli("host", "grant", "save", grant, str(folder), "--access", "read-write")
        _, call = self.stack.enter_context(controller(str(self.binary), str(self.home), self.env))
        start = call("start", cwd=str(folder), grants=[grant], ephemeral=True)
        if start["isError"]:
            raise RuntimeError("start failed")
        assert start["boot_id"] == self.boot_id and start["target"].startswith("/agent/")
        target = start["target"]
        print("scoped", target, grant, flush=True)

        def invoke(method, **kw):
            return call(method, instance_id=start["instance_id"], **kw)

        return target, invoke

    def owner_fixture(self, target, verb):
        # Revision-checked transitions in a synthetic, test-owned instance only.
        assert (self.runtime / "host.json").resolve().is_relative_to(self.home)
        assert json.loads((self.runtime / "host.json").read_text())["boot_id"] == self.boot_id
        state = self.cli("ns", "cat", target + "/machine/delegation")
        before = {"grant": "waiting", "takeover": "active", "handback": "held"}[verb]
        assert state.split()[0] == before, (verb, state)
        self.cli("ns", "write", target + "/machine/ctl", stdin=verb + " " + state.split()[1])
        print("control", verb, self.cli("ns", "cat", target + "/machine/delegation"), flush=True)

    @staticmethod
    def wait(invoke, sid, seconds=240):
        until = time.monotonic() + seconds
        while time.monotonic() < until:
            v = invoke("wait", until="turn_finished", timeout_ms=5000)
            if v["isError"] and v.get("status") not in ("turn_finished", "timeout"):
                raise RuntimeError("wait failed", v.get("error_code"))
            if v.get("status") == "timeout" or v.get("stop_reason") == "timeout":
                continue
            assert v.get("submission_id") == sid, (v.get("status"), v.get("turn_status"))
            return v
        raise TimeoutError("wait")


def smoke(binary, d, gui):
    with ExitStack() as stack:
        l = Lab(stack, binary, d, gui)
        grants = ["scopea", "scopeb"]
        o = Offline(d, d, grants, None)
        l.boot(o)
        sessions = []
        for grant in grants:
            f = d / grant
            f.mkdir()
            (f / "receipt.txt").write_text("local-" + grant)
            sessions.append(l.start(grant, f))
        assert sessions[0][0] != sessions[1][0]
        l.monitor("waiting", lambda m: m["external"] >= 2 and m["needs_you"] >= 2)
        for i, (target, invoke) in enumerate(sessions):
            o.task = grants if not i else list(reversed(grants))
            o.verified = False
            assert invoke("submit", prompt="blocked")["isError"]
            l.owner_fixture(target, "grant")
            l.owner_fixture(target, "takeover")
            l.monitor("held", lambda m: m["held_or_paused"] >= 1)
            assert invoke("submit", prompt="blocked")["isError"]
            l.owner_fixture(target, "handback")
            s = invoke("submit", prompt="verify scoped project", intent="force_agent")
            queue = json.loads(l.cli("ns", "cat", target + "/machine/ui/queue"))
            assert queue["paused"] and queue["pending_submission_ids"] == [s["submission_id"]], queue
            assert not queue["active_submission_ids"]
            l.cli("ns", "write", target + "/machine/ctl", stdin="queue-v1 continue")
            print("explicit resume", target, flush=True)
            v = l.wait(invoke, s["submission_id"])
            o.drain()
            print(
                "turn",
                v.get("turn_status"),
                [(a["name"], a["status"]) for a in v["actions"]],
                o.verified,
                flush=True,
            )
            assert v["turn_status"] == "completed" and o.verified
            assert sorted(a["status"] for a in v["actions"] if a["name"] == "read_file") == [
                "completed",
                "failed",
            ]
            l.monitor("returned", lambda m: m["held_or_paused"] == 0 and m["external"] >= 2)
        for _, invoke in sessions:
            assert invoke("stop")["stopped"]
        print("PASS", flush=True)
