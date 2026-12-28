"""Build from this checkout. Run against disposable Alan profiles without credentials."""
import json
import os
from contextlib import ExitStack
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

from delivery_lab import Lab, Offline, smoke
from joint_provider import frame
from product_eval import evaluate
from product_transfer import transfer

ROOT = Path(__file__).resolve().parents[2]
GUI = ROOT / "apps/alan-gui"
REPORT = ROOT / "target/harness/product/report.json"
JOURNEYS = (
    "canvas::tests::journeys::product_journey_preserves_order_and_scope_at_every_commit",
    "desktop::launch::tests::scoped_launch_keeps_one_tile_until_tape_takes_over",
    "desktop::desktop_tests::background_work_does_not_pause_an_idle_user_queue",
    "state::tests::late_child_completion_cannot_settle_or_notify_another_boot",
    "submissions::tests::deferred_runtime_actions_do_not_require_queue_intervention",
)


def build(output, dest, cwd, *args):
    # A concurrent checkout may relink an executable at the same Cargo path.
    # Keep *both* outputs local to the disposable trial, including intermediates.
    env = dict(os.environ, CARGO_TARGET_DIR=str(output), CARGO_BUILD_BUILD_DIR=str(output),
               CARGO_INCREMENTAL="0")
    cmd = ["cargo", *args, "--locked", "--message-format=json-render-diagnostics"]
    result = subprocess.run(cmd, cwd=cwd, env=env, check=True, stdout=subprocess.PIPE, text=True)
    executables = [m["executable"] for m in map(json.loads, result.stdout.splitlines())
                   if m.get("reason") == "compiler-artifact" and m.get("executable")]
    (artifact,) = executables
    if not Path(artifact).resolve().is_relative_to(output.resolve()):
        raise RuntimeError("product binary outside isolated build directory")
    shutil.copy2(artifact, dest)
    return dest


def journeys(tests):
    result = subprocess.run([tests, "--exact", *JOURNEYS], cwd=GUI,
                            stdout=subprocess.PIPE, text=True)
    if result.returncode:
        print(result.stdout, flush=True)
        result.check_returncode()
    for name in JOURNEYS:
        if f"test {name} ... ok" not in result.stdout.splitlines():
            raise RuntimeError(f"required journey did not run: {name}")
    print(result.stdout, flush=True)
    return JOURNEYS


def launch(cli, tests, root):
    class FirstReply(Offline):
        turns = 0
        unexpected_turns = 0

        def simulate(self, data, phase, compact):
            content = '{"writes":[]}'
            if data.get("tools"):
                self.turns += 1
                if (lab.home / "resume-started").exists():
                    self.unexpected_turns += 1
                assert "launch-probe" in str(data["messages"])
                content = "reply-received"
            return frame(data, phase, dict(role="assistant", content=content))

    with ExitStack() as stack:
        lab = Lab(stack, cli, root)
        provider = FirstReply(root, root, None, None)
        lab.boot(provider, durable=True)
        subprocess.run([tests, "--ignored", "--exact",
                        "desktop::launch::tests::product_launch_through_first_reply"],
                       cwd=lab.home, timeout=80, check=True,
                       env=dict(lab.env, ALAN_LAUNCH_FIXTURE=str(lab.home), ALAN_FIXTURE_BOOT=lab.boot_id))
        assert (lab.home / "launch-confirmed").is_file(), "launch test did not complete"
        subprocess.run([tests, "--ignored", "--exact",
                        "desktop::namespace::tests::product_scoped_history"],
                       cwd=lab.home, timeout=80, check=True,
                       env=dict(lab.env, ALAN_LAUNCH_FIXTURE=str(lab.home), ALAN_FIXTURE_BOOT=lab.boot_id))
        assert (lab.home / "resume-confirmed").is_file(), "missing scoped receipt"
        provider.drain()
        assert provider.turns == 3 and not provider.unexpected_turns, "unexpected model turn"
        return dict(first_reply=True, views=1, scoped_resume=True,
                    setup_turns=provider.turns, resume_turns=provider.unexpected_turns,
                    foreground_to_summary_ms=int((lab.home / "resume-confirmed").read_text()))


def main():
    if sys.platform != "darwin" or not __debug__:
        raise SystemExit("product gate requires macOS with Python assertions enabled")
    REPORT.parent.mkdir(parents=True, exist_ok=True)
    sha = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()
    dirty = bool(subprocess.check_output(["git", "status", "--porcelain"], cwd=ROOT))
    report = dict(revision=sha, dirty=dirty, provider="loopback-scripted", passed=False, stages={})

    def run(name, check):
        print("Checking", name, flush=True)
        started = time.monotonic()
        stage = report["stages"][name] = dict(passed=False)
        REPORT.write_text(json.dumps(report, indent=2))
        result = check()
        stage.update(passed=True, seconds=round(time.monotonic() - started, 2), evidence=result)
        REPORT.write_text(json.dumps(report, indent=2))

    cache = Path.home() / ".cache"
    cache.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir=cache, prefix="alan-eval-") as tmp:
        root = Path(tmp)
        run("grader", lambda: subprocess.run(
            [sys.executable, "-B", "-m", "unittest", "test_product_eval"],
            cwd=Path(__file__).parent, check=True).returncode)
        binaries = {}

        output = root / "cargo"

        def compile_product():
            binaries["cli"] = build(output, root / "alan", ROOT, "build", "-p", "alan", "--bin", "alan")
            binaries["app"] = build(output, root / "alan-gui", GUI, "build", "--bin", "alan-gui")
            # A sibling named alan takes precedence over ALAN_BIN. Keep the test
            # executable separate so only the transfer fixture can select its shim.
            (root / "harness").mkdir()
            binaries["tests"] = build(output, root / "harness/gui-tests", GUI, "test", "--lib", "--no-run")

        run("locked-build", compile_product)
        cli, app, tests = binaries["cli"], binaries["app"], binaries["tests"]
        run("view-transitions", lambda: journeys(tests))
        run("scoped-launch", lambda: launch(cli, tests, root))
        for mode in ("known", "unknown"):
            run("transfer-" + mode, lambda mode=mode: transfer(cli, tests, root / mode, mode == "known"))
        (root / "native").mkdir()
        run("native-supervision", lambda: smoke(cli, root / "native", app))
        (root / "tasks").mkdir()
        run("behavior", lambda: evaluate(cli, root / "tasks"))
    required = {"grader", "locked-build", "view-transitions", "scoped-launch",
                "transfer-known", "transfer-unknown", "native-supervision", "behavior"}
    if not required.issubset(report["stages"]):
        raise RuntimeError(f"missing checks: {required.difference(report['stages'])}")
    scores = report["stages"]["behavior"]["evidence"]
    if not {"access", "source", "denied"}.issubset(row["kind"] for row in scores):
        raise RuntimeError("incomplete behavior coverage")
    report["passed"] = True
    REPORT.write_text(json.dumps(report, indent=2))
    print(REPORT.read_text())


if __name__ == "__main__":
    main()
