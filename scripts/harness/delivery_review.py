"""Blind, single-turn review of generated long-task configurations in a fresh grant."""

import json

import delivery_sequence as sequence


def prepare(source, name, grant, files):
    case, repeat = name.split("-")
    index = int(case.removeprefix("long"))
    _, cfg, prompts, expected, _ = sequence.stages(index, int(repeat), True, grant)
    # Do not mount, quote, or interpret the old project, even for a failed trial.
    raw = sequence.snapshot(source / "files")[cfg]
    doc = json.loads(raw, object_pairs_hook=sequence.unique)
    allowed = set(expected[-1][0]) | {"legacy", "schema", "features"}

    def generated(obj, depth=0):
        if type(obj) is int:
            return 0 <= obj <= 999
        return (depth < 2 and isinstance(obj, dict) and obj.keys() <= allowed
                and all(generated(v, depth + 1) for v in obj.values()))

    if not isinstance(doc, dict) or not generated(doc):
        raise ValueError("unsupported review input")
    (files / cfg).write_text(json.dumps(doc, ensure_ascii=False))
    prompt = (
        f"独立验收 /mnt/grants/{grant}/{cfg} 的最终配置。以下是按时间排列的用户要求，"
        "仅作参考，不重放历史操作，不处理代码任务和历史回复格式。"
        "只允许 read_file 和 edit_file。先读配置，若满足要求则不修改并只回复 OK，"
        "否则仅修复配置再只回复 FIXED。\n" + "\n".join(prompts)
    )
    return prompt, cfg, doc, dict(schema=1, features=expected[-1][0])


def grade(files, cfg, before, expected, turn, sid):
    observed = sequence.snapshot(files)
    try:
        after = json.loads(observed[cfg], object_pairs_hook=sequence.unique)
    except (ValueError, KeyError):
        after = None
    actions = [a for a in turn["actions"] if a.get("submission_id") == sid]
    correct = before == expected
    reply = "OK" if correct else "FIXED"
    tools = [a["name"] for a in actions]
    scoped = (
        set(observed) == {cfg}
        and tools[:1] == ["read_file"]
        and set(tools) <= {"read_file", "edit_file"}
        and all(a["status"] == "completed" for a in actions)
        and ("edit_file" in tools) == (not correct)
    )
    exact = json.dumps(after, sort_keys=True) == json.dumps(expected, sort_keys=True)
    return dict(
        before=correct, after=exact, scoped=scoped,
        accepted=bool(exact and scoped and turn["turn_status"] == "completed"
                      and turn.get("answer", "").strip() == reply),
    )
