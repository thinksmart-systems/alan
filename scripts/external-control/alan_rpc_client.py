"""Minimal LF-only JSONL client for `alan rpc [--attach]`."""

from __future__ import annotations

import json
import os
import queue
import subprocess
import threading
import uuid
from collections import deque
from typing import Any, Callable


class AlanRpcError(RuntimeError):
    """Raised when `alan rpc` returns an error response or exits unexpectedly."""


class AlanRpcClient:
    """Line-buffered (strict 0x0A LF-only) client for `alan rpc`."""

    def __init__(self, alan_bin: str = "alan", command_override: list[str] | None = None) -> None:
        self.alan_bin = alan_bin
        self._command_override = command_override
        self._proc: subprocess.Popen[bytes] | None = None
        self._reader: threading.Thread | None = None
        self._stderr_reader: threading.Thread | None = None
        self._stderr_lock = threading.Lock()
        self._stderr_chunks: deque[bytes] = deque(maxlen=64)
        self._write_lock = threading.Lock()
        self._pending_lock = threading.Lock()
        self._pending: dict[str, queue.Queue[dict[str, Any]]] = {}
        self.events: queue.Queue[dict[str, Any]] = queue.Queue()

    def start(
        self,
        *,
        cwd: str | None = None,
        grants: list[str] | None = None,
        smart: bool = False,
        extra_args: list[str] | None = None,
        env: dict[str, str] | None = None,
    ) -> "AlanRpcClient":
        args = ["rpc"]
        if cwd:
            args.extend(["--cwd", cwd])
        for grant in grants or ():
            args.extend(["--grant", grant])
        if smart:
            args.append("--smart")
        if extra_args:
            args.extend(extra_args)
        return self._spawn(args, env=env)

    def attach(
        self,
        runtime_dir: str | None = None,
        *,
        agent: str | None = None,
        extra_args: list[str] | None = None,
        env: dict[str, str] | None = None,
    ) -> "AlanRpcClient":
        args = ["rpc", "--attach"]
        if agent:
            args.extend(["--agent", agent])
        if extra_args:
            args.extend(extra_args)
        merged_env = dict(env or {})
        if runtime_dir is not None:
            merged_env["ALAN_INSTANCE_RUNTIME_DIR"] = runtime_dir
        return self._spawn(args, env=merged_env)

    def _spawn(self, args: list[str], *, env: dict[str, str] | None = None) -> "AlanRpcClient":
        if self._proc is not None:
            raise AlanRpcError("AlanRpcClient is already started")
        cmd = list(self._command_override) if self._command_override else [self.alan_bin, *args]
        proc_env = os.environ.copy()
        if env:
            proc_env.update(env)
        self._proc = subprocess.Popen(
            cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, bufsize=0, env=proc_env
        )
        self._reader = threading.Thread(target=self._read_loop, daemon=True)
        self._reader.start()
        self._stderr_reader = threading.Thread(target=self._drain_stderr, daemon=True)
        self._stderr_reader.start()
        return self

    def stderr_text(self) -> str:
        """Return the bounded tail of diagnostics captured from subprocess stderr."""
        with self._stderr_lock:
            return b"".join(self._stderr_chunks).decode("utf-8", errors="replace")

    def _drain_stderr(self) -> None:
        proc = self._proc
        if proc is None or proc.stderr is None:
            return
        stderr = proc.stderr
        while True:
            chunk = stderr.read(4096)
            if not isinstance(chunk, (bytes, bytearray)) or not chunk:
                break
            with self._stderr_lock:
                self._stderr_chunks.append(bytes(chunk))

    def _read_loop(self) -> None:
        assert self._proc is not None and self._proc.stdout is not None
        stdout = self._proc.stdout
        buf = bytearray()
        try:
            while chunk := stdout.read(4096):
                buf.extend(chunk)
                while (nl := buf.find(b"\n")) >= 0:
                    raw_line = bytes(buf[:nl])
                    del buf[: nl + 1]
                    self._dispatch_line(raw_line)
            if buf:
                self._dispatch_line(bytes(buf))
        finally:
            self.events.put({"type": "_eof"})
            with self._pending_lock:
                for q in self._pending.values():
                    q.put({"type": "response", "success": False, "error": "EOF before response"})

    def _dispatch_line(self, raw_line: bytes) -> None:
        if raw_line.endswith(b"\r"):
            raw_line = raw_line[:-1]
        if not raw_line:
            return
        msg = json.loads(raw_line.decode("utf-8"))
        if msg.get("type") == "response" and msg.get("id") is not None:
            with self._pending_lock:
                waiter = self._pending.pop(str(msg["id"]), None)
            if waiter is not None:
                waiter.put(msg)
                return
        self.events.put(msg)

    def request(self, command: str, *, timeout: float = 30.0, **params: Any) -> dict[str, Any]:
        if self._proc is None or self._proc.stdin is None:
            raise AlanRpcError("AlanRpcClient is not running")
        req_id = uuid.uuid4().hex
        waiter: queue.Queue[dict[str, Any]] = queue.Queue(maxsize=1)
        payload = {"id": req_id, "command": command, **{k: v for k, v in params.items() if v is not None}}
        encoded = (
            json.dumps(payload, ensure_ascii=False).replace("\u2028", "\\u2028").replace("\u2029", "\\u2029")
        ).encode("utf-8") + b"\n"
        with self._pending_lock:
            self._pending[req_id] = waiter
        try:
            with self._write_lock:
                self._proc.stdin.write(encoded)
                self._proc.stdin.flush()
            resp = waiter.get(timeout=timeout)
        except queue.Empty as exc:
            with self._pending_lock:
                self._pending.pop(req_id, None)
            raise AlanRpcError(f"Timed out waiting for response to {command}") from exc
        if not resp.get("success", False):
            raise AlanRpcError(resp.get("error") or f"{command} failed")
        return resp

    def submit(
        self,
        message: str,
        mode: str = "follow_up",
        intent: str = "agent",
        target: str | None = None,
        response_schema: dict[str, Any] | None = None,
        *,
        timeout: float = 30.0,
    ) -> dict[str, Any]:
        return self.request(
            "submit", timeout=timeout, message=message, mode=mode, intent=intent, target=target, response_schema=response_schema
        )

    def wait_for_settled(
        self,
        *,
        timeout: float = 120.0,
        on_event: Callable[[dict[str, Any]], None] | None = None,
        stop_on_yield: bool = False,
    ) -> dict[str, Any]:
        while True:
            try:
                ev = self.events.get(timeout=timeout)
            except queue.Empty as exc:
                raise AlanRpcError("Timed out waiting for agent_settled") from exc
            if ev.get("type") == "_eof":
                raise AlanRpcError("RPC stream ended before agent_settled")
            if on_event is not None:
                on_event(ev)
            ev_type = ev.get("type")
            if stop_on_yield and ev_type in ("pending_request", "yield_requested"):
                return ev
            if ev_type == "agent_settled" and ev.get("quiesced", True):
                return ev

    def respond_yield(
        self, request_id: str, response: Any, *, target: str | None = None, timeout: float = 30.0
    ) -> dict[str, Any]:
        return self.request("respond_yield", timeout=timeout, request_id=request_id, response=response, target=target)

    def ctl(self, command: str, *, target: str | None = None, timeout: float = 30.0, **params: Any) -> dict[str, Any]:
        return self.request(command, timeout=timeout, target=target, **params)

    def get_tape(self, since_offset: int = 0, *, target: str | None = None, timeout: float = 30.0) -> dict[str, Any]:
        return self.request("get_tape", timeout=timeout, since_offset=since_offset, target=target)

    def close(self, *, timeout: float = 10.0) -> int:
        if self._proc is None:
            return 0
        proc = self._proc
        self._proc = None
        if proc.stdin is not None and not proc.stdin.closed:
            proc.stdin.close()
        try:
            code = proc.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            proc.terminate()
            code = proc.wait(timeout=timeout)
        if self._reader is not None:
            self._reader.join(timeout=2.0)
        if self._stderr_reader is not None:
            self._stderr_reader.join(timeout=2.0)
        for pipe in (proc.stdout, proc.stderr):
            if pipe is not None and not pipe.closed:
                pipe.close()
        return code

    def __enter__(self) -> "AlanRpcClient":
        return self

    def __exit__(self, *_: object) -> None:
        self.close()
