"""Unit tests for `AlanRpcClient` using a mock LF-only stdio subprocess."""

from __future__ import annotations

import sys
import unittest
import unittest.mock
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from alan_rpc_client import AlanRpcClient, AlanRpcError

MOCK_SERVER = r"""
import json, sys

def send(obj):
    raw = (
        json.dumps(obj, ensure_ascii=False)
        .replace("\u2028", "\\u2028")
        .replace("\u2029", "\\u2029")
        .encode("utf-8")
        + b"\n"
    )
    sys.stdout.buffer.write(raw)
    sys.stdout.buffer.flush()

buf = bytearray()
while True:
    chunk = sys.stdin.buffer.read1(64) if hasattr(sys.stdin.buffer, "read1") else sys.stdin.buffer.read(1)
    if not chunk:
        break
    buf.extend(chunk)
    while b"\n" in buf:
        idx = buf.index(b"\n")
        line = bytes(buf[:idx]).rstrip(b"\r")
        del buf[: idx + 1]
        if not line:
            continue
        req = json.loads(line.decode("utf-8"))
        cmd = req.get("command")
        rid = req.get("id")
        if cmd == "submit":
            # Emit CRLF and raw U+2028/U+2029 inside JSON string to verify LF-only reader.
            raw_ev = (
                '{"type":"text_delta","chunk":"line1\u2028line2\u2029end"}\r\n'
            ).encode("utf-8")
            sys.stdout.buffer.write(raw_ev[:18])
            sys.stdout.buffer.flush()
            sys.stdout.buffer.write(raw_ev[18:])
            sys.stdout.buffer.flush()
            send({"type": "response", "id": rid, "command": "submit", "success": True, "data": {"submission_id": "sub-1", "echo_schema": req.get("response_schema"), "mode": req.get("mode"), "intent": req.get("intent"), "target": req.get("target")}})
            if req.get("message") == "need-yield":
                send({"type": "pending_request", "request_id": "req-9", "kind": "confirmation", "prompt": "Proceed?"})
            else:
                send({"type": "agent_settled", "quiesced": True, "active_children": 0, "pending_requests": 0})
        elif cmd == "respond_yield":
            send({"type": "response", "id": rid, "command": "respond_yield", "success": True, "data": {"request_id": req.get("request_id")}})
            send({"type": "agent_settled", "quiesced": True, "active_children": 0, "pending_requests": 0})
        elif cmd == "get_tape":
            send({"type": "response", "id": rid, "command": "get_tape", "success": True, "data": {"since_offset": req.get("since_offset", 0), "entries": ["entry-a"]}})
        elif cmd == "compact":
            send({"type": "response", "id": rid, "command": "compact", "success": True, "data": {"ok": True}})
        elif cmd == "bad_cmd":
            send({"type": "response", "id": rid, "command": "bad_cmd", "success": False, "error": "unsupported command"})
        elif cmd == "noisy_stderr":
            sys.stderr.buffer.write(b"x" * (1024 * 1024) + b"\n")
            sys.stderr.buffer.flush()
            send({"type": "response", "id": rid, "command": "noisy_stderr", "success": True, "data": {"ok": True}})
"""


