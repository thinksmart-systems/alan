import fs from "node:fs";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { run, write, rm } from "./common.mjs";
import * as slices from "./delivery_slices.mjs";
import * as cases from "./delivery_cases.mjs";
import { TASKS } from "./engineering.mjs";
import { grade } from "./engineering_grade.mjs";
export function check(id, text) {
  if (Object.hasOwn(cases.CASES, id)) return [cases.grade(id, text), "external"];
  if (Object.hasOwn(TASKS, id)) {
    const checks = grade(id, text);
    return [checks.every((c) => c.ok), JSON.stringify(checks.map((c) => c.code))];
  }
  const rustc = fs.realpathSync(run("rustup", ["which", "rustc"]).trim()),
    clang = run("xcrun", ["--find", "clang"]).trim();
  const sdk = run("xcrun", ["--sdk", "macosx", "--show-sdk-path"]).trim();
  const dir = fs.realpathSync(fs.mkdtempSync("/tmp/eval-")),
    binary = dir + "/h";
  try {
    write(dir + "/lib.rs", slices.body(id, true));
    write(dir + "/change.rs", text);
    const common = `(version 1)(deny default)(allow sysctl-read file-read-metadata file-map-executable)
      (allow file-read* (literal "/") (subpath "/usr") (subpath "/System") (subpath "/Library/Developer") (subpath "/Applications/Xcode.app") (subpath ${JSON.stringify(path.dirname(path.dirname(rustc)))}))
      (allow file-read* (literal "/dev/urandom") (literal "/dev/random"))(allow file-write* file-read* (literal "/dev/null"))
      (allow file-read* file-write* (subpath "${dir}"))`;
    for (const build of [true, false]) {
      const policy =
        common +
        (build
          ? "(allow process-fork process-exec mach-lookup)"
          : `(allow process-exec (literal "${binary}"))`);
      const cmd = build
        ? [rustc, "-Clinker=" + clang, "--edition=2024", "--test", "lib.rs", "-o", "h"]
        : [binary, "--test-threads=1"];
      const r = spawnSync("/usr/bin/sandbox-exec", ["-p", policy, ...cmd], {
        cwd: dir,
        env: { SDKROOT: sdk, HOME: dir, TMPDIR: dir, PATH: "/usr/bin:/bin", RUST_BACKTRACE: "0" },
        timeout: 600000,
        encoding: "utf8",
      });
      if (r.error) return [false, r.error.code];
      if (
        r.status !== 0 ||
        (!build && !["contracts", "visible"].every((n) => r.stdout.includes("unit::" + n + " ... ok")))
      )
        return [
          false,
          String(r.status) + (build ? "build " : "test ") + (r.stderr + r.stdout).trim().slice(-590),
        ];
    }
    return [true, "ok"];
  } finally {
    rm(dir);
  }
}
