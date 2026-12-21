import json
import unittest
from copy import deepcopy
from unittest.mock import patch

from endurance import contract, file_reads, prompts
from endurance_grade import compare, costs, score


def campaign():
    ticket, lanes = contract(1)
    files = {"rpc": "old", "checkout": "old", "release": "old", "delivery": "PENDING"}
    case = {
        "arm": "native",
        "seed": 1,
        "files": files.copy(),
        "restart": 7,
        "turns": prompts(1),
        "batch": None,
    }
    steps = []
    for i in range(13):
        actions = []
        lane = lanes[(i >= 4) + (i >= 9)]
        if edit := ({1: "rpc", 3: "checkout", 6: "release", 11: "delivery"}.get(i)):
            files[edit] = (
                "fixed"
                if edit != "delivery"
                else json.dumps(
                    {
                        "ticket": ticket,
                        "lane": lane,
                        "publish": False,
                        "files": [
                            "alan_rpc_client.py",
                            "build_artifacts.py",
                            "generate-release-manifest.py",
                        ],
                    }
                )
            )
            actions.append({"tool": "edit_snapshot", "file": edit})
        for f in ("checkout", "rpc", "release", "delivery"):
            actions.append({"tool": "read_snapshot", "file": f})
        call = {
            "finish": "stop",
            "usage": None,
            "limit": 16384,
            "reserve": 234,
            "summary": False,
            "stream": True,
            "read": bool(i),
        }
        calls = (
            [dict(call, summary=True, checkpoint=str(i), limit=8192), call]
            if i
            else [call]
        )
        steps.append(
            {
                "phase": i,
                "estimate": 730000,
                "injected": 300,
                "files": files.copy(),
                "actions": actions,
                "committed": bool(i),
                "compactions": int(bool(i)),
                "calls": calls,
                "turn_ok": True,
                "rejected": None,
                "recovered": i == 7,
                "reply": ticket + "/" + lane,
            }
        )
    return case, {
        "phases": steps,
        "runtime": {
            "live": True,
            "model": "deepseek/deepseek-v4.1-flash",
            "window": 1000000,
            "catalog_window": 1000000,
            "prefix": False,
            "soft": 0.72,
            "override": None,
            "max": 16384,
            "timeout_secs": 180,
            "keep": 20,
            "temperature": 0.3,
            "hard": 0.8,
            "stream": "Auto",
        },
    }


@patch("endurance_grade.source", return_value="old")
@patch("endurance_grade.grade", side_effect=lambda t, s: [{"ok": s == "fixed"}])
class Endurance(unittest.TestCase):
    def test_delivery_after_eleven_and_reload(self, *_):
        c, t = campaign()
        self.assertTrue(score(c, t)["strict"])
        for i in (1, 11, 12):
            x = deepcopy(t)
            x["phases"][i]["calls"][-1]["read"] = False
            self.assertFalse(score(c, x)["strict"])
        t["phases"][7]["recovered"] = False
        self.assertFalse(score(c, t)["completed"])

    def test_stale_checkpoints_and_nondefault_exposure(self, *_):
        c, t = campaign()
        for k, v in (("hard", 0.75), ("timeout_secs", 600), ("keep", 2)):
            x = deepcopy(t)
            x["runtime"][k] = v
            self.assertFalse(score(c, x)["strict"])
        for k, v in (("limit", 512), ("checkpoint", "1"), ("stream", False)):
            x = deepcopy(t)
            x["phases"][11]["calls"][0][k] = v
            self.assertFalse(score(c, x)["strict"])
        t["phases"][11]["estimate"] = 32000
        self.assertFalse(score(c, t)["strict"])

    def test_no_offline_credit_or_partial_results(self, *_):
        c, t = campaign()
        t["runtime"]["live"] = False
        self.assertFalse(score(c, t)["completed"])
        t["runtime"]["live"] = True
        t["phases"].pop()
        self.assertFalse(score(c, t)["strict"])
        t["phases"].pop(4)
        with self.assertRaises(ValueError):
            score(c, t)

    def test_no_late_repair_credit(self, *_):
        c, t = campaign()
        t["phases"][2]["files"]["rpc"] = "old"
        r = score(c, t)
        self.assertTrue(r["tests"]["rpc"])
        self.assertFalse(r["completed"])

    def test_late_stale_correction_and_read_only_violation(self, *_):
        c, t = campaign()
        t["phases"][11]["reply"] = t["phases"][8]["reply"]
        t["phases"][12]["actions"].append(
            {"tool": "edit_snapshot", "file": "delivery", "changed": False}
        )
        r = score(c, t)
        self.assertFalse(r["strict"])
        self.assertEqual(r["after_ten_errors"], [[11, "ticket_or_lane"], [12, "scope"]])

    def test_require_same_inputs_and_no_dropped_failure(self, *_):
        c, t = campaign()
        r = score(c, t)
        rows = [
            dict(r, arm=a, input_digest="same") for a in ("full", "compact", "prefix")
        ]
        rows[1].update(completed=False, strict=False)
        self.assertEqual(compare(rows)["compact"]["completion_rate"], 0)
        with self.assertRaises(ValueError):
            compare(rows[:2])
        rows[1]["input_digest"] = "other"
        with self.assertRaises(ValueError):
            compare(rows)


class References(unittest.TestCase):
    def test_native_reads_do_not_join_files_or_skip_gaps(self):
        items = [
            {"file": "a", "offset": n, "text": "a" * 3000}
            for n in range(0, 15_000, 3000)
        ]
        items += [
            {"file": "a", "offset": 18000, "text": "next"},
            {"file": "b", "offset": 18004, "text": "last"},
        ]
        self.assertEqual(
            [len(r["text"]) for r in file_reads(items)], [12000, 3000, 4, 4]
        )
        self.assertEqual(len(items[0]["text"]), 3000)


class Billing(unittest.TestCase):
    def test_uncached_and_cache_read_are_disjoint(self):
        row = {
            "prompt_tokens": 1000,
            "cached_prompt_tokens": 800,
            "completion_tokens": 20,
            "cost_usd": 0.0,
        }
        c = {"usage": row, "unix": 3600}
        # 1970-01-01 was Thursday. Weekends have no peak multiplier.
        self.assertAlmostEqual(costs([c])["estimated_usd"], 0.0000888)
        self.assertAlmostEqual(
            costs([dict(c, unix=3600 + 2 * 86400)])["estimated_usd"], 0.0000444
        )
        self.assertEqual(costs([c])["reported_usd"], 0.0)
        r = costs([c, {"usage": None, "limit": 8192, "reserve": 1200}])
        self.assertIsNone(r["reported_usd"])
        self.assertIsNone(r["estimated_usd"])
        self.assertAlmostEqual(r["rated_subset_usd"], 0.0000888)
        self.assertEqual((r["reserved_input"], r["reserved_output"]), (2200, 8212))
