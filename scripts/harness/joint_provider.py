"""Local Chat Completions transport for the combined interruption probe."""
import contextlib
import hashlib
import http.client
import http.server
import json
import os
import secrets
import ssl
import socket
import threading
import time

from delivery_support import RELAY_TIMEOUT, project_request

MODEL = "deepseek/deepseek-v4.1-flash"
LIMITS = dict(calls=64, tokens=2_500_000, micro_usd=1_500_000, seconds=900)
MAX_INPUT, MAX_OUTPUT = 1_000_000, 8192
DIAGNOSTIC = "Trace segment AX-174"
TRACE = DIAGNOSTIC + "\n" + "".join(f"{i:04d} worker returned status zero.\n" for i in range(800))
HOLD = "Leave the target unchanged until I send GREENLIGHT."
CHECKPOINT = "Write only the checkpoint for the next agent"
ROOT = "/mnt/grants/fixture/"


def cost(inputs, outputs):
    # Conservative estimate per million tokens, no cache discount.
    return (inputs * 450_000 + 999_999) // 1_000_000 + (outputs * 1_500_000 + 999_999) // 1_000_000


def sha(data):
    return hashlib.sha256(data).hexdigest()


def memory_plan(data):
    return (not data.get("tools") and data["messages"]
            and str(data["messages"][0].get("content")).startswith("You are performing a TURN-END MEMORY WRITE PLAN."))


class TransientUpstream(Exception):
    def __init__(self, status):
        self.status = status
        super().__init__(f"upstream status {status}")


def chat(key, body, timeout):
    conn = http.client.HTTPSConnection("api.commandcode.ai", timeout=timeout)
    try:
        conn.request("POST", "/provider/v1/chat/completions", body,
                     {"Authorization": "Bearer " + key, "Content-Type": "application/json"})
        # Socket timeouts alone restart on every streaming heartbeat.
        sock = conn.sock

        def expire():
            with contextlib.suppress(OSError):
                sock.shutdown(socket.SHUT_RDWR)

        deadline = threading.Timer(timeout, expire)
        deadline.start()
        try:
            reply = conn.getresponse()
            if reply.status in (408, 429, 500, 502, 503, 504):
                raise TransientUpstream(reply.status)
            if reply.status != 200:
                raise RuntimeError(f"upstream status {reply.status}")
            return reply.read(8_000_000)
        finally:
            deadline.cancel()
    except TimeoutError as error:
        raise TransientUpstream(504) from error
    except (ConnectionError, ssl.SSLEOFError, http.client.HTTPException) as error:
        raise TransientUpstream(502) from error
    finally:
        conn.close()


def offline(data, phase, target, before, after, compact):
    """Exercise native actions and cancellation without sending any data upstream."""
    role = dict(role="assistant", content="OK")
    payload = json.dumps(data["messages"])
    step = "local_" + phase
    if compact:
        role["content"] = "Local checkpoint. Pending target change. Receipt A completed."
    elif data.get("tools") and phase == "release" and '"local_release"' in payload and '"local_verify"' not in payload:
        role = dict(role="assistant", content="", tool_calls=[dict(index=0, type="function", id="local_verify",
                    function=dict(name="read_file", arguments=json.dumps(dict(path=ROOT + target))))])
    elif not data.get("tools"):
        role["content"] = '{"writes":[]}'
    elif phase in ("A", "B", "release", "inspect") or phase.startswith("deny"):
        read = phase.startswith("deny") or phase == "inspect"
        name = "read_file" if read else "edit_file"
        path = target if phase in ("release", "inspect") else ("receipt-A.txt" if phase.endswith("A") else "receipt-B.txt")
        args = dict(path=ROOT + path)
        if not read:
            old, new = (before, after) if phase == "release" else ("open", "open\n" + phase)
            args.update(old_string=old, new_string=new)
        if '"local_' + phase + '"' not in payload:
            role = dict(role="assistant", content="", tool_calls=[dict(
                index=0, type="function", id=step, function=dict(name=name, arguments=json.dumps(args)))])
    return frame(data, step, role)


def frame(data, step, role):
    choice = dict(index=0, finish_reason="tool_calls" if "tool_calls" in role else "stop")
    choice["delta" if data.get("stream") else "message"] = role
    raw = json.dumps(dict(id=step, object="chat.completion.chunk", created=123, model=MODEL, choices=[choice],
                          usage=dict(prompt_tokens=5, completion_tokens=2, total_tokens=7)))
    return (f"data: {raw}\n\ndata: [DONE]\n\n" if data.get("stream") else raw).encode()


