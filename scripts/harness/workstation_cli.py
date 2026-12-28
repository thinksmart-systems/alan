"""Offline CLI trial. All paths and the randomly named Workstation are disposable.

Construct the two interrupted layouts at the filesystem boundary. The child-exit
tests exercise the actual rename sites separately. No guest or model is needed.
"""
import argparse
import json
from pathlib import Path
import subprocess
import tempfile
import uuid


def run(binary):
    if not __debug__:
        raise RuntimeError("requires assertions")
    name = "eval-" + uuid.uuid4().hex
    with tempfile.TemporaryDirectory() as home:
        base = Path(home).resolve()
        env = dict(HOME=home, XDG_DATA_HOME=home + "/xdg", TMPDIR=home,
                   PATH="/usr/bin:/bin", ALAN_NO_UPDATE_CHECK="1")

        def cli(*args):
            result = subprocess.run([binary, "workstation", *args, "--name", name, "--json"],
                                    cwd=home, env=env, capture_output=True, text=True, timeout=45)
            if result.returncode:
                raise RuntimeError(f"{args[0]} failed {result.stderr[:400]}")
            return json.loads(result.stdout)

        status = cli("status")
        disk = Path(status["disk_dir"]).resolve()
        assert base in disk.parents and not disk.exists() and not status["provisioned"]
        assert disk.name == "disk" and disk.parent.name == name
        outside = base / "project"
        outside.write_text("untouched")
        root = disk.parent
        journal = root / "disk-switch-v1.json"
        staging = root / "staging"
        paths = [disk / "data" / site / "marker" for site in ("personal", "cache", "rootfs")]
        image = disk / "image/private.img"

        def mark(label):
            for path in paths:
                path.write_bytes(label)
            with image.open("r+b") as stream:
                stream.write(label)

        def verify(label):
            for path in paths:
                assert path.read_bytes() == label
            with image.open("rb") as stream:
                assert stream.read(1) == label
            assert outside.read_text() == "untouched"

        cli("reset", "--disk-size-gib", "1")
        mark(b"A")
        snapshot = cli("snapshot", "baseline")
        mark(b"B")
        cli("rollback", "baseline")
        verify(b"A")
        for applied in (False, True):
            mark(b"B")
            tx = str(uuid.uuid4())
            old = staging / ("old-" + tx)
            new = staging / ("next-" + tx)
            # Simulate a prepared empty reset disk with a distinct inode.
            for directory in disk.rglob("*"):
                if directory.is_dir():
                    (new / directory.relative_to(disk)).mkdir(parents=True, exist_ok=True)
            with (new / "image/private.img").open("wb") as stream:
                stream.truncate(image.stat().st_size)
            journal.write_text(json.dumps(dict(id=tx, old=disk.stat().st_ino, new=new.stat().st_ino,
                                               snapshot=None, purge=False, reconciled=False)))
            disk.rename(old)
            if applied:
                new.rename(disk)
                mark(b"C")
            notice = cli("status")["disk_notice"]
            assert ("applied" if applied else "interrupted") in notice
            assert journal.exists() and old.exists() and disk.exists() == applied
            for index in range(2):
                cli("snapshot", f"restart-{int(applied)}-{index}")
                verify(b"C" if applied else b"B")
                assert not journal.exists() and not old.exists() and not new.exists()
                assert not cli("status").get("disk_notice")
        kept = cli("reset", "--disk-size-gib", "1")
        assert len(kept["snapshots"]) == 5 and all(not p.exists() for p in paths)
        cli("rollback", "baseline")
        verify(b"A")
        purged = cli("reset", "--disk-size-gib", "1", "--purge-snapshots")
        assert not purged["snapshots"] and not cli("status")["snapshots"]
        assert outside.read_text() == "untouched"
        return dict(backend=status["backend"], available=status["backend_available"], guest_booted=False,
                    backing=snapshot["backing"], interrupted_layouts=2, restarts_each=2,
                    retained=len(kept["snapshots"]), purged=len(purged["snapshots"]))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    print(json.dumps(run(parser.parse_args().binary.resolve(strict=True))))
