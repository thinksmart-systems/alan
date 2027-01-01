// Cargo resolves the CLI and desktop independently. Check the complete
// lockfiles, including optional and non-host platform dependencies.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

for (const path of ["Cargo.lock", "apps/alan-gui/Cargo.lock"]) {
  test(`${path} resolves nshs without a second script engine`, () => {
    const lock = readFileSync(new URL("../" + path, import.meta.url), "utf8");
    const packages = Array.from(lock.matchAll(/^name = "([^"]+)"$/gm), ([, name]) => name);
    assert(packages.includes("nshs"));
    assert.deepEqual(packages.filter(name => /^(?:lib|r)?quickjs(?:[-_]|$)/i.test(name)), []);
  });
}