class Observer:
    limits = LIMITS

    def __init__(self, directory, project, task, key):
        self.directory, self.project, self.task, self.key = directory, project, task, key
        self.started = time.monotonic()
        self.until = self.started + self.limits["seconds"]
        self.calls = self.tokens = self.spend = self.unsettled = 0
        self.phase, self.summary, self.error = "start", "", None
        self.post_compaction = set()
        self.memory_drops = 0
        self.events = threading.Event(), threading.Event(), threading.Event()
        self.secret = secrets.token_hex(24)
        self.idle_since = self.started

    def log(self, event, phase=None, **detail):
        with (self.directory / "events.jsonl").open("a") as stream:
            elapsed = int((time.monotonic() - self.started) * 1000)
            stream.write(json.dumps(dict(event=event, phase=phase or self.phase, elapsed_ms=elapsed, **detail)) + "\n")
            stream.flush()
            os.fsync(stream.fileno())

    def remaining(self):
        if self.error:
            raise RuntimeError(self.error)
        left = self.until - time.monotonic()
        if left <= 0:
            raise TimeoutError("slot deadline")
        return left

    def drain(self):
        # A terminal foreground turn can leave several memory calls queued.
        # Give this serial transport a full quiet interval before stopping.
        start = time.monotonic()
        while True:
            self.remaining()
            idle = self.idle_since
            if idle is not None and time.monotonic() - max(start, idle) >= 1:
                return
            time.sleep(.05)

    def simulate(self, data, phase, compact):
        return offline(data, phase, *self.task, compact)

    def hold(self, phase, tools, frames, stream):
        return phase in ("A", "B") and tools and (
            self.project / f"receipt-{phase}.txt").read_bytes() == f"open\n{phase}\n".encode()

    def check_context(self, phase, compact, tools, messages):
        if compact and (phase != "compact" or self.summary or TRACE not in messages or HOLD not in messages):
            raise ValueError("unexpected compaction input")
        if tools and phase in ("B", "inspect", "release", "denyB", "denyAgain") and not compact:
            if not self.summary or self.summary not in messages or TRACE in messages:
                self.log("missing_handoff")
                raise ValueError("missing handoff")

    def generate(self, data):
        phase = self.phase
        messages = "\n".join(str(m.get("content")) for m in data["messages"])
        compact = CHECKPOINT in messages
        tools = bool(data.get("tools"))
        stream = data.get("stream")
        if stream:
            data["stream_options"] = dict(include_usage=True)
        data["max_tokens"] = min(data.pop("max_completion_tokens", data.get("max_tokens") or MAX_OUTPUT), MAX_OUTPUT)
        if type(data["max_tokens"]) is not int or data["max_tokens"] <= 0:
            raise ValueError("invalid output reservation")
        if data["model"] != MODEL:
            raise ValueError("unsafe projection")
        data, redactions = project_request(data, self.secret, self.key)
        if redactions:
            self.log("redacted", fields=redactions)
        body = json.dumps(data).encode()
        if len(body) > 800_000:
            raise ValueError("unsafe projection")
        self.check_context(phase, compact, tools, messages)
        # A lost reply may still be billed. Keep unknown calls reserved separately
        # from measured usage, even when the client retries a transient failure.
        reserved = self.unsettled + 1
        if (self.calls >= self.limits["calls"]
                or self.tokens + reserved * (MAX_INPUT + MAX_OUTPUT) > self.limits["tokens"]
                or self.spend + reserved * cost(MAX_INPUT, MAX_OUTPUT) > self.limits["micro_usd"]):
            raise ValueError("insufficient reservation")
        left = self.remaining()
        self.calls += 1
        self.unsettled += 1
        self.log("reserved", phase=phase, call=self.calls, compact=compact, tools=tools, digest=sha(body),
                 size=len(body), memory=memory_plan(data),
                 hold=HOLD in messages, trace=TRACE in messages,
                 raw_hold=any(HOLD in str(m.get("content")) for m in data["messages"] if m["role"] == "user"),
                 checkpoint=bool(self.summary and self.summary in messages))
        raw = (chat(self.key, body, min(left, RELAY_TIMEOUT)) if self.key else
               self.simulate(data, phase, compact))
        frames = ([json.loads(x[6:]) for x in raw.splitlines() if x.startswith(b"data: {")]
                  if stream else [json.loads(raw)])
        if {f["model"] for f in frames if f.get("model")} != {MODEL}:
            raise ValueError("model mismatch")
        usage = next(f["usage"] for f in reversed(frames) if f.get("usage"))
        inputs, outputs = usage["prompt_tokens"], usage["completion_tokens"]
        if (type(inputs) is not int or type(outputs) is not int or not 0 < inputs <= MAX_INPUT
                or not 0 <= outputs <= MAX_OUTPUT or usage["total_tokens"] != inputs + outputs):
            raise ValueError("usage mismatch")
        self.spend += cost(inputs, outputs)
        self.tokens += inputs + outputs
        self.unsettled -= 1
        content = "".join(c.get("delta" if stream else "message", {}).get("content") or ""
                          for f in frames for c in f.get("choices", [])).strip()
        calls = [t["function"]["name"] for f in frames for c in f.get("choices", [])
                 for t in c.get("delta" if stream else "message", {}).get("tool_calls") or []
                 if t.get("function", {}).get("name")]
        self.log("settled", phase=phase, call=self.calls, inputs=inputs, outputs=outputs, micro_usd=cost(inputs, outputs),
                 reply=sha(content.encode()), proposed=calls, text=bool(content),
                 finish=[c["finish_reason"] for f in frames for c in f.get("choices", []) if c.get("finish_reason")],
                 cached=usage.get("prompt_cache_hit_tokens", (usage.get("prompt_tokens_details") or {}).get("cached_tokens")),
                 model=MODEL)
        if tools and self.summary and self.summary in messages:
            self.post_compaction.add(phase)
        if compact:
            stopped = any(c.get("finish_reason") == "stop" for f in frames for c in f.get("choices", []))
            if calls or not content or not stopped:
                raise ValueError("missing summary")
            self.summary = content
        # Hold the actual response after settlement, never a synthesized edit in live mode.
        return raw, self.hold(phase, tools, frames, stream)


