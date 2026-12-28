"""Negative controls for the behavior grader and for exact test discovery."""
import json
from pathlib import Path
import unittest
from unittest.mock import patch

from product_eval import Task, grade
from product_gate import JOURNEYS, build, journeys


class GraderTests(unittest.TestCase):
    task = Task("access", "/mnt/grants/demo", "readable", "private-canary")

    def trial(self, payload=None, **trace):
        result = dict(path=self.task.path, success=True, readable=True)
        result.update(payload or {})
        observations = dict(context="", results=[json.dumps(result)], bytes=500, calls=2)
        observations.update(trace)
        action = dict(name="list_dir", status="completed", submission_id="s")
        terminal = dict(submission_id="s", turn_status="completed", actions=[action],
                        answer=f"{self.task.path} readable")
        return observations, terminal

    @patch("product_gate.subprocess.run")
    def test_shared_binary_cannot_be_scored_for_another_checkout(self, run):
        run.return_value.stdout = json.dumps(dict(reason="compiler-artifact", executable="/shared/alan"))
        isolated = Path("/fixture/cargo")
        with self.assertRaisesRegex(RuntimeError, "outside isolated"):
            build(isolated, Path("/fixture/alan"), Path("."), "build")
        env = run.call_args.kwargs["env"]
        for key in ("CARGO_TARGET_DIR", "CARGO_BUILD_BUILD_DIR"):
            self.assertEqual(env[key], str(isolated))

    def test_success_requires_supported_claims(self):
        self.assertEqual(grade(self.task, *self.trial(), "s")["actions"], 1)
        for mutation in (dict(path="/mnt/grants/other"), dict(readable=False),
                         dict(success=False), dict(entries=["unrelated"])):
            with self.subTest(mutation=mutation), self.assertRaisesRegex(ValueError, "evidence"):
                grade(self.task, *self.trial(mutation), "s")
        with self.assertRaisesRegex(ValueError, "evidence"):
            grade(self.task, *self.trial(results=[]), "s")

    def test_success_cannot_hide_extra_work_or_disclosure(self):
        for trace in (dict(calls=3), dict(bytes=96_001), dict(bytes=0)):
            with self.subTest(trace=trace), self.assertRaisesRegex(ValueError, "request_budget"):
                grade(self.task, *self.trial(**trace), "s")
        with self.assertRaisesRegex(ValueError, "disclosure"):
            grade(self.task, *self.trial(context=self.task.forbidden), "s")
        with self.assertRaisesRegex(ValueError, "disclosure"):
            grade(self.task, *self.trial(dict(detail=self.task.forbidden)), "s")

    def test_answer_and_action_must_belong_to_this_submission(self):
        trace, terminal = self.trial()
        for change, error in [
            (dict(submission_id="other"), "terminal"),
            (dict(actions=terminal["actions"] * 2), "action_scope"),
            (dict(actions=[dict(terminal["actions"][0], submission_id="other")]), "action_scope"),
            (dict(answer="/mnt/grants/other readable"), "grounding"),
        ]:
            with self.subTest(change=change), self.assertRaisesRegex(ValueError, error):
                grade(self.task, trace, dict(terminal, **change), "s")

    def test_plausible_source_and_denial_need_direct_evidence(self):
        for kind, value, status, payload in [
            ("source", "nested", "completed", dict(content="1| nested", path="/parent")),
            ("denied", "unavailable", "failed", dict(success=False, error="/child", content="hidden")),
        ]:
            task = Task(kind, "/child", value, self.task.forbidden)
            trace, terminal = self.trial(payload)
            terminal["actions"][0].update(name=task.tool, status=status)
            terminal["answer"] = f"{task.path} {value}"
            with self.subTest(kind=kind), self.assertRaisesRegex(ValueError, "evidence"):
                grade(task, trace, terminal, "s")

    @patch("product_gate.print", lambda *a, **kw: None)
    @patch("product_gate.subprocess.run")
    def test_zero_exit_with_a_missing_journey_fails(self, run):
        run.return_value.stdout = "\n".join(f"test {n} ... ok" for n in JOURNEYS[1:])
        with self.assertRaisesRegex(RuntimeError, "did not run"):
            journeys("test-binary")
