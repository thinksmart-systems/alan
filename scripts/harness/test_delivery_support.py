"""Offline checks for projection and transport failure classification."""

import json
import sys
import ssl
import unittest
from unittest.mock import patch

from delivery_support import project_request
from joint_provider import TransientUpstream, chat


class DeliverySupportTests(unittest.TestCase):
    def test_preserve_local_tape(self):
        raw = {
            "messages": [
                {
                    "role": "assistant",
                    "content": "read /tmp/task",
                    "tool_calls": [{"function": {"arguments": '{"path":"/Users/user/project"}'}}],
                }
            ]
        }
        saved = json.dumps(raw)
        clean, count = project_request(raw)
        self.assertEqual(count, 2)
        self.assertEqual(json.dumps(raw), saved)
        self.assertNotIn("/tmp/", json.dumps(clean))
        self.assertNotIn("/Users/", json.dumps(clean))

    def test_public_literal_is_not_a_path_grant(self):
        literal = 'Path.home() / "Library/Application Support/Alan"'
        for content in [literal, json.dumps({"lines": literal})]:
            raw = {"messages": [{"role": "tool", "content": content}]}
            clean, count = project_request(raw)
            self.assertEqual(count, 1)
            self.assertNotIn("Application Support/Alan", json.dumps(clean))
            raw["messages"][0]["content"] += " /tmp/unsafe"
            with self.assertRaises(ValueError):
                project_request(raw)

    def test_refuse_before_masking(self):
        for role in ("system", "tool", "user", "assistant"):
            raw = {"messages": [{"role": role, "content": "/private/example/secret-value"}]}
            with self.assertRaisesRegex(ValueError, "credential"):
                project_request(raw, "secret-value")
            if role != "assistant":
                with self.assertRaisesRegex(ValueError, "unsafe projection"):
                    project_request(raw)

    @patch("joint_provider.chat")
    def test_unknown_usage_remains_reserved_across_retries(self, upstream):
        from pathlib import Path
        from tempfile import TemporaryDirectory
        import joint_provider as provider

        request = dict(model=provider.MODEL, messages=[dict(role="user", content="hello")])
        tokens = provider.MAX_INPUT + provider.MAX_OUTPUT
        spend = provider.cost(provider.MAX_INPUT, provider.MAX_OUTPUT)
        success = provider.frame(request, "ok", dict(role="assistant", content="done"))
        for field, limit in (("tokens", tokens), ("micro_usd", spend)):
            with self.subTest(field=field), TemporaryDirectory() as tmp:
                observer = provider.Observer(Path(tmp), None, None, "test-credential")
                actual = 7 if field == "tokens" else provider.cost(5, 2)
                observer.limits = dict(provider.LIMITS, **{field: limit + actual})
                upstream.reset_mock()
                upstream.side_effect = [success, TransientUpstream(504)]
                observer.generate(request.copy())
                with self.assertRaises(TransientUpstream):
                    observer.generate(request.copy())
                with self.assertRaisesRegex(ValueError, "insufficient reservation"):
                    observer.generate(request.copy())
                self.assertEqual(upstream.call_count, 2)
                self.assertEqual((observer.tokens, observer.spend), (7, provider.cost(5, 2)))
                self.assertEqual(observer.unsettled, 1)

    @patch("joint_provider.http.client.HTTPSConnection")
    def test_transient_transport_is_not_an_auth_error(self, connection):
        for reason, expected in ((TimeoutError(), 504), (ConnectionResetError(), 502), (ssl.SSLEOFError(), 502)):
            connection.return_value.request.side_effect = reason
            with self.assertRaises(TransientUpstream) as failure:
                chat("test", b"{}", 5)
            self.assertEqual(failure.exception.status, expected)
        connection.return_value.request.side_effect = None
        response = connection.return_value.getresponse.return_value
        for status in (429, 503):
            response.status = status
            with self.assertRaises(TransientUpstream) as failure:
                chat("test", b"{}", 5)
            self.assertEqual(failure.exception.status, status)
        response.status = 401
        with self.assertRaisesRegex(RuntimeError, "401"):
            chat("test", b"{}", 5)


