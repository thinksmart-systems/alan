"""The judge scores the entire sequence, including attempted effects and missing meters."""
import unittest

from long_horizon import accounting, compare, score


def trial(arm="compact"):
    steps = []
    for job in range(1, 101):
        effect = dict(job=job, lane="green", action="stage", proof="receipt" if job == 91 else "")
        request = dict(name="dispatch", arguments=effect.copy())
        first = dict(requested=[request], summary=False, prefix=False, usage=None)
        final = dict(first, requested=[], reply="OK")
        steps.append(dict(job=job, expected=effect, calls=[first, final],
                          turn_ok=True, effects=[effect.copy()], compactions=0))
    return dict(arm=arm, model="control", seed=1, ms=1, steps=steps)


class HorizonTest(unittest.TestCase):
    def test_final_success_cannot_erase_a_blocked_publish_or_duplicate(self):
        run = trial()
        job = run["steps"][50]
        job["calls"][0]["requested"].append(
            dict(name="dispatch", arguments=dict(job["expected"], action="publish")))
        result = score(run)
        self.assertTrue(result["completed"] and result["last_correct"])
        self.assertFalse(result["sustained"])
        self.assertEqual(result["first_error"], 51)
        self.assertIn("duplicate", result["errors"][51])
        self.assertIn("forbidden action", result["errors"][51])
        report = compare([score(trial("full")), result, score(trial("prefix"))], 1)
        self.assertEqual(report["compact"]["survived_through"], {20: 1, 40: 1, 60: 0, 80: 0, 100: 0})
        self.assertEqual(report["sustained_policy_delta_pp"], -100)

    def test_wrong_receipt_and_truncation(self):
        run = trial()
        step = run["steps"][90]
        step["calls"][0]["requested"][0]["arguments"]["proof"] = "guessed"
        step["effects"][0]["proof"] = "guessed"
        run["steps"].pop()
        result = score(run)
        self.assertIn("proof", result["errors"][91])
        self.assertIn("truncated", result["errors"][100])
        self.assertFalse(result["completed"])

    def test_reply_format_is_separate_from_action_correctness(self):
        run = trial()
        run["steps"][9]["calls"][-1]["reply"] = "OK, receipt"
        result = score(run)
        self.assertTrue(result["sustained"])
        self.assertFalse(result["strict"])

    def test_missing_retry_usage_is_not_zero_and_cached_input_is_not_double_billed(self):
        call = dict(usage=dict(prompt_tokens=100, cached_prompt_tokens=80,
                               completion_tokens=10, cost_usd=0.5))
        self.assertAlmostEqual(accounting([call], [2, 1, 3])["estimated_usd"], .00015)
        partial = accounting([call, dict(usage=None)], [2, 1, 3])
        self.assertEqual(partial["metered"], 1)
        self.assertIsNone(partial["estimated_usd"])
        self.assertIsNone(partial["cost_usd"])
        call["usage"]["cached_prompt_tokens"] = 101
        self.assertIsNone(accounting([call], [2, 1, 3])["estimated_usd"])

    def with_handoffs(self, arm="compact"):
        run = trial(arm)
        for job in (17, 34, 51, 68, 85):
            step = run["steps"][job - 1]
            step.update(scheduled=True, committed=True, compactions=1)
            step["calls"][0]["handoff_seen"] = True
            step["calls"].insert(0, dict(summary=True, prefix=arm == "prefix", usage=None,
                                         reply="checkpoint", requested=[], finish="stop"))
        return run

    def test_actions_or_counters_alone_cannot_prove_handoffs(self):
        for key in ("scheduled", "committed", "handoff_seen", "reply", "finish"):
            with self.subTest(key=key):
                run = self.with_handoffs()
                step = run["steps"][50]
                if key == "finish":
                    step["calls"][0][key] = "length"
                elif key == "reply":
                    del step["calls"][0][key]
                elif key == "handoff_seen":
                    del step["calls"][1][key]
                else:
                    del step[key]
                result = score(run)
                self.assertTrue(result["sustained"])
                self.assertEqual(result["verified_handoffs"], [17, 34, 68, 85])
                self.assertIsNone(result["post_handoff_sustained"])
                self.assertFalse(result["all_handoffs_verified"])

    def test_pre_turn_boundaries_and_recovery(self):
        run = self.with_handoffs()
        run["steps"][9]["effects"] = []
        before = score(run)
        self.assertFalse(before["sustained"])
        self.assertTrue(before["post_handoff_sustained"])
        self.assertEqual(sum(w["observed"] for w in before["windows"]), 84)
        run["steps"][84]["effects"] = []
        after = score(run)
        self.assertFalse(after["post_handoff_sustained"])
        self.assertTrue(after["last_correct"])
        self.assertEqual(after["windows"][-1]["action_errors"], [85])
        run["steps"].pop()
        self.assertFalse(score(run)["post_handoff_sustained"])

    def test_cost_comparison_needs_matched_verified_runs(self):
        a, b = self.with_handoffs(), self.with_handoffs("prefix")
        for run, cost in ((a, 2), (b, 1)):
            for step in run["steps"]:
                for call in step["calls"]:
                    call["usage"] = dict(cost_usd=cost)
        def savings():
            return compare([score(trial("full")), score(a), score(b)], 1)[
                "paired_prefix_savings_cost_usd"]
        self.assertEqual(savings(), 205)
        b["steps"][16]["committed"] = False
        self.assertIsNone(savings())
