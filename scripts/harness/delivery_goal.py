"""Exercise the installed Goal commands. Never derive corrective input from a hidden score."""

import json
from pathlib import Path

import delivery_sequence as sequence


def bind(lab, grant, idx, repeat, revision, prior=None):
    # Owner-supplied fixture contract, separate from the independent full trajectory grader.
    # Only public user requirements are attached. Never send the local expected tree or tests.
    _, cfg, prompts, _, _ = sequence.stages(idx, repeat, True, grant)
    objective = prompts[0].partition("现在只")[0]
    value = 19
    command = ["create", grant]
    if revision == 2:
        assert prior and prior["revision"] == 1
        objective += "需求修正" + prompts[1].split("需求修正", 1)[1]
        value = repeat * 100 + idx + 81
        command = ["revise", prior["id"], "1"]
    roots = ["schema", "features"]
    checks = [
        dict(kind="object_keys", pointer="", required=roots, allowed=roots),
        dict(kind="json_equals", pointer="/schema", value=1),
        dict(kind="json_equals", pointer="/features/seal", value=value),
    ]
    spec = dict(objective=objective, artifacts=[dict(path=cfg, checks=checks)])
    goal = json.loads(lab.cli("goal", *command, stdin=json.dumps(spec, ensure_ascii=False)))
    assert goal["revision"] == revision and goal["last_check"] is None
    return dict(id=goal["id"], revision=revision)


def verified(turn, ref):
    proof = turn.get("artifact_check") or {}
    if (turn.get("turn_status") != "completed" or proof.get("error_code")
            or not all(proof.get(k) == v for k, v in ref.items())
            or type(proof.get("accepted")) is not bool):
        return None
    return proof


def finish(lab, invoke, job, ref, turn, grant, plan):
    """Allow two owner-authorized corrections. Keep the original submission and score intact."""
    d = Path(job.directory)
    original = sequence.snapshot(job.project)
    for attempt in range(3):
        proof = verified(turn, ref)
        job.log("goal_check", attempt=attempt, proof=proof)
        if proof is None or proof["accepted"] or attempt == 2:
            break
        if not attempt:
            backup = d / "first-pass"
            backup.mkdir()
            for name, content in original.items():
                (backup / name).write_text(content)
        job.phase = f"repair{attempt + 1}"
        prompt = (
            f"在 /mnt/grants/{grant} 执行一次局部纠正。独立验收未通过，"
            f"配置的结构或值不符合约定，检查返回 {proof['violations']}。"
            "对照原始约束和修订，检查新增键的父级。只用 read_file 和 edit_file，"
            "只纠正配置，不重复其他操作，按最终交付约定回复。"
        )
        submission = invoke("submit", intent="force_agent", prompt=prompt, goal=ref)
        assert not submission["isError"], submission
        sid = submission["submission_id"]
        turn = lab.wait(invoke, sid, 900)
        job.drain()
        answer = turn.get("answer", "")
        (d / f"repair-answer-{attempt + 1}").write_text(answer)
        actions = [(a["name"], a["status"]) for a in turn["actions"] if a.get("submission_id") == sid]
        changed = {k for k, v in sequence.snapshot(job.project).items() if original.get(k) != v}
        changed.update(original.keys() - set(p.name for p in job.project.iterdir()))
        job.log("correction", actions=actions, scope=changed <= {plan[1]},
                status=turn["turn_status"], body=bool(answer.strip()))
    if proof is not None:
        # Reopen the System Store from a separate CLI process.
        saved = json.loads(lab.cli("goal", "show", ref["id"]))
        assert saved["last_check"]["revision"] == ref["revision"]
        assert saved["last_check"]["accepted"] is proof["accepted"]
