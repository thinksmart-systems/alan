// Observe the native update view through a bad-checksum archive. No install can succeed.
import http from "node:http";
import fs from "node:fs";
import assert from "node:assert/strict";
import { mkdir, sha, scoped, write, read, listen, exec, sleep, until } from "./common.mjs";
export function transfer(cli, tests, home, known) {
  return scoped(async (defer) => {
    const target = { arm64: "aarch64", x64: "x86_64" }[process.arch] + "-apple-darwin";
    const asset = `alan-9.9.9-${target}.tar.gz`,
      release = "https://github.com/thinksmart-systems/alan/releases/tag/v9.9.9";
    mkdir(home);
    const install = home + "/bin";
    mkdir(install);
    const original = "unchanged",
      receipt = "alan|" + sha(original) + "\n",
      wrapper = home + "/fixture-cli";
    write(install + "/alan", original);
    write(install + "/.alan-cli-manifest", receipt);
    write(
      wrapper,
      '#!/bin/sh\nset -eu\nexec "$FIXTURE_BINARY" "$@" --no-app --manifest-url "$FIXTURE_URL" --install-dir "$HOME/bin"\n',
    );
    fs.chmodSync(wrapper, 0o700);
    const barriers = [],
      mode = known ? "known" : "unknown";
    const server = http.createServer(async (req, res) => {
      if (req.url === "/latest.json") {
        const record = {
          asset,
          url: base + "/" + asset,
          sha256: "f".repeat(64),
          size: known ? 8192 : 0,
          signed: true,
          notarized: true,
        };
        res.end(
          JSON.stringify({
            schema_version: 1,
            product: "alan",
            version: "9.9.9",
            tag: "v9.9.9",
            published_at: "2026-11-20T00:00:00Z",
            release_url: release,
            notes_url: release,
            installer_url: "https://alanworks.app/install.sh",
            targets: { [target]: record },
          }),
        );
        return;
      }
      if (req.url !== "/" + asset) return res.writeHead(404).end();
      if (known) res.setHeader("Content-Length", "8192");
      // Start the CLI redraw interval before sending the first body chunk.
      // Node otherwise batches these headers with that chunk, so its progress
      // can be coalesced with the initial zero-byte update.
      res.flushHeaders();
      let sent = 0;
      try {
        for (const kb of [2, 5, 8]) {
          await sleep(0.18);
          res.write("x".repeat((kb - sent) * 1024));
          sent = kb;
          if (kb !== 8) {
            await until(() => fs.existsSync(home + "/ack-" + kb), 15, 0.025);
            barriers.push(kb);
          }
        }
        res.end();
      } catch (error) {
        console.error(`Transfer (${mode}) stalled after ${sent} KiB:`, error.message);
        res.destroy();
      }
    });
    const base = "http://127.0.0.1:" + (await listen(defer, server));
    await exec(tests, ["--ignored", "--exact", "desktop::product_gate::observe_update_transfer"], {
      cwd: home,
      timeout: 60000,
      env: {
        HOME: home,
        PATH: process.env.PATH,
        TMPDIR: home,
        ALAN_TRANSFER_MODE: mode,
        ALAN_TRANSFER_FIXTURE: home,
        ALAN_BIN: wrapper,
        FIXTURE_BINARY: cli,
        FIXTURE_URL: base + "/latest.json",
      },
    });
    assert.deepEqual(barriers, [2, 5]);
    assert(fs.statSync(home + "/complete").isFile());
    assert.equal(read(install + "/alan"), original);
    assert.equal(read(install + "/.alan-cli-manifest"), receipt);
    return { length: mode, displayed_kib: barriers, integrity_failure_preserved: true };
  });
}
