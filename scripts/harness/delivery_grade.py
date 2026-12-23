import subprocess
import tempfile
from pathlib import Path

import delivery_slices as slices
import engineering
from engineering_grade import grade

rustc = Path(subprocess.check_output(["rustup", "which", "rustc"], text=True).strip()).resolve()
clang = subprocess.check_output(["xcrun", "--find", "clang"], text=True).strip()
sdk = subprocess.check_output(["xcrun", "--sdk", "macosx", "--show-sdk-path"], text=True).strip()


def check(case, text):
    import delivery_cases as dc

    if case in dc.CASES:
        return dc.grade(case, text), "external"
    if case in engineering.TASKS:
        checks = grade(case, text)
        return all(x["ok"] for x in checks), str([x["code"] for x in checks])
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="eval-") as tmp:
        d = Path(tmp).resolve()
        (d / "lib.rs").write_text(slices.body(case, True))
        (d / "change.rs").write_text(text)
        common = f"""(version 1)(deny default)(allow sysctl-read file-read-metadata file-map-executable)
        (allow file-read* (literal "/") (subpath "/usr") (subpath "/System") (subpath "/Library/Developer") (subpath "/Applications/Xcode.app") (subpath "/bin") (subpath "{rustc.parent.parent}"))
        (allow file-read* (literal "/dev/urandom") (literal "/dev/random"))(allow file-write* file-read* (literal "/dev/null"))
        (allow file-read* file-write* (subpath "{d}"))"""
        for build in (True, False):
            binary = d / "h"
            policy = common + (
                "(allow process-fork process-exec mach-lookup)"
                if build
                else f'(allow process-exec (literal "{binary}"))'
            )
            cmd = (
                [rustc, "-Clinker=" + clang, "--edition=2024", "--test", "lib.rs", "-o", "h"]
                if build
                else [binary, "--test-threads=1"]
            )
            try:
                r = subprocess.run(
                    ["/usr/bin/sandbox-exec", "-p", policy, *cmd],
                    cwd=d,
                    env=dict(
                        SDKROOT=sdk, HOME=str(d), TMPDIR=str(d), PATH="/usr/bin:/bin", RUST_BACKTRACE="0"
                    ),
                    timeout=600,
                    capture_output=True,
                    text=True,
                    errors="replace",
                )
            except subprocess.TimeoutExpired:
                return False, "timeout"
            if r.returncode != 0 or (
                not build
                and not ("unit::contracts ... ok" in r.stdout and "unit::visible ... ok" in r.stdout)
            ):
                return False, str(r.returncode) + ("build " if build else "test ") + (
                    r.stderr + r.stdout
                ).strip()[-590:]
        return True, "ok"
