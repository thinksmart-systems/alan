"""Regression tests for the distinction between a good patch and a verified run."""

import unittest
from unittest.mock import patch

from engineering_grade import score


def trial():
    rows = []
    for phase in range(4):
        summary = {
            "summary": True,
            "finish": "stop",
            "checkpoint": "keep latest requirement",
            "usage": None,
        }
        edit = {"summary": False, "read": True, "finish": "stop", "usage": None}
        rows.append(
            {
                "phase": phase,
                "turn_ok": True,
                "actions": [{"changed": phase == 1}],
                "source": "after" if phase else "before",
                "calls": [summary, edit] if phase else [edit],
                "committed": bool(phase),
                "compactions": int(bool(phase)),
            }
        )
    return {"phases": rows}


@patch("engineering_grade.source", return_value="before")
@patch("engineering_grade.grade", return_value=[{"ok": True}])
class EngineeringTests(unittest.TestCase):
    def test_checks_do_not_hide_interruption_or_scope_violation(self, *_):
        for phase in [0, 3]:
            t = trial()
            t["phases"][phase]["actions"][0]["changed"] = True
            self.assertFalse(score("rpc", t)["passed"])
        t = trial()
        t["phases"].pop()
        self.assertFalse(score("rpc", t)["passed"])

    def test_summary_must_be_installed_and_read_without_truncation(self, *_):
        self.assertTrue(score("rpc", trial())["long_passed"])
        for key in ("committed", "finish", "read"):
            t = trial()
            s = t["phases"][2]
            if key == "committed":
                s["committed"] = False
            elif key == "finish":
                s["calls"][0]["finish"] = "length"
            else:
                s["calls"][1]["read"] = False
            result = score("rpc", t)
            self.assertTrue(result["passed"])
            self.assertFalse(result["long_passed"])

    def test_reordered_or_missing_turns_fail(self, *_):
        t = trial()
        t["phases"].pop(1)
        with self.assertRaises(ValueError):
            score("checkout", t)

    def test_successful_short_task_cannot_claim_multiple_handoffs(self, *_):
        t = trial()
        for s in t["phases"]:
            s.update(compactions=0, committed=False, calls=s["calls"][-1:])
        self.assertTrue(score("release", t)["passed"])
        self.assertFalse(score("release", t)["long_passed"])

    def test_terminal_state_and_rejected_requests_are_a_gate(self, *_):
        for terminal in (None, "length", "tool_calls"):
            t = trial()
            t["phases"][2]["calls"][-1]["finish"] = terminal
            self.assertFalse(score("rpc", t)["passed"])
        t = trial()
        t["phases"][3]["rejected"] = "budget"
        self.assertFalse(score("rpc", t)["passed"])

    def test_rolled_back_or_failed_summaries_do_not_earn_long_credit(self, *_):
        t = trial()
        t["phases"][1]["calls"].insert(
            0, {"summary": True, "error": "timeout", "usage": None}
        )
        self.assertFalse(score("rpc", t)["long_passed"])

    def test_live_window_is_verified_against_the_provider(self, *_):
        t = trial()
        t["runtime"] = {"live": True, "catalog_window": 1000000, "window": 32768}
        self.assertFalse(score("rpc", t)["passed"])
        t["runtime"]["override"] = 32768
        self.assertTrue(score("rpc", t)["passed"])
