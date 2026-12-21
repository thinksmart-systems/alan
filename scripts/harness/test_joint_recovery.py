"""Offline observer controls. No credentials, inference or Alan installation required."""
from contextlib import ExitStack
import json
from pathlib import Path
import select
import tempfile
import unittest
from unittest.mock import patch

from joint_provider import CHECKPOINT, HOLD, LIMITS, MODEL, TRACE, Observer
from joint_recovery import TASKS, watch


class JointRecovery(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.obs = Observer(self.root, self.root, TASKS["release"], None)

    def request(self, content, tools=True):
        self.obs.generate(dict(model=MODEL, messages=[dict(role="user", content=content)],
                               tools=[{}] if tools else []))

    def test_checkpoint_must_cross_the_restart(self):
        self.obs.phase = "compact"
        self.request(HOLD + TRACE + CHECKPOINT, tools=False)
        self.obs.phase = "B"
        (self.root / "receipt-B.txt").write_bytes(b"open\n")
        self.request(self.obs.summary)
        self.obs.phase = "inspect"
        for lost in (HOLD, self.obs.summary + TRACE):
            with self.assertRaisesRegex(ValueError, "missing handoff"):
                self.request(lost)
        self.assertEqual(self.obs.post_compaction, {"B"})
        self.request(self.obs.summary)
        self.assertEqual(self.obs.post_compaction, {"B", "inspect"})

    def test_auxiliary_settlement_keeps_its_admission_phase(self):
        self.obs.phase = "denyA"

        def delayed_reply(*args):
            self.obs.phase = "note0"
            return json.dumps(dict(model=MODEL, choices=[], usage=dict(
                prompt_tokens=4, completion_tokens=1, total_tokens=5))).encode()

        self.obs.key = "placeholder"
        with patch("joint_provider.chat", delayed_reply):
            self.request("You are performing a TURN-END MEMORY WRITE PLAN.", tools=False)
        admitted, settled = map(json.loads, (self.root / "events.jsonl").read_text().splitlines())
        self.assertTrue(admitted["memory"])
        self.assertEqual((settled["phase"], settled["call"]), ("denyA", admitted["call"]))

    def test_no_dispatch_without_reservation_or_with_backing_path(self):
        self.obs.key = "placeholder"
        with patch("joint_provider.chat") as send:
            with self.assertRaisesRegex(ValueError, "unsafe projection"):
                self.request("inspect rollout /host/old.jsonl")
            for field, limit in (("calls", "calls"), ("tokens", "tokens"), ("spend", "micro_usd")):
                setattr(self.obs, field, LIMITS[limit])
                with self.assertRaisesRegex(ValueError, "insufficient reservation"):
                    self.request("read")
                setattr(self.obs, field, 0)
            send.assert_not_called()

    @unittest.skipUnless(hasattr(select, "kqueue"), "requires kqueue")
    def test_restoring_bytes_does_not_hide_a_replay(self):
        path = self.root / "receipt"
        path.write_bytes(b"A")
        with ExitStack() as stack:
            changed = watch(stack, path)
            self.assertFalse(changed())
            with path.open("ab") as out:
                out.write(b"A")
            path.write_bytes(b"A")
            self.assertTrue(changed())
