"""Offline Goal check on a fresh Host. No provider credential or desktop input required."""

import argparse
import json
import os
import tempfile
from contextlib import ExitStack
from pathlib import Path

from delivery_lab import Lab, Offline, frame


class ClaimSuccess(Offline):
    checked = False

    def simulate(self, data, phase, compact):
        if data.get("tools"):
            messages = str(data["messages"])
            assert "public objective" in messages
            assert "private-check" not in messages
            self.checked = True
        return frame(data, "offline", dict(role="assistant", content="Finished"))


def smoke(binary, directory):
    with ExitStack() as stack:
        lab = Lab(stack, binary, directory)
        fake = ClaimSuccess(directory, directory, None, None)
        lab.boot(fake)
        sessions = []
        for name in ("grantone", "granttwo"):
            files = directory / name
            files.mkdir()
            (files / "config.json").write_text('{"wrong":1}')
            target, call = lab.start(name, files)
            lab.owner_fixture(target, "grant")
            sessions.append(call)
        checks = [dict(kind="json_equals", pointer="/private-check", value=1)]
        spec = json.dumps(dict(
            objective="public objective", artifacts=[dict(path="config.json", checks=checks)]
        ))
        goal = json.loads(lab.cli("goal", "create", "grantone", stdin=spec))
        ref = dict(id=goal["id"], revision=goal["revision"])

        def submit(i=0):
            return sessions[i]("submit", intent="force_agent", prompt="Inspect objective", goal=ref)

        assert submit(1)["isError"]
        call = sessions[0]

        def turn():
            submission = submit()
            assert not submission["isError"]
            result = lab.wait(call, submission["submission_id"])
            assert result["turn_status"] == "completed" and fake.checked
            return result["artifact_check"]

        assert turn()["accepted"] is False
        (directory / "grantone" / "config.json").write_text('{"private-check":1}')
        assert turn()["accepted"] is True
        assert json.loads(lab.cli("goal", "show", ref["id"]))["last_check"]["accepted"]
        pending = submit()
        lab.cli("goal", "revise", ref["id"], "1", stdin=spec)
        verdict = lab.wait(call, pending["submission_id"])["artifact_check"]
        assert verdict["error_code"] == "GOAL_CHECK_UNAVAILABLE" and not verdict["accepted"]
        assert submit()["isError"]
        for session in sessions:
            assert session("stop")["stopped"]


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    args = parser.parse_args()
    if not __debug__:
        parser.error("requires assertions")
    os.umask(0o077)
    with tempfile.TemporaryDirectory() as directory:
        smoke(args.binary, Path(directory).resolve())
    print("PASS")