class AlanRpcClientTest(unittest.TestCase):
    def _mock_client(self) -> AlanRpcClient:
        return AlanRpcClient(command_override=[sys.executable, "-u", "-c", MOCK_SERVER])

    def test_lf_only_framing_preserves_unicode_separators_and_correlates_ids(self) -> None:
        seen: list[dict] = []
        with self._mock_client().start() as client:
            resp = client.submit(
                "hello\u2028world",
                mode="steer",
                intent="force_agent",
                target="/agent/root",
                response_schema={"type": "object"},
            )
            self.assertEqual(resp["data"]["submission_id"], "sub-1")
            self.assertEqual(resp["data"]["mode"], "steer")
            self.assertEqual(resp["data"]["intent"], "force_agent")
            self.assertEqual(resp["data"]["target"], "/agent/root")
            self.assertEqual(resp["data"]["echo_schema"], {"type": "object"})

            settled = client.wait_for_settled(on_event=seen.append)
            self.assertTrue(settled["quiesced"])
            text_events = [e for e in seen if e.get("type") == "text_delta"]
            self.assertEqual(len(text_events), 1)
            self.assertEqual(text_events[0]["chunk"], "line1\u2028line2\u2029end")

            tape = client.get_tape(since_offset=42, target="/agent/root")
            self.assertEqual(tape["data"]["since_offset"], 42)

            ctl_resp = client.ctl("compact")
            self.assertTrue(ctl_resp["success"])

            with self.assertRaises(AlanRpcError):
                client.ctl("bad_cmd")

    def test_yield_and_respond_yield_flow(self) -> None:
        with self._mock_client().start() as client:
            client.submit("need-yield")
            yield_ev = client.wait_for_settled(stop_on_yield=True)
            self.assertEqual(yield_ev["type"], "pending_request")
            self.assertEqual(yield_ev["request_id"], "req-9")

            ack = client.respond_yield("req-9", "approve")
            self.assertEqual(ack["data"]["request_id"], "req-9")

            settled = client.wait_for_settled()
            self.assertEqual(settled["type"], "agent_settled")

    def test_submit_and_collect_returns_text_tool_calls_and_terminal_event(self) -> None:
        collect_mock = r"""
import json, sys

def send(obj):
    sys.stdout.buffer.write(json.dumps(obj).encode("utf-8") + b"\n")
    sys.stdout.buffer.flush()

buf = bytearray()
while chunk := (sys.stdin.buffer.read1(64) if hasattr(sys.stdin.buffer, "read1") else sys.stdin.buffer.read(1)):
    buf.extend(chunk)
    while b"\n" in buf:
        idx = buf.index(b"\n")
        line = bytes(buf[:idx]).rstrip(b"\r")
        del buf[: idx + 1]
        if not line:
            continue
        req = json.loads(line.decode("utf-8"))
        send({"type": "response", "id": req["id"], "command": req["command"], "success": True, "data": {"submission_id": "sub-1"}})
        if req.get("message") == "need-yield":
            send({"type": "text_delta", "submission_id": "sub-1", "chunk": "before yield", "is_final": False})
            send({"type": "pending_request", "request_id": "req-9", "kind": "confirmation", "prompt": "Proceed?"})
            continue
        send({"type": "tool_start", "name": "read_file"})
        send({"type": "tool_end", "name": "read_file"})
        send({"type": "error", "error_code": "RUNTIME_ERROR", "message": "boom"})
        send({"type": "text_delta", "submission_id": "sub-1", "chunk": "hello ", "is_final": False})
        send({"type": "text_delta", "submission_id": "sub-1", "chunk": "world", "is_final": True})
        send({"type": "turn_finished", "submission_id": "sub-1", "status": "completed"})
        send({"type": "agent_settled", "quiesced": True, "active_children": 0, "pending_requests": 0})
"""
        client = AlanRpcClient(command_override=[sys.executable, "-u", "-c", collect_mock])
        with client.start():
            result = client.submit_and_collect("hello", timeout=5.0)
            self.assertEqual(result["submission_id"], "sub-1")
            self.assertEqual(result["text"], "hello world")
            self.assertEqual(result["event"]["type"], "turn_finished")
            self.assertEqual(result["event"]["status"], "completed")
            self.assertTrue(result["settled"])
            self.assertEqual(result["tool_calls"], 1)
            self.assertEqual(len(result["errors"]), 1)
            self.assertEqual(result["errors"][0]["message"], "boom")

            yielded = client.submit_and_collect("need-yield", timeout=5.0, stop_on_yield=True)
            self.assertEqual(yielded["text"], "before yield")
            self.assertEqual(yielded["event"]["type"], "pending_request")
            self.assertEqual(yielded["event"]["request_id"], "req-9")
            self.assertFalse(yielded["settled"])
            self.assertEqual(yielded["tool_calls"], 0)
            self.assertEqual(yielded["errors"], [])

    def test_submit_and_collect_ignores_historical_attach_replay(self) -> None:
        attach_collect_mock = r"""
import json, sys

def send(obj):
    sys.stdout.buffer.write(json.dumps(obj).encode("utf-8") + b"\n")
    sys.stdout.buffer.flush()

send({"type": "tool_start", "name": "read_file"})
send({"type": "text_delta", "submission_id": "sub-old", "chunk": "HISTORICAL ANSWER ", "is_final": True})
send({"type": "error", "error_code": "RUNTIME_ERROR", "message": "old untagged error"})
send({"type": "turn_finished", "submission_id": "sub-old", "status": "completed"})
send({"type": "agent_settled", "quiesced": True, "active_children": 0, "pending_requests": 0})

buf = bytearray()
while chunk := (sys.stdin.buffer.read1(64) if hasattr(sys.stdin.buffer, "read1") else sys.stdin.buffer.read(1)):
    buf.extend(chunk)
    while b"\n" in buf:
        idx = buf.index(b"\n")
        line = bytes(buf[:idx]).rstrip(b"\r")
        del buf[: idx + 1]
        if not line:
            continue
        req = json.loads(line.decode("utf-8"))
        send({"type": "response", "id": req["id"], "command": req["command"], "success": True, "data": {"submission_id": "sub-new"}})
        send({"type": "tool_start", "name": "grep"})
        send({"type": "text_delta", "submission_id": "sub-new", "chunk": "fresh answer", "is_final": True})
        send({"type": "turn_finished", "submission_id": "sub-new", "status": "completed"})
        send({"type": "agent_settled", "quiesced": True, "active_children": 0, "pending_requests": 0})
"""
        client = AlanRpcClient(command_override=[sys.executable, "-u", "-c", attach_collect_mock])
        with client.attach("/tmp/mock-rt"):
            result = client.submit_and_collect("new task", timeout=5.0)
            self.assertEqual(result["submission_id"], "sub-new")
            self.assertEqual(result["text"], "fresh answer")
            self.assertEqual(result["tool_calls"], 1)
            self.assertEqual(result["errors"], [])
            self.assertTrue(result["settled"])

    def test_submit_and_collect_preserves_events_emitted_before_submit_ack(self) -> None:
        pre_ack_mock = r"""
import json, sys

def send(obj):
    sys.stdout.buffer.write(json.dumps(obj).encode("utf-8") + b"\n")
    sys.stdout.buffer.flush()

buf = bytearray()
while chunk := (sys.stdin.buffer.read1(64) if hasattr(sys.stdin.buffer, "read1") else sys.stdin.buffer.read(1)):
    buf.extend(chunk)
    while b"\n" in buf:
        idx = buf.index(b"\n")
        line = bytes(buf[:idx]).rstrip(b"\r")
        del buf[: idx + 1]
        if not line:
            continue
        req = json.loads(line.decode("utf-8"))
        # Emit tool_start, text_delta, and turn_finished BEFORE the submit response ack.
        send({"type": "tool_start", "name": "read_file"})
        send({"type": "text_delta", "submission_id": "sub-early", "chunk": "early answer", "is_final": True})
        send({"type": "turn_finished", "submission_id": "sub-early", "status": "completed"})
        send({"type": "response", "id": req["id"], "command": req["command"], "success": True, "data": {"submission_id": "sub-early"}})
        send({"type": "agent_settled", "quiesced": True, "active_children": 0, "pending_requests": 0})
"""
        client = AlanRpcClient(command_override=[sys.executable, "-u", "-c", pre_ack_mock])
        with client.start():
            result = client.submit_and_collect("fast task", timeout=5.0)
            self.assertEqual(result["submission_id"], "sub-early")
            self.assertEqual(result["text"], "early answer")
            self.assertEqual(result["tool_calls"], 1)
            self.assertTrue(result["settled"])

    def test_attach_arguments_and_clean_eof_close(self) -> None:
        client = AlanRpcClient(alan_bin="echo")
        with unittest.mock.patch("subprocess.Popen") as popen_mock:
            proc = unittest.mock.MagicMock()
            proc.stdout.read.return_value = b""
            proc.stderr.read.return_value = b""
            proc.stdin.closed = False
            proc.wait.return_value = 0
            popen_mock.return_value = proc

            client.attach("/tmp/alan-rt", agent="/agent/3")
            args, kwargs = popen_mock.call_args
            self.assertEqual(args[0], ["echo", "rpc", "--attach", "--agent", "/agent/3"])
            self.assertEqual(kwargs["env"]["ALAN_INSTANCE_RUNTIME_DIR"], "/tmp/alan-rt")
            code = client.close()
            self.assertEqual(code, 0)
            proc.stdin.close.assert_called_once()

    def test_start_posture_trust_and_isolated_flags(self) -> None:
        cases = [
            ({}, ["echo", "rpc", "--isolated"]),
            ({"posture": "governed"}, ["echo", "rpc", "--isolated"]),
            ({"smart": True}, ["echo", "rpc", "--isolated", "--smart"]),
            ({"posture": "confined-smart"}, ["echo", "rpc", "--isolated", "--smart"]),
            ({"posture": "confined-smart", "smart": True}, ["echo", "rpc", "--isolated", "--smart"]),
            ({"trust": True}, ["echo", "rpc", "--isolated", "--trust"]),
            ({"posture": "confined-trusted"}, ["echo", "rpc", "--isolated", "--trust"]),
            ({"posture": "confined-trusted", "trust": True}, ["echo", "rpc", "--isolated", "--trust"]),
            ({"extra_args": ["--isolated"]}, ["echo", "rpc", "--isolated"]),
            ({"extra_args": ["--ephemeral"]}, ["echo", "rpc", "--isolated", "--ephemeral"]),
        ]
        for start_kwargs, expected_cmd in cases:
            with self.subTest(start_kwargs=start_kwargs):
                client = AlanRpcClient(alan_bin="echo")
                with unittest.mock.patch("subprocess.Popen") as popen_mock:
                    proc = unittest.mock.MagicMock()
                    proc.stdout.read.return_value = b""
                    proc.stderr.read.return_value = b""
                    proc.stdin.closed = False
                    proc.wait.return_value = 0
                    popen_mock.return_value = proc

                    client.start(**start_kwargs)
                    args, _ = popen_mock.call_args
                    self.assertEqual(args[0], expected_cmd)
                    client.close()

    def test_start_rejects_conflicting_or_invalid_posture(self) -> None:
        bad_cases = [
            {"smart": True, "trust": True},
            {"posture": "governed", "smart": True},
            {"posture": "governed", "trust": True},
            {"posture": "confined-smart", "trust": True},
            {"posture": "confined-trusted", "smart": True},
            {"posture": "unsafe-host-account"},
            {"posture": "unknown"},
        ]
        for start_kwargs in bad_cases:
            with self.subTest(start_kwargs=start_kwargs):
                client = AlanRpcClient(alan_bin="echo")
                with self.assertRaises(ValueError):
                    client.start(**start_kwargs)

    def test_large_stderr_output_does_not_deadlock(self) -> None:
        with self._mock_client().start() as client:
            resp = client.request("noisy_stderr", timeout=5.0)
            self.assertTrue(resp["success"])
            self.assertTrue(client.stderr_text())

    def test_wait_for_settled_skips_historical_attach_replay(self) -> None:
        attach_mock = r"""
import json, sys, time

def send(obj):
    sys.stdout.buffer.write(json.dumps(obj).encode("utf-8") + b"\n")
    sys.stdout.buffer.flush()

# Replay historical resolved yield + completed turn before any new submit.
send({"type": "yield_requested", "request_id": "req-old", "kind": "confirmation", "prompt": "Old?"})
send({"type": "yield_resolved", "request_id": "req-old", "status": "approved"})
send({"type": "turn_finished", "submission_id": "sub-old", "status": "completed"})
send({"type": "agent_settled", "quiesced": True, "active_children": 0, "pending_requests": 0})

buf = bytearray()
while chunk := (sys.stdin.buffer.read1(64) if hasattr(sys.stdin.buffer, "read1") else sys.stdin.buffer.read(1)):
    buf.extend(chunk)
    while b"\n" in buf:
        idx = buf.index(b"\n")
        line = bytes(buf[:idx]).rstrip(b"\r")
        del buf[: idx + 1]
        if not line:
            continue
        req = json.loads(line.decode("utf-8"))
        send({"type": "response", "id": req["id"], "command": req["command"], "success": True, "data": {"submission_id": "sub-new"}})
        # Simulate delayed historical agent_settled interleaved after submit response.
        send({"type": "agent_settled", "quiesced": True, "active_children": 1, "pending_requests": 0})
        send({"type": "text_delta", "submission_id": "sub-new", "chunk": "fresh answer", "is_final": True})
        send({"type": "turn_finished", "submission_id": "sub-new", "status": "completed"})
        send({"type": "agent_settled", "quiesced": True, "active_children": 0, "pending_requests": 0})
"""
        client = AlanRpcClient(command_override=[sys.executable, "-u", "-c", attach_mock])
        with client.attach("/tmp/mock-rt"):
            client.submit("do new task")
            seen: list[dict] = []
            settled = client.wait_for_settled(timeout=5.0, on_event=seen.append, stop_on_yield=True)
            self.assertEqual(settled["type"], "agent_settled")
            self.assertEqual(settled["active_children"], 0)
            self.assertTrue(any(e.get("submission_id") == "sub-new" and e.get("type") == "turn_finished" for e in seen))

    def test_wait_for_settled_ignores_pre_ack_settlement_without_turn_finished(self) -> None:
        minimal_mock = r"""
import json, sys

def send(obj):
    sys.stdout.buffer.write(json.dumps(obj).encode("utf-8") + b"\n")
    sys.stdout.buffer.flush()

send({"type": "agent_settled", "quiesced": True, "seq": "old"})
buf = bytearray()
while chunk := (sys.stdin.buffer.read1(64) if hasattr(sys.stdin.buffer, "read1") else sys.stdin.buffer.read(1)):
    buf.extend(chunk)
    while b"\n" in buf:
        idx = buf.index(b"\n")
        line = bytes(buf[:idx]).rstrip(b"\r")
        del buf[: idx + 1]
        if not line:
            continue
        req = json.loads(line.decode("utf-8"))
        send({"type": "response", "id": req["id"], "command": req["command"], "success": True, "data": {"submission_id": "sub-1"}})
        send({"type": "agent_settled", "quiesced": True, "seq": "new"})
"""
        client = AlanRpcClient(command_override=[sys.executable, "-u", "-c", minimal_mock])
        with client.attach("/tmp/mock-rt"):
            client.submit("hello")
            settled = client.wait_for_settled(timeout=5.0)
            self.assertEqual(settled["seq"], "new")

    def test_wait_for_settled_enforces_cumulative_timeout_across_event_stream(self) -> None:
        stream_mock = r"""
import json, sys, time

def send(obj):
    sys.stdout.buffer.write(json.dumps(obj).encode("utf-8") + b"\n")
    sys.stdout.buffer.flush()

buf = bytearray()
while chunk := (sys.stdin.buffer.read1(64) if hasattr(sys.stdin.buffer, "read1") else sys.stdin.buffer.read(1)):
    buf.extend(chunk)
    while b"\n" in buf:
        idx = buf.index(b"\n")
        line = bytes(buf[:idx]).rstrip(b"\r")
        del buf[: idx + 1]
        if not line:
            continue
        req = json.loads(line.decode("utf-8"))
        send({"type": "response", "id": req["id"], "command": req["command"], "success": True, "data": {"submission_id": "sub-1"}})
        for i in range(25):
            send({"type": "text_delta", "submission_id": "sub-1", "chunk": f"{i}", "is_final": False})
            time.sleep(0.01)
        send({"type": "turn_finished", "submission_id": "sub-1", "status": "completed"})
        send({"type": "agent_settled", "quiesced": True, "active_children": 0, "pending_requests": 0})
"""
        client = AlanRpcClient(command_override=[sys.executable, "-u", "-c", stream_mock])
        with client.start():
            client.submit("stream forever")
            with self.assertRaises(AlanRpcError):
                client.wait_for_settled(timeout=0.06)


    def test_eof_before_response_includes_stderr_tail(self) -> None:
        crashing_mock = r"""
import sys

sys.stdin.buffer.readline()
sys.stderr.buffer.write(b"error: HOST_NOT_RUNNING: no live canonical Alan host\n")
sys.stderr.buffer.flush()
sys.exit(1)
"""
        client = AlanRpcClient(command_override=[sys.executable, "-u", "-c", crashing_mock])
        with client.start():
            with self.assertRaises(AlanRpcError) as ctx:
                client.request("get_tape", timeout=5.0)
            message = str(ctx.exception)
            self.assertIn("EOF before response", message)
            self.assertIn("HOST_NOT_RUNNING", message)

    def test_eof_before_response_without_stderr_keeps_plain_message(self) -> None:
        silent_mock = r"""
import sys

sys.stdin.buffer.readline()
"""
        client = AlanRpcClient(command_override=[sys.executable, "-u", "-c", silent_mock])
        with client.start():
            with self.assertRaises(AlanRpcError) as ctx:
                client.request("get_tape", timeout=5.0)
            self.assertEqual(str(ctx.exception), "EOF before response")


if __name__ == "__main__":
    unittest.main()