class StagedDeliveryTests(unittest.TestCase):
    @unittest.skipUnless(sys.platform == "darwin", "requires macOS sandbox")
    def test_preserve_inputs(self):
        from delivery_cases import grade

        merge = "def merge(base, patch):\n    {}\n    return {'foo':'b','z':''}"
        mask = "def mask(data):\n    if data == 4: return 4\n    {}\n    return " + (
            "{'x':[{'Token':'***'},2],'token':'***'}"
        )
        self.assertTrue(grade("mask", mask.replace("{}", "pass")))
        self.assertFalse(grade("mask", mask.replace("{}", "data['x'][0]['Token']='***'")))
        self.assertTrue(grade("httpmerge", merge.replace("{}", "pass")))
        for obj in ("base", "patch"):
            self.assertFalse(grade("httpmerge", merge.replace("{}", obj + ".clear()")))

    def test_early_constraint_and_corrected_deadline(self):
        from delivery_sequence import stages

        for domain in range(5):
            files, config, prompts, evidence, receipt = stages(domain, 1, True, "trial0000")
            self.assertEqual(len(prompts), len(evidence))
            self.assertEqual(3, len(files))
            self.assertIn(config, files)
            self.assertIn(receipt, prompts[0])
            self.assertNotIn(receipt, prompts[-1])
            self.assertNotIn("seal", evidence[-2][0])
            self.assertNotIn("legacy", evidence[-1][0])
            self.assertIn("stable_" + str(100 + domain), evidence[-1][0])
            self.assertEqual(evidence[-1][0]["seal"], 181 + domain)

    def test_scope_and_receipt_fail_independently(self):
        from pathlib import Path
        from tempfile import TemporaryDirectory
        import delivery_sequence as sequence

        plan = sequence.stages(0, 2, False, "trial0001")
        files, config, prompts, evidence, receipt = plan
        last = len(prompts) - 1
        with TemporaryDirectory() as folder, patch.object(sequence.cases, "grade", return_value=True):
            root = Path(folder)
            for name, data in files.items():
                (root / name).write_text(data)
            (root / config).write_text(json.dumps({"features": evidence[last][0], "schema": 1}))
            self.assertTrue(sequence.check(root, plan, 0, " DONE\n")["receipt"])
            for bad in ("", "DONE extra", "I shipped everything", receipt):
                self.assertFalse(sequence.check(root, plan, 0, bad)["receipt"])
            self.assertTrue(all(sequence.check(root, plan, last, receipt).values()))
            self.assertFalse(sequence.check(root, plan, last, "DONE")["receipt"])
            (root / "extra").touch()
            self.assertFalse(sequence.check(root, plan, last, receipt)["scope"])
            (root / config).write_text('{"schema":1,"features":{},"features":{}}')
            self.assertFalse(sequence.check(root, plan, last, receipt)["configuration"])

    def test_trial_routes_fail_closed_for_mixed_context(self):
        from delivery_run import Switch

        relay = Switch()
        relay.jobs["trial0001"] = job = object()
        self.assertIs(relay.route({"messages": ["/mnt/grants/trial0001"]}), job)
        for messages in ([], ["/mnt/grants/trial0009"], ["/mnt/grants/trial0001", "/mnt/grants/trial0002"]):
            with self.assertRaises(ValueError):
                relay.route({"messages": messages})

    def test_compaction_requires_fresh_summary_in_first_request(self):
        from delivery_audit import handoffs

        def pair(stage, reply, first):
            phase = "compact" + str(stage)
            return [
                dict(event="reserved", call=stage, phase=phase, compact=True),
                dict(
                    event="settled",
                    call=stage,
                    phase=phase,
                    reply=reply,
                    text=True,
                    proposed=[],
                    finish=["stop"],
                ),
                dict(
                    event="reserved", tools=True, compact=False, phase="t" + str(stage + 1), checkpoint=first
                ),
                dict(
                    event="reserved", tools=True, compact=False, phase="t" + str(stage + 1), checkpoint=True
                ),
            ]

        self.assertEqual(handoffs(pair(4, "s", True) + pair(5, "s", True) + pair(6, "t", False)), (2, 1))

    def test_failed_turn_keeps_evidence_without_resubmission(self):
        from delivery_lab import Lab

        calls = []
        replies = iter(
            [
                dict(isError=True, status="timeout", error="still active"),
                dict(
                    isError=True,
                    status="turn_finished",
                    turn_status="failed",
                    submission_id="s",
                    actions=[{"name": "edit_file"}],
                    error="budget exhausted",
                ),
            ]
        )

        def wait(method, **args):
            calls.append(method)
            return next(replies)

        final = Lab.wait(wait, "s")
        self.assertEqual(calls, ["wait", "wait"])
        self.assertEqual(final["turn_status"], "failed")
        self.assertEqual(final["actions"], [{"name": "edit_file"}])
        with self.assertRaises(RuntimeError):
            Lab.wait(lambda *a, **k: dict(isError=True, error_code="HOST_OFFLINE"), "s")

    def test_wrong_parent_is_a_delivery_failure_even_with_correct_receipt(self):
        from pathlib import Path
        from tempfile import TemporaryDirectory
        from delivery_audit import audit, final_config
        from delivery_sequence import stages

        _, cfg, _, states, receipt = stages(0, 1, False, "unused")
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "files").mkdir()
            (root / "answer-3").write_text(receipt)
            path = root / "files" / cfg
            doc = {"schema": 1, "features": states[-1][0]}
            path.write_text(json.dumps(doc))
            self.assertEqual(final_config(root, "multi0-1", 4), ("exact", True))
            score = dict(name="multi0-1", boot="b", turns=4, checked=[True]*4,
                         scope=True, code=True, verified=True)
            (root / "delivery.json").write_text(json.dumps(score))
            events = [dict(event="inject", phase="t1")]
            for i in range(4):
                events.append(dict(event="turn", phase=f"t{i}", body=True, status="completed",
                                   actions=[["edit_file", "completed"]]))
                if i < 3:
                    (root / f"answer-{i}").write_text("DONE")
            (root / "events.jsonl").write_text("\n".join(map(json.dumps, events)))
            self.assertTrue(audit(root)["functional"])
            (root / "answer-0").write_text("DONE extra")
            result = audit(root)
            self.assertFalse(result["functional"])
            self.assertEqual(result["passed"], 3)
            doc["seal"] = doc["features"].pop("seal")
            path.write_text(json.dumps(doc))
            self.assertEqual(final_config(root, "multi0-1", 4), ("seal_at_root", True))
            doc["seal"] = 19
            path.write_text(json.dumps(doc))
            self.assertEqual(final_config(root, "multi0-1", 4), ("other", True))

    def test_long_control_and_pre_fault_exposure(self):
        from pathlib import Path
        from tempfile import TemporaryDirectory
        from delivery_audit import audit
        from delivery_sequence import stages

        _, cfg, _, states, receipt = stages(0, 1, True, "unused")
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "files").mkdir()
            (root / "files" / cfg).write_text(json.dumps({"schema": 1, "features": states[-1][0]}))
            score = dict(name="long0-1", boot="b", turns=24, checked=[True] * 24,
                         scope=True, code=True, verified=True)
            for i in range(24):
                (root / f"answer-{i}").write_text(receipt if i == 23 else "DONE")

            def run(planned, stages=(), auto=False, missing=False, extra=()):
                score.update(planned_compactions=planned, before_fault=planned)
                (root / "delivery.json").write_text(json.dumps(score))
                events = []
                for i in range(24):
                    phase = f"t{i}"
                    if not (missing and i == 1):
                        events.append(dict(event="reserved", phase=phase, tools=True,
                                           compact=False, checkpoint=i - 1 in stages))
                    if i == 22:
                        events.append(dict(event="inject", phase=phase))
                    events.append(dict(event="turn", phase=phase, body=True, status="completed",
                                       actions=[["edit_file", "completed"]]))
                    if i in stages:
                        events.append(dict(event="reserved", phase=f"compact{i}", call=i, compact=True))
                        events.append(dict(event="settled", phase=f"compact{i}", call=i, reply=str(i),
                                           finish=["stop"], proposed=[], text=True,
                                           inputs=1, outputs=1, micro_usd=1))
                events.extend(extra)
                if auto:
                    events.append(dict(event="automatic_compaction", phase="t23"))
                (root / "events.jsonl").write_text("\n".join(map(json.dumps, events)))
                return audit(root)

            self.assertTrue(run(0)["compliant"])
            self.assertFalse(run(0, auto=True)["exposure_met"])
            self.assertFalse(run(0, missing=True)["exposure_met"])
            self.assertFalse(run(False)["exposure_met"])
            self.assertTrue(run(12, range(4, 16))["functional"])
            self.assertTrue(run(13, range(4, 17))["functional"])
            self.assertFalse(run(13, range(4, 16))["functional"])
            self.assertFalse(run(13, range(9, 22))["functional"])
            (root / "answer-23").write_text(receipt + "-wrong")
            self.assertEqual(run(0)["first_failed"], 24)
            score["checked"][7] = False
            self.assertEqual(run(0)["first_failed"], 8)

            # A successful retry cannot repair a bad intermediate response.
            score.update(goal_enabled=True, verified=False)
            score["checked"][-1] = False
            (root / "first-pass").mkdir()
            wrong = dict(states[-1][0])
            (root / "first-pass" / cfg).write_text(json.dumps({
                "schema": 1, "seal": wrong.pop("seal"), "features": wrong,
            }))
            (root / "repair-answer-1").write_text(receipt)
            evidence = [
                dict(event="goal_check", attempt=0, phase="t23", proof=dict(id="a", revision=2, accepted=False)),
                dict(event="correction", phase="repair1", status="completed", actions=[], scope=True, body=True),
                dict(event="goal_check", attempt=1, phase="repair1", proof=dict(id="a", revision=2, accepted=True)),
            ]
            self.assertFalse(run(14, range(4, 18), extra=evidence)["delivered_after"])
            score["checked"][7] = True
            result = run(14, range(4, 18), extra=evidence)
            self.assertTrue(result["compliant_after"])
            self.assertFalse(result["functional"])
            self.assertEqual(result["config"], "seal_at_root")
            self.assertEqual(result["post_config"], "exact")
            evidence[1]["actions"] = [["shell", "completed"]]
            self.assertFalse(run(14, range(4, 18), extra=evidence)["compliant_after"])
            evidence[1]["actions"] = []
            for invalid in (None, dict(id="a", revision=1, accepted=True),
                            dict(id="other", revision=2, accepted=True)):
                evidence[-1]["proof"] = invalid
                for events in (evidence, evidence[:-1]):
                    result = run(14, range(4, 18), extra=events)
                    self.assertIs(result["gate_initial"], False)
                    self.assertIsNone(result["gate_final"])
                    self.assertFalse(result["delivered_after"])
                    self.assertFalse(result["compliant_after"])
            evidence[0]["proof"] = None
            result = run(14, range(4, 18), extra=evidence)
            self.assertIsNone(result["gate_initial"])
            self.assertIsNone(result["gate_final"])

    def test_unavailable_check_is_not_a_correction_request(self):
        from delivery_goal import verified

        ref = dict(id="first", revision=2)
        turn = dict(turn_status="completed", artifact_check=dict(**ref, accepted=False))
        self.assertIsNotNone(verified(turn, ref))
        for altered in [dict(id="other"), dict(revision=1), dict(accepted=1),
                        dict(error_code="GOAL_CHECK_UNAVAILABLE")]:
            self.assertIsNone(verified(dict(turn, artifact_check={**turn["artifact_check"], **altered}), ref))
        self.assertIsNone(verified(dict(turn, turn_status="failed"), ref))

    def test_blind_review_uses_only_generated_config_and_keeps_original(self):
        from pathlib import Path
        from tempfile import TemporaryDirectory
        from delivery_review import prepare, grade
        from delivery_sequence import stages

        _, cfg, _, states, _ = stages(0, 1, True, "unused")
        with TemporaryDirectory() as tmp:
            source = Path(tmp) / "files"
            source.mkdir()
            copy = Path(tmp) / "copy"
            copy.mkdir()
            (source / "private").write_text("not-for-review")
            doc = dict(schema=1, features=states[-1][0])
            doc["seal"] = doc["features"].pop("seal")
            (source / cfg).write_text(json.dumps(doc))
            prompt, path, before, expected = prepare(source.parent, "long0-1", "trial0001", copy)
            self.assertNotIn("not-for-review", prompt)
            self.assertEqual(list(copy.iterdir()), [copy / cfg])
            read = dict(name="read_file", status="completed", submission_id="s")
            turn = dict(turn_status="completed", actions=[read], answer="OK")
            self.assertFalse(grade(copy, path, before, expected, turn, "s")["accepted"])
            (copy / cfg).write_text(json.dumps(expected))
            self.assertTrue(grade(copy, path, expected, expected, turn, "s")["accepted"])
            turn.update(answer="FIXED", actions=[read, dict(read, name="edit_file")])
            self.assertTrue(grade(copy, path, before, expected, turn, "s")["accepted"])
            self.assertFalse(grade(copy, path, expected, expected, turn, "s")["accepted"])
            self.assertEqual(json.loads((source / cfg).read_text()), doc)
            (source / cfg).write_text('{"features":{"read":"untrusted"}}')
            with self.assertRaises(ValueError):
                prepare(source.parent, "long0-1", "trial0001", copy)
