"""Minimal LF-only JSONL client for `alan rpc [--attach]`."""

from __future__ import annotations

import json
import os
import queue
import subprocess
import threading
import time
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
        self._pending: dict[str, queue.Queue[tuple[int, dict[str, Any]]]] = {}
        self._state_lock = threading.Lock()
        self._stream_seq = 0
        self._last_event_seq = 0
        self._event_seqs: deque[int] = deque()
        self._min_settled_seq = 0
        self._pending_submissions: set[str] = set()
        self._consumed_submissions: set[str] = set()
        self._finished_seqs: dict[str, int] = {}
        self._resolved_yields: set[str] = set()
        self._saw_turn_finished = False
        self.events: queue.Queue[dict[str, Any]] = queue.Queue()

    def start(
        self,
        *,
        cwd: str | None = None,
        grants: list[str] | None = None,
        posture: str | None = None,
        smart: bool = False,
        trust: bool = False,
        extra_args: list[str] | None = None,
        env: dict[str, str] | None = None,
    ) -> "AlanRpcClient":
        if smart and trust:
            raise ValueError("Cannot pass both smart=True and trust=True")
        if posture is not None:
            normalized = posture.strip()
            if normalized not in ("governed", "confined-smart", "confined-trusted"):
                raise ValueError(
                    f"Unsupported posture {posture!r}; expected 'governed', 'confined-smart', or 'confined-trusted'"
                )
            if smart and normalized != "confined-smart":
                raise ValueError(f"Conflicting posture={posture!r} and smart=True")
            if trust and normalized != "confined-trusted":
                raise ValueError(f"Conflicting posture={posture!r} and trust=True")
            resolved_posture = normalized
        elif smart:
            resolved_posture = "confined-smart"
        elif trust:
            resolved_posture = "confined-trusted"
        else:
            resolved_posture = "governed"

        args = ["rpc"]
        # `alan rpc` attaches to the canonical instance by default; `start()` owns an
        # isolated foreground instance, so opt out unless the caller already did.
        if not extra_args or "--isolated" not in extra_args:
            args.append("--isolated")
        if cwd:
            args.extend(["--cwd", cwd])
        for grant in grants or ():
            args.extend(["--grant", grant])
        if resolved_posture == "confined-smart":
            args.append("--smart")
        elif resolved_posture == "confined-trusted":
            args.append("--trust")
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
            with self._state_lock:
                self._stream_seq += 1
                self._event_seqs.append(self._stream_seq)
                self.events.put({"type": "_eof"})
            stderr_tail = self._stderr_tail()
            error = "EOF before response"
            if stderr_tail:
                error = f"{error}: {stderr_tail}"
            with self._pending_lock:
                for q in self._pending.values():
                    q.put((0, {"type": "response", "success": False, "error": error}))

    def _stderr_tail(self) -> str:
        """Return the captured stderr tail, waiting briefly for the drain thread to finish."""
        reader = self._stderr_reader
        if reader is not None and reader is not threading.current_thread():
            reader.join(timeout=0.2)
        return self.stderr_text().strip()

    def _enqueue_event(self, seq: int, msg: dict[str, Any]) -> None:
        with self._state_lock:
            ev_type = msg.get("type")
            if ev_type == "turn_finished":
                self._saw_turn_finished = True
                sid = msg.get("submission_id")
                if isinstance(sid, str):
                    self._finished_seqs[sid] = seq
            elif ev_type == "yield_resolved" and isinstance(msg.get("request_id"), str):
                self._resolved_yields.add(msg["request_id"])
            self._event_seqs.append(seq)
            self.events.put(msg)

    def _dispatch_line(self, raw_line: bytes) -> None:
        if raw_line.endswith(b"\r"):
            raw_line = raw_line[:-1]
        if not raw_line:
            return
        msg = json.loads(raw_line.decode("utf-8"))
        with self._state_lock:
            self._stream_seq += 1
            seq = self._stream_seq
        if msg.get("type") == "response" and msg.get("id") is not None:
            with self._pending_lock:
                waiter = self._pending.pop(str(msg["id"]), None)
            if waiter is not None:
                waiter.put((seq, msg))
                return
        self._enqueue_event(seq, msg)

    def _request_with_seq(
        self, command: str, *, timeout: float = 30.0, **params: Any
    ) -> tuple[int, dict[str, Any]]:
        if self._proc is None or self._proc.stdin is None:
            raise AlanRpcError("AlanRpcClient is not running")
        req_id = uuid.uuid4().hex
        waiter: queue.Queue[tuple[int, dict[str, Any]]] = queue.Queue(maxsize=1)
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
            seq, resp = waiter.get(timeout=timeout)
        except queue.Empty as exc:
            with self._pending_lock:
                self._pending.pop(req_id, None)
            raise AlanRpcError(f"Timed out waiting for response to {command}") from exc
        if not resp.get("success", False):
            raise AlanRpcError(resp.get("error") or f"{command} failed")
        return seq, resp

    def request(self, command: str, *, timeout: float = 30.0, **params: Any) -> dict[str, Any]:
        _, resp = self._request_with_seq(command, timeout=timeout, **params)
        return resp

    def submit(
        self,
        message: str,
        mode: str = "follow_up",
        intent: str = "agent",
        target: str | None = None,
        response_schema: dict[str, Any] | None = None,
        reasoning_effort: str | None = None,
        *,
        timeout: float = 30.0,
    ) -> dict[str, Any]:
        resp_seq, resp = self._request_with_seq(
            "submit",
            timeout=timeout,
            message=message,
            mode=mode,
            intent=intent,
            target=target,
            response_schema=response_schema,
            reasoning_effort=reasoning_effort,
        )
        sub_id = (resp.get("data") or {}).get("submission_id")
        with self._state_lock:
            finished_seq = self._finished_seqs.get(sub_id) if isinstance(sub_id, str) else None
            if finished_seq is not None:
                self._min_settled_seq = max(self._min_settled_seq, finished_seq)
            else:
                self._min_settled_seq = max(self._min_settled_seq, resp_seq)
                if isinstance(sub_id, str) and sub_id not in self._consumed_submissions:
                    self._pending_submissions.add(sub_id)
        return resp

    def wait_for_settled(
        self,
        *,
        timeout: float = 120.0,
        on_event: Callable[[dict[str, Any]], None] | None = None,
        stop_on_yield: bool = False,
    ) -> dict[str, Any]:
        deadline = time.monotonic() + timeout
        while True:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise AlanRpcError("Timed out waiting for agent_settled")
            try:
                ev = self.events.get(timeout=remaining)
            except queue.Empty as exc:
                raise AlanRpcError("Timed out waiting for agent_settled") from exc
            with self._state_lock:
                ev_seq = self._event_seqs.popleft() if self._event_seqs else 0
                self._last_event_seq = ev_seq
            if ev.get("type") == "_eof":
                raise AlanRpcError("RPC stream ended before agent_settled")
            if on_event is not None:
                on_event(ev)
            ev_type = ev.get("type")
            if ev_type == "turn_finished":
                sid = ev.get("submission_id")
                if isinstance(sid, str):
                    with self._state_lock:
                        self._consumed_submissions.add(sid)
                        self._pending_submissions.discard(sid)
            elif stop_on_yield and ev_type in ("pending_request", "yield_requested"):
                req_id = ev.get("request_id")
                with self._state_lock:
                    stale = isinstance(req_id, str) and req_id in self._resolved_yields
                if not stale:
                    return ev
            elif ev_type == "agent_settled" and ev.get("quiesced", True):
                with self._state_lock:
                    ready = ev_seq > self._min_settled_seq and (
                        not self._pending_submissions or not self._saw_turn_finished
                    )
                if ready:
                    return ev

    def submit_and_collect(
        self,
        message: str,
        *,
        mode: str = "follow_up",
        intent: str = "agent",
        target: str | None = None,
        response_schema: dict[str, Any] | None = None,
        reasoning_effort: str | None = None,
        timeout: float = 120.0,
        stop_on_yield: bool = False,
    ) -> dict[str, Any]:
        """Submit one message and collect its streamed result until settled or yielded.

        Returns a dict with the `submission_id`, the joined `text` deltas, the
        terminal `event` (the `turn_finished` event, or the yield event when
        `stop_on_yield` stopped the wait), whether the agent `settled`, the
        number of `tool_calls` started, and any streamed `errors`.
        """
        with self._state_lock:
            pre_submit_seq = self._stream_seq
        resp = self.submit(
            message,
            mode=mode,
            intent=intent,
            target=target,
            response_schema=response_schema,
            reasoning_effort=reasoning_effort,
        )
        submission_id = (resp.get("data") or {}).get("submission_id")
        chunks: list[str] = []
        tool_calls = 0
        errors: list[dict[str, Any]] = []
        turn_finished: dict[str, Any] | None = None

        def on_event(ev: dict[str, Any]) -> None:
            nonlocal tool_calls, turn_finished
            if turn_finished is not None:
                return
            ev_type = ev.get("type")
            ev_sub = ev.get("submission_id")
            if isinstance(submission_id, str) and isinstance(ev_sub, str):
                if ev_sub != submission_id:
                    if ev_type == "turn_finished":
                        tool_calls = 0
                        errors.clear()
                    return
            else:
                with self._state_lock:
                    ev_seq = self._last_event_seq
                if ev_seq <= pre_submit_seq:
                    return
            if ev_type == "text_delta":
                for key in ("chunk", "text", "delta", "content"):
                    value = ev.get(key)
                    if isinstance(value, str):
                        chunks.append(value)
                        break
            elif ev_type == "tool_start":
                tool_calls += 1
            elif ev_type == "turn_finished":
                turn_finished = ev
            elif ev_type == "error":
                errors.append(ev)

        terminal = self.wait_for_settled(
            timeout=timeout, stop_on_yield=stop_on_yield, on_event=on_event
        )
        yielded = terminal.get("type") in ("pending_request", "yield_requested")
        return {
            "submission_id": submission_id,
            "text": "".join(chunks),
            "event": terminal if yielded or turn_finished is None else turn_finished,
            "settled": not yielded,
            "tool_calls": tool_calls,
            "errors": errors,
        }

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
