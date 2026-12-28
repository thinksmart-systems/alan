// Recreate both interrupted disk layouts in a disposable home. With --boot,
// recover through real guest startup before any offline mutation.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { cli, read, run, save, scoped, temp, write } from "./common.mjs";

function trial(binary, boot, home) {
  const name = "eval-" + randomUUID().replaceAll("-", "");
  const env = {
    HOME: home, XDG_DATA_HOME: home + "/xdg", TMPDIR: home,
    PATH: "/usr/bin:/bin", ALAN_NO_UPDATE_CHECK: "1",
  };
  const workstation = (...args) => JSON.parse(run(
    binary, ["workstation", ...args, "--name", name, "--json"],
    { cwd: home, env, timeout: 110_000 },
  ));
  const status = workstation("status");
  if (boot) assert(status.backend_available, status.backend + " unavailable for boot trial");
  const disk = path.resolve(status.disk_dir);
  const root = path.dirname(disk);
  assert(disk.startsWith(home + "/") && disk.endsWith("/" + name + "/disk"));
  assert(!fs.existsSync(disk) && !status.provisioned);
  const outside = home + "/project";
  write(outside, "untouched");
  const journal = root + "/disk-switch-v1.json";
  const markers = ["personal", "cache", "rootfs"].map((site) => disk + "/data/" + site + "/marker");
  const image = disk + "/image/private.img";

  function mark(label) {
    for (const file of markers) write(file, label);
    const fd = fs.openSync(image, "r+");
    try {
      fs.writeSync(fd, label);
    } finally {
      fs.closeSync(fd);
    }
  }
  function verify(label) {
    for (const file of markers) assert.equal(read(file), label);
    const fd = fs.openSync(image, "r");
    try {
      const first = Buffer.alloc(1);
      assert.equal(fs.readSync(fd, first), 1);
      assert.equal(first.toString(), label);
    } finally {
      fs.closeSync(fd);
    }
    assert.equal(read(outside), "untouched");
  }

  workstation("reset", "--disk-size-gib", "1");
  mark("A");
  const snapshot = workstation("snapshot", "baseline");
  mark("B");
  workstation("rollback", "baseline");
  verify("A");
  for (const applied of [false, true]) {
    mark("B");
    const id = randomUUID();
    const old = root + "/staging/old-" + id;
    const next = root + "/staging/next-" + id;
    for (const entry of fs.readdirSync(disk, { recursive: true, withFileTypes: true })) {
      if (!entry.isDirectory()) continue;
      const rel = path.relative(disk, path.join(entry.parentPath, entry.name));
      fs.mkdirSync(path.join(next, rel), { recursive: true });
    }
    const staged = next + "/image/private.img";
    write(staged, "");
    fs.truncateSync(staged, fs.statSync(image).size);
    // File IDs are u64 in the journal. Avoid rounding APFS inode numbers.
    const inode = (p) => JSON.rawJSON(fs.statSync(p, { bigint: true }).ino.toString());
    save(journal, { id, old: inode(disk), new: inode(next), snapshot: null, purge: false, reconciled: false });
    fs.renameSync(disk, old);
    if (applied) {
      fs.renameSync(next, disk);
      mark("C");
    }
    const expected = applied ? "C" : "B";
    assert(workstation("status").disk_notice.includes(applied ? "applied" : "interrupted"));
    assert(fs.existsSync(journal) && fs.existsSync(old) && fs.existsSync(disk) === applied);
    const clean = () => assert(![journal, old, next].some((p) => fs.existsSync(p)));
    for (let index = 0; index < 2; index++) {
      if (boot) {
        try {
          const running = workstation("boot", "--runtime-dir", home + "/rt", "--disk-size-gib", "1");
          assert.equal(running.state, "running");
          assert.equal(workstation("status").state, "running");
          clean();
        } finally {
          assert.equal(workstation("stop").state, "stopped");
        }
        verify(expected);
      }
      workstation("snapshot", "restart-" + Number(applied) + "-" + index);
      verify(expected);
      clean();
      assert(!workstation("status").disk_notice);
    }
  }
  const kept = workstation("reset", "--disk-size-gib", "1");
  assert.equal(kept.snapshots.length, 5);
  assert(!markers.some((file) => fs.existsSync(file)));
  workstation("rollback", "baseline");
  verify("A");
  const purged = workstation("reset", "--disk-size-gib", "1", "--purge-snapshots");
  assert.equal(purged.snapshots.length, 0);
  assert.equal(workstation("status").snapshots.length, 0);
  assert.equal(read(outside), "untouched");
  return {
    backend: status.backend, available: status.backend_available, guest_booted: boot,
    backing: snapshot.backing, interrupted_layouts: 2, restarts_each: 2,
    retained: kept.snapshots.length, purged: purged.snapshots.length,
  };
}

if (import.meta.main) {
  const args = cli([], ["boot"], 1);
  const binary = fs.realpathSync(args._[0]);
  console.log(JSON.stringify(await scoped((defer) => trial(binary, args.boot ?? false, temp(defer, "ws-")))));
}
