"""Offline checks for projection and transport failure classification."""

import json
import sys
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
        for reason, expected in ((TimeoutError(), 504), (ConnectionResetError(), 502)):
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