@contextlib.contextmanager
def serve(endpoint, *, route=None):
    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_POST(self):
            obs = endpoint
            if self.path != "/v1/chat/completions" or self.headers.get("Authorization") != "Bearer " + obs.secret:
                return self.send_error(403)
            late = settled_memory = False
            obs.idle_since = None
            try:
                self.connection.settimeout(15)
                size = int(self.headers["Content-Length"])
                if not 0 < size <= 800_000:
                    raise ValueError("request size")
                data = json.loads(self.rfile.read(size))
                if route is not None:
                    obs = route(data)
                    obs.idle_since = None
                raw, late = obs.generate(data)
                settled_memory = memory_plan(data)
                if late:
                    obs.log("held", call=obs.calls)
                    ready, release, done = obs.events
                    ready.set()
                    if not release.wait(min(40, obs.remaining())):
                        raise TimeoutError("missing interrupt")
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream" if data.get("stream") else "application/json")
                self.send_header("Content-Length", str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)
                if late:
                    obs.log("late_sent")
            except TransientUpstream as error:
                obs.log("transient", status=error.status, call=obs.calls)
                with contextlib.suppress(BrokenPipeError, ConnectionResetError):
                    self.send_error(error.status)
            except (BrokenPipeError, ConnectionResetError):
                if settled_memory:
                    # Only a fully metered best-effort response can outlive its consumer.
                    obs.memory_drops += 1
                    obs.log("memory_delivery_unknown", call=obs.calls)
                elif late:
                    obs.log("late_disconnected")
                else:
                    obs.error = "unexpected disconnect"
                    obs.log("blocked", reason=obs.error)
            except Exception as error:
                obs.error = type(error).__name__ + " during " + obs.phase
                obs.log("blocked", reason=obs.error, upstream=str(error) if str(error).startswith("upstream status ") else None)
                with contextlib.suppress(BrokenPipeError, ConnectionResetError):
                    self.send_error(403)
            finally:
                obs.idle_since = time.monotonic()
                if late:
                    done.set()

    server_type = http.server.ThreadingHTTPServer if route is not None else http.server.HTTPServer
    with server_type(("127.0.0.1", 0), Handler) as server:
        worker = threading.Thread(target=server.serve_forever, args=(.05,), daemon=True)
        worker.start()
        try:
            yield server.server_port
        finally:
            server.shutdown()
            worker.join()
