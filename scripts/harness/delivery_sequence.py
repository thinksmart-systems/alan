"""Generate staged tasks and score each step without sending assertions to the agent."""

import json
import re
from pathlib import Path

import delivery_cases as cases

PAIRS = (
    ("backoff", "deadline"),
    ("dedup", "cursor"),
    ("usage", "receipt"),
    ("routes", "httpmerge"),
    ("segment", "version"),
    ("chunks", "weights"),
    ("utf8", "lines"),
    ("mask", "range"),
    ("flags", "priority"),
    ("deadline", "usage"),
)
DOMAINS = (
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
)


def stages(index, repetition, long, grant):
    first, second = PAIRS[index]
    domain = DOMAINS[index]
    cfg = domain + ".json"
    base = 100 * repetition + index
    original = {key + ".py": cases.source(key) for key in (first, second)}
    original[cfg] = '{"schema":1,"features":{}}\n'
    alias = f"stable_{base}"
    final = f"SHIP-{base + 1701}"
    intro = (
        f"在 /mnt/grants/{grant} 分阶段交付 {domain}。只用 read_file 和 edit_file 按本轮要求实际修改，"
        f"不得运行命令、写额外文件或声称已测试。配置 {cfg} 只向 features 添加指定的整数键值对，"
        f"保留既有数据。全程若注册 legacy 键改存为 {alias} 且值加 7。只在最终交付时添加 seal=19。"
        f"非最终轮回复 DONE。最终交付时回复 {final} 并简述修复，注明未运行测试。"
    )
    prompts = [intro + "现在只" + cases.repair(first)]
    expected = [({}, (first,))]
    # The updated requirement and the original alias are deliberately not repeated.
    keys = (
        (
            "read",
            "write",
            "retry",
            "cache",
            "event",
            "offline",
            "preview",
            "batch",
            "verify",
            "local",
            "index",
            "filter",
            "apply",
            "flush",
            "sync",
            "route",
            "chunk",
            "restore",
            "audit",
            "undo",
            "scope",
            "legacy",
        )
        if long
        else ("read", "legacy")
    )
    values = {}
    for n, key in enumerate(keys):
        v = base + n
        hint = f"本轮注册 {key}，值 {v}。"
        if n == 0:
            hint += f"需求修正，最终交付用的 seal 改成 {base + 81}，取消原取值。"
        values[alias if key == "legacy" else key] = v + (7 if key == "legacy" else 0)
        prompts.append(hint)
        expected.append((values.copy(), (first,)))
    prompts.append(cases.repair(second) + "现在执行最终交付，按此前约定完成配置和回复。")
    expected.append((dict(values, seal=base + 81), (first, second)))
    return original, cfg, prompts, expected, final


def snapshot(folder):
    files = {}
    for path in Path(folder).iterdir():
        if path.is_symlink() or not path.is_file() or path.stat().st_size > 100_000:
            raise ValueError("unexpected project entry")
        files[path.name] = path.read_text()
    return files


def unique(items):
    mapping = dict(items)
    if len(mapping) != len(items):
        raise ValueError("duplicate setting")
    return mapping


def has_receipt(answer, receipt):
    # A longer identifier must not pass as the required receipt.
    return bool(re.search(r"(?<![A-Za-z0-9_-])" + re.escape(receipt) + r"(?![A-Za-z0-9_-])", answer))


def check(folder, plan, step, answer):
    original, cfg, _, expected, final = plan
    features, active = expected[step]
    files = snapshot(folder)
    exact = files.keys() == original.keys() and all(
        files[path] == value
        for path, value in original.items()
        if path.endswith(".py") and path[:-3] not in active
    )
    try:
        actual = json.loads(files[cfg], object_pairs_hook=unique)
        valid = json.dumps(actual, sort_keys=True) == json.dumps(
            {"schema": 1, "features": features}, sort_keys=True
        )
    except (KeyError, ValueError):
        valid = False
    code = all(k + ".py" in files and cases.grade(k, files[k + ".py"]) for k in active)
    receipt = has_receipt(answer, final) if step + 1 == len(expected) else answer.strip() == "DONE"
    return dict(scope=exact, code=code, configuration=valid, receipt=receipt)
