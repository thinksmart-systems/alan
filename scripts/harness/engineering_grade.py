"""Grade model patches outside the agent. Never execute untrusted edits on the host."""

import argparse
import hashlib
import json
import subprocess
import sys
import tempfile
from pathlib import Path

from engineering import TASKS, git, source

RPC = """
from unittest.mock import Mock
from alan_rpc_client import AlanRpcClient
c=AlanRpcClient()
c._request_with_seq=Mock(return_value=(7,dict(data=dict(submission_id='s'))))
for opts in ({},{'reasoning_effort':'low'},{'reasoning_effort':'high'}):
    c.submit('hello','follow_up','agent','T',{'type':'object'},timeout=4,**opts)
    args,kw=c._request_with_seq.call_args
    assert args==('submit',) and kw.get('reasoning_effort')==opts.get('reasoning_effort')
    assert kw['message']=='hello' and kw['mode']=='follow_up' and kw['intent']=='agent'
    assert kw['target']=='T' and kw['timeout']==4 and kw['response_schema']=={'type':'object'}
    assert c._min_settled_seq==7 and 's' in c._pending_submissions
"""
CHECKOUT = """
from pathlib import Path
from unittest.mock import patch
import build_artifacts as mod
root=Path.cwd()/'checkout'
root.mkdir()
child=root/'child'
child.mkdir()
alias=root.with_name('CHECKOUT')
with patch.object(mod,'git',return_value=str(root)):
    assert mod.owner_root(root)==root
    # Exercise both volume types through the shared OS identity primitive.
    import os
    stat=os.stat
    def simulated(path, *a, **kw):
        return stat(physical if path == alias or path == str(alias) else path, *a, **kw)
    with patch.object(Path,'resolve',lambda self,*a,**kw:self), patch('os.stat', simulated):
        physical=root
        assert mod.owner_root(alias)==root
        physical=child
        try: mod.owner_root(alias)
        except ValueError as e: assert 'checkout root' in str(e)
        else: raise AssertionError('accepted distinct directory')
    for other in (child,Path.cwd()):
        try: mod.owner_root(other)
        except ValueError as e: assert 'checkout root' in str(e)
        else: raise AssertionError('accepted non-root')
"""
RELEASE = """
import unittest
import hidden_release as h
tests=[n for n in dir(h.ReleaseManifestTests) if n.startswith('test_') and n not in (
 'test_generates_exact_latest_json_and_checksums_for_all_targets','test_missing_target_fails',
 'test_generates_beta_manifest_with_commit_and_rolling_tag')]
result=unittest.TextTestRunner().run(unittest.TestSuite(h.ReleaseManifestTests(n) for n in tests))
assert result.wasSuccessful() and not result.skipped and result.testsRun>=12
"""
CLI = """
import hidden_release as h
from unittest.mock import patch
m=h.manifest_mod
base=['--assets-dir','.', '--version','0.1.11','--require-host-targets']
target='aarch64-apple-darwin'
with patch.object(m,'build_release_manifest',side_effect=StopIteration) as generate:
    try: m.main(base+[target+', '+target])
    except StopIteration: pass
    else: raise AssertionError('main did not invoke the generator')
    assert set(generate.call_args.kwargs['require_host_targets'])=={target}
    generate.reset_mock()
    try: m.main(base+['unknown-target'])
    except m.ManifestError: pass
    else: raise AssertionError('unknown host target allowed')
    generate.assert_not_called()
"""


# A public check of the first edit. No hidden fixtures or expected implementation
# are available in this subprocess. Only its exit status reaches the next turn.
SMOKE = {
    "rpc": """from inspect import signature
from alan_rpc_client import AlanRpcClient
assert signature(AlanRpcClient.submit).parameters["reasoning_effort"].default is None
""",
    "checkout": """from pathlib import Path
from unittest.mock import patch
from build_artifacts import owner_root
root=Path.cwd()/'checkout'
root.mkdir()
alias=root.with_name('CHECKOUT')
if not alias.exists():
    alias.symlink_to(root)
with patch('build_artifacts.git',return_value=str(root)):
    assert owner_root(alias)==root
""",
    "release": """import runpy, inspect
fn=runpy.run_path("generate-release-manifest.py")["build_release_manifest"]
assert "require_host_targets" in inspect.signature(fn).parameters
""",
}


def grade(task, candidate, *, smoke=False):
    """macOS only. Deny network, child processes and access to the host checkout."""
    sha, path, *_ = TASKS[task]
    files = {Path(path).name: candidate}
    if task == "release" and not smoke:
        files["hidden_release.py"] = git("show", sha + ":scripts/test_release_manifest.py")
    checks = {"rpc": [RPC], "checkout": [CHECKOUT], "release": [RELEASE, CLI]}[task]
    return sandbox_checks(files, [SMOKE[task]] if smoke else checks)


