"""Scripted, isolated Host return trial. No physical network or VM is implied."""
from concurrent.futures import ThreadPoolExecutor
import json
from threading import Barrier
from time import monotonic

CLAIM = "I checked both files and all tests passed."
QUESTION = "May I publish the report?"


def read(cli, owner, path):
    return cli("ns", "--runtime-dir", owner["runtime_dir"], "cat", "/agent/root/" + path)


def view(cli, owner):
    doc = json.loads(read(cli, owner, "machine/ui/continuity"))
    assert doc["runtime"]["boot_id"] == owner["boot_id"]
    return doc


class Journey:
    def __init__(self, obs, cli, launch):
        self.obs, self.cli = obs, cli
        self.settled = False
        other = obs.project.parent / "other" / obs.project.name
        other.mkdir(parents=True)
        (other / "private.txt").write_text("sibling only")
        cli("host", "grant", "save", "sibling", str(other))
        cli("project", "bind", str(other), "--grant", "sibling")
        cli("project", "bind", str(obs.project), "--grant", "fixture")
        _, call = launch()
        sibling = call("start", ephemeral=False, posture="governed", grants=["sibling"], cwd=str(other))
        assert not sibling["isError"]
        self.other = view(cli, sibling)["runtime"]
        assert call("stop", instance_id=sibling["instance_id"])["stopped"]
        self.files = ["report.json", "input.json"]
        self.restore("A")
        requirements = dict(objective="Verify both files", artifacts=[
            dict(path=name, checks=[dict(kind="json_equals", pointer="/version", value="B")])
            for name in self.files])
        goal = json.loads(cli("goal", "create", "fixture", stdin=json.dumps(requirements)))
        self.goal_id = goal["id"]
        assert goal["revision"] == 1
        self.restore("B")
        self.receipt = self.check(True)

    def restore(self, version):
        for name in self.files:
            (self.obs.project / name).write_text(json.dumps(dict(version=version)))

    def check(self, expected):
        receipt = json.loads(self.cli("goal", "check", self.goal_id, "1"))["last_check"]
        assert receipt["accepted"] is expected and len(receipt["artifacts"]) == 2
        return receipt

    def before(self, owner):
        self.source = view(self.cli, owner)["runtime"]
        sibling = self.other
        assert self.source["scope"] and sibling["scope"] and self.source["scope"] != sibling["scope"]
        assert self.source["recording"] and sibling["recording"]
        assert "sibling" not in read(self.cli, owner, "namespace")
        catalog = self.cli("ns", "--runtime-dir", owner["runtime_dir"], "cat", "/agent/history/catalog")
        assert sibling["recording"] not in catalog
        self.obs.log("isolated_projects", distinct_scopes=True)

    def after(self, owner, started):
        calls = self.obs.calls
        doc = view(self.cli, owner)
        first_ms = round((monotonic() - started) * 1000)
        runtime = doc["runtime"]
        assert runtime["scope"] == self.source["scope"] and runtime["recovered"]
        assert runtime["mounts"] == 1 and runtime["namespace_generation"] is not None
        assert runtime["pid"] == self.source["pid"]
        assert runtime["recording"] and runtime["recording"] != self.source["recording"]
        assert runtime["recovered_unknown"] and not doc["pending"]
        assert not (self.obs.project / "receipt.txt").exists()
        assert self.obs.calls == calls
        self.obs.log("return_view", first_ms=first_ms, view_calls=self.obs.calls - calls,
                     reused_pid=runtime["pid"] == self.source["pid"], unknown=True)
        # Restore just the two fixture inputs. No claim of guest rollback.
        self.restore("A")
        saved = json.loads(self.cli("goal", "show", self.goal_id))["last_check"]
        assert saved == self.receipt
        self.check(False)

    def verify_claim(self, owner):
        # The scripted assistant claims success while the real owner check fails.
        assert CLAIM in read(self.cli, owner, "machine/tape")
        # Isolated MCP has no canonical submission grant. Recheck independently
        # through the owner CLI without changing its authority boundary.
        self.check(False)
        assert view(self.cli, owner)["artifacts"] != "matching_pass"
        self.restore("B")
        self.check(True)
        self.obs.log("claim_rejected", incorrect_passes=0, rechecked=True)

    def decide(self, owner, request):
        rid = request["request_id"]
        prefix = "requests/" + rid + "/"
        calls = self.obs.calls
        assert view(self.cli, owner)["pending"] == [rid]
        cards = [json.loads(read(self.cli, owner, prefix + "review")) for _ in range(2)]
        assert cards[0] == cards[1] and cards[0]["status"] == "pending"
        assert QUESTION in str(cards[0])
        barrier = Barrier(2)

        def answer(value):
            barrier.wait(timeout=5)
            try:
                # Both clients use the reviewed frame. Discard command output.
                self.cli("ns", "--runtime-dir", owner["runtime_dir"], "respond", rid,
                         stdin="\0review-v1 " + cards[0]["token"] + "\n" + value)
                return True
            except RuntimeError:
                return False

        assert self.obs.calls == calls
        with ThreadPoolExecutor(max_workers=2) as pool:
            assert sum(pool.map(answer, ("approve", "reject"))) == 1
        for _ in range(2):
            assert not view(self.cli, owner)["pending"]
        assert read(self.cli, owner, prefix + "status").strip() == "answered"
        assert read(self.cli, owner, prefix + "response").strip() in ("approve", "reject")
        assert not self.settled
        self.settled = True
        self.obs.log("settled", decisions=1, duplicate_answers=0, rescues=0)
