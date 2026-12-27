"""HTTP barriers for the native update view. The fixture can never install an archive."""
import hashlib
import http.server
import json
import os
import platform
import subprocess
import threading
import time


def transfer(cli, tests, home, known):
    target = {"arm64": "aarch64", "x86_64": "x86_64"}[platform.machine()] + "-apple-darwin"
    asset = f"alan-9.9.9-{target}.tar.gz"
    release = "https://github.com/thinksmart-systems/alan/releases/tag/v9.9.9"
    home.mkdir()
    install = home / "bin"
    install.mkdir()
    original = b"unchanged"
    (install / "alan").write_bytes(original)
    receipt = "alan|" + hashlib.sha256(original).hexdigest() + "\n"
    (install / ".alan-cli-manifest").write_text(receipt)
    wrapper = home / "fixture-cli"
    # Only inject the destination and fixture URL. The GUI owns --json and the
    # progress channel. Do not set ALAN_UPDATE_PROGRESS from the fixture.
    wrapper.write_text(
        '#!/bin/sh\nset -eu\n'
        'exec "$FIXTURE_BINARY" "$@" --no-app --manifest-url "$FIXTURE_URL" --install-dir "$HOME/bin"\n'
    )
    wrapper.chmod(0o700)
    barriers = []

    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            if self.path == "/latest.json":
                record = dict(asset=asset, url=base + "/" + asset, sha256="f" * 64,
                              size=8192 if known else 0, signed=True, notarized=True)
                body = json.dumps(dict(
                    schema_version=1, product="alan", version="9.9.9", tag="v9.9.9",
                    published_at="2026-11-20T00:00:00Z", release_url=release, notes_url=release,
                    installer_url="https://alanworks.app/install.sh", targets={target: record},
                )).encode()
                self.send_response(200)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
                return
            if self.path != "/" + asset:
                self.send_error(404)
                return
            self.send_response(200)
            if known:
                self.send_header("Content-Length", "8192")
            self.end_headers()
            sent = 0
            for kb in (2, 5, 8):
                time.sleep(.18)  # exceed the CLI redraw interval
                self.wfile.write(b"x" * ((kb - sent) * 1024))
                self.wfile.flush()
                sent = kb
                if kb != 8:
                    deadline = time.monotonic() + 15
                    while not (home / f"ack-{kb}").exists():
                        if time.monotonic() >= deadline:
                            return
                        time.sleep(.025)
                    barriers.append(kb)

    mode = "known" if known else "unknown"
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        base = f"http://127.0.0.1:{server.server_port}"
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            subprocess.run([tests, "--ignored", "--exact", "desktop::product_gate::observe_update_transfer"],
                           cwd=home, check=True, timeout=60,
                           env=dict(HOME=str(home), PATH=os.environ["PATH"], TMPDIR=str(home),
                                    ALAN_TRANSFER_MODE=mode, ALAN_TRANSFER_FIXTURE=str(home),
                                    ALAN_BIN=str(wrapper), FIXTURE_BINARY=str(cli), FIXTURE_URL=base+"/latest.json"))
        finally:
            server.shutdown()
    assert barriers == [2, 5] and (home / "complete").is_file(), (mode, barriers)
    assert (install / "alan").read_bytes() == original
    assert (install / ".alan-cli-manifest").read_text() == receipt
    return dict(length=mode, displayed_kib=barriers, integrity_failure_preserved=True)