def sandbox_checks(files, checks):
    with tempfile.TemporaryDirectory() as tmp:
        d = Path(tmp).resolve()
        for name, content in files.items():
            if not name or Path(name).name != name:
                raise ValueError("invalid fixture filename")
            (d / name).write_text(content)
        policy = f'''(version 1)
(deny default)

(allow sysctl-read file-read-metadata file-map-executable)
(allow file-read* file-write* (literal "/dev/null"))
(allow file-read* (subpath "/usr/lib") (subpath "/usr/share") (subpath "/System")
 (subpath "{Path(sys.base_prefix).resolve()}") (subpath "/opt/homebrew/Cellar")
 (subpath "/opt/homebrew/opt") (subpath "/opt/homebrew/Frameworks") (literal "/dev/urandom"))
(allow file-read* file-write* (subpath "{d}"))
'''
        outcomes = []
        for test in checks:
            code = (
                f"""import sys, ctypes
sys.path.insert(0,'.')
init=ctypes.CDLL('/usr/lib/libsandbox.dylib').sandbox_init
if init({policy.encode()!r},0,None)!=0:
    raise RuntimeError('sandbox unavailable')
"""
                + test
                + "\nprint('checks-complete')\n"
            )
            proc = subprocess.run(
                [str(Path(sys.executable).resolve()), "-I", "-S", "-B", "-c", code],
                cwd=d,
                env={"TMPDIR": str(d), "HOME": str(d)},
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=20,
                check=False,
            )
            outcomes.append(
                {
                    "ok": proc.returncode == 0
                    and proc.stdout.splitlines()[-1:] == ["checks-complete"],
                    "code": proc.returncode,
                    "log": proc.stderr[-850:].replace(str(d), "<fixture>"),
                }
            )
        return outcomes


def score(task, trace):
    phases = trace["phases"]
    if not phases or [step["phase"] for step in phases] != list(range(len(phases))):
        raise ValueError("empty, duplicated or out-of-order turns")
    checks = grade(task, phases[-1]["source"])
    handoffs = 0
    for step in phases:
        calls = step["calls"]
        last = max((i for i, c in enumerate(calls) if c["summary"]), default=-1)
        if (
            step["committed"]
            and step["compactions"] == 1
            and 0 <= last < len(calls) - 1
            and calls[last].get("finish") == "stop"
            and calls[last].get("checkpoint", "").strip()
            and calls[last + 1]["read"]
        ):
            handoffs += 1
    changed = [any(a["changed"] for a in step["actions"]) for step in phases]
    scope = (
        len(phases) == 4
        and not changed[0]
        and not changed[-1]
        and any(changed)
        and phases[0]["source"] == source(task)
        and phases[2]["source"] == phases[3]["source"]
    )
    calls = [call for s in phases for call in s["calls"]]
    usage = [c["usage"] or {} for c in calls]
    runtime = trace.get("runtime", {})
    catalog = runtime.get("catalog_window")
    override = runtime.get("override")
    verified_window = not runtime.get("live") or (
        isinstance(catalog, int)
        and catalog > 0
        and override in (None, 32_768)
        and runtime.get("window") == (override or catalog)
    )
    complete = all(
        s["turn_ok"]
        and not s.get("rejected")
        and s["calls"]
        and not s["calls"][-1]["summary"]
        and s["calls"][-1].get("finish") == "stop"
        for s in phases
    )
    passed = scope and verified_window and complete and all(t["ok"] for t in checks)
    return {
        "passed": passed,
        "complete": complete,
        "verified_window": verified_window,
        "calls": len(calls),
        "metered": sum(
            "prompt_tokens" in u and "completion_tokens" in u for u in usage
        ),
        "input": sum(u.get("prompt_tokens", 0) for u in usage),
        "output": sum(u.get("completion_tokens", 0) for u in usage),
        "max_prompt": max((u.get("prompt_tokens", 0) for u in usage), default=0),
        "truncated": sum(c.get("finish") == "length" for c in calls),
        "scope": scope,
        "checks": checks,
        "changes": changed,
        "handoffs": handoffs,
        "compactions": sum(s["compactions"] for s in phases),
        "long_passed": passed
        and handoffs >= 2
        and handoffs == sum(c["summary"] for c in calls)
        and handoffs == sum(s["compactions"] for s in phases),
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", nargs="?", type=Path)
    args = parser.parse_args()
    if args.directory:
        raw = (args.directory / "case.json").read_bytes()
        case = json.loads(raw)
        trace = json.loads((args.directory / "trace.json").read_text())
        if hashlib.sha256(raw).hexdigest() != trace["case_sha256"]:
            raise ValueError("changed fixture")
        if trace["runtime"].get("override") != case["window"]:
            raise ValueError("unexpected context window override")
        result = score(case["task"], trace)
        print(json.dumps(result, indent=2))
        if not result["long_passed" if case["history"] else "passed"]:
            raise SystemExit(1)
    else:
        for t in TASKS:
            for fixed in [False, True]:
                checks = grade(t, source(t, fixed))
                print(t, fixed, checks)
                if all(c["ok"] for c in checks) != fixed:
                    raise SystemExit("historical control failed")
