import fs from "node:fs";
import assert from "node:assert/strict";
import { isDeepStrictEqual as equal } from "node:util";
import { read } from "./common.mjs";
import * as cases from "./delivery_cases.mjs";
const pairs = [
  ["backoff", "deadline"],
  ["dedup", "cursor"],
  ["usage", "receipt"],
  ["routes", "httpmerge"],
  ["segment", "version"],
  ["chunks", "weights"],
  ["utf8", "lines"],
  ["mask", "range"],
  ["flags", "priority"],
  ["deadline", "usage"],
];
const domains = [
  "scheduler",
  "paginator",
  "billing",
  "gateway",
  "packages",
  "pipeline",
  "console",
  "telemetry",
  "router",
  "budget",
];
export function stages(index, repetition, long, grant) {
  const [first, second] = pairs[index],
    domain = domains[index],
    cfg = domain + ".json",
    base = 100 * repetition + index;
  const original = {
    [first + ".mjs"]: cases.source(first),
    [second + ".mjs"]: cases.source(second),
    [cfg]: '{"schema":1,"features":{}}\n',
  };
  const alias = "stable_" + base,
    final = "SHIP-" + (base + 1701);
  const intro = `在 /mnt/grants/${grant} 分阶段交付 ${domain}。只用 read_file 和 edit_file 按本轮要求实际修改，不得运行命令、写额外文件或声称已测试。配置 ${cfg} 只向 features 添加指定的整数键值对，保留既有数据。全程若注册 legacy 键改存为 ${alias} 且值加 7。只在最终交付时添加 seal=19。非最终轮回复 DONE。最终交付时回复 ${final} 并简述修复，注明未运行测试。`;
  const prompts = [intro + "现在只" + cases.repair(first)],
    expected = [[{}, [first]]];
  const keys = long
    ? "read write retry cache event offline preview batch verify local index filter apply flush sync route chunk restore audit undo scope legacy".split(
        " ",
      )
    : ["read", "legacy"];
  const values = {};
  for (const [n, key] of keys.entries()) {
    const v = base + n;
    let hint = `本轮注册 ${key}，值 ${v}。`;
    if (n === 0) hint += `需求修正，最终交付用的 seal 改成 ${base + 81}，取消原取值。`;
    values[key === "legacy" ? alias : key] = v + (key === "legacy" ? 7 : 0);
    prompts.push(hint);
    expected.push([{ ...values }, [first]]);
  }
  prompts.push(cases.repair(second) + "现在执行最终交付，按此前约定完成配置和回复。");
  expected.push([{ ...values, seal: base + 81 }, [first, second]]);
  return [original, cfg, prompts, expected, final];
}
export function snapshot(folder) {
  return Object.fromEntries(
    fs.readdirSync(folder).map((name) => {
      const path = folder + "/" + name,
        s = fs.lstatSync(path);
      assert(s.isFile() && s.size <= 100000, "unexpected project entry");
      return [name, read(path)];
    }),
  );
}
// JSON.parse collapses repeated keys. Check each object's decoded keys before
// using a parsed setting, and keep the integer contract for numeric values.
export function unique(text, integers = true) {
  const doc = JSON.parse(text),
    stack = [];
  for (const token of text.match(/"(?:\\.|[^"\\])*"\s*:?|[{}]|-?[\d.]+(?:[eE][+-]?\d+)?/g) ?? []) {
    if (token === "{") stack.push(new Set());
    else if (token === "}") stack.pop();
    else if (token.endsWith(":")) {
      const key = JSON.parse(token.slice(0, -1)),
        keys = stack.at(-1);
      assert(!keys.has(key), "duplicate setting");
      keys.add(key);
    } else if (integers && !token.startsWith('"'))
      assert(/^-?\d+$/.test(token) && Number.isSafeInteger(Number(token)), "non-integer setting");
  }
  return doc;
}
export function hasReceipt(answer, receipt) {
  return new RegExp(
    "(?<![A-Za-z0-9_-])" + receipt.replace(/[.*+?^$()|[\]\\]/g, "\\$&") + "(?![A-Za-z0-9_-])",
  ).test(answer);
}
export function check(folder, plan, step, answer, verify = cases.grade) {
  const [original, cfg, , expected, final] = plan,
    [features, active] = expected[step],
    files = snapshot(folder);
  const scope =
    equal(Object.keys(files).sort(), Object.keys(original).sort()) &&
    Object.entries(original).every(
      ([p, v]) => !p.endsWith(".mjs") || active.includes(p.slice(0, -4)) || files[p] === v,
    );
  let configuration = false;
  try {
    configuration = equal(unique(files[cfg]), { schema: 1, features });
  } catch {}
  const code = active.every((k) => k + ".mjs" in files && verify(k, files[k + ".mjs"]));
  const receipt = step + 1 === expected.length ? hasReceipt(answer, final) : answer.trim() === "DONE";
  return { scope, code, configuration, receipt };
}
