import assert from "node:assert/strict";
import { mkdir, write } from "./common.mjs";
import { stages, snapshot } from "./delivery_sequence.mjs";
export function bind(lab, grant, idx, repeat, revision, prior) {
  const [, cfg, prompts] = stages(idx, repeat, true, grant);
  let objective = prompts[0].split("现在只")[0],
    value = 19,
    command = ["create", grant];
  if (revision === 2) {
    assert.equal(prior.revision, 1);
    objective += "需求修正" + prompts[1].split("需求修正")[1];
    value = repeat * 100 + idx + 81;
    command = ["revise", prior.id, "1"];
  }
  const roots = ["schema", "features"],
    checks = [
      { kind: "object_keys", pointer: "", required: roots, allowed: roots },
      { kind: "json_equals", pointer: "/schema", value: 1 },
      { kind: "json_equals", pointer: "/features/seal", value },
    ];
  const input = JSON.stringify({ objective, artifacts: [{ path: cfg, checks }] });
  const goal = JSON.parse(lab.cli("goal", ...command, { input }));
  assert(goal.revision === revision && goal.last_check === null);
  return { id: goal.id, revision };
}
export function verified(turn, ref) {
  const p = turn.artifact_check ?? {};
  return turn.turn_status === "completed" &&
    !p.error_code &&
    Object.entries(ref).every(([k, v]) => p[k] === v) &&
    typeof p.accepted === "boolean"
    ? p
    : null;
}
export async function finish(lab, invoke, job, ref, turn, grant, plan) {
  const d = job.directory,
    original = snapshot(job.project);
  let proof;
  for (let attempt = 0; attempt < 3; attempt++) {
    proof = verified(turn, ref);
    job.log("goal_check", { attempt, proof });
    if (!proof || proof.accepted || attempt === 2) break;
    if (!attempt) {
      mkdir(d + "/first-pass");
      for (const [k, v] of Object.entries(original)) write(d + "/first-pass/" + k, v);
    }
    job.phase = "repair" + (attempt + 1);
    const prompt = `在 /mnt/grants/${grant} 执行一次局部纠正。独立验收未通过，配置的结构或值不符合约定，检查返回 ${JSON.stringify(proof.violations)}。对照原始约束和修订，检查新增键的父级。只用 read_file 和 edit_file，只纠正配置，不重复其他操作，按最终交付约定回复。`;
    const s = await invoke("submit", { intent: "force_agent", prompt, goal: ref });
    assert(!s.isError);
    turn = await lab.wait(invoke, s.submission_id, 900);
    await job.drain();
    const answer = turn.answer ?? "";
    write(d + "/repair-answer-" + (attempt + 1), answer);
    const actions = turn.actions
      .filter((a) => a.submission_id === s.submission_id)
      .map((a) => [a.name, a.status]);
    const after = snapshot(job.project),
      scope = Object.keys({ ...original, ...after }).every((k) => k === plan[1] || original[k] === after[k]);
    job.log("correction", { actions, scope, status: turn.turn_status, body: !!answer.trim() });
  }
  if (proof) {
    const { last_check } = JSON.parse(lab.cli("goal", "show", ref.id));
    assert(last_check.revision === ref.revision && last_check.accepted === proof.accepted);
  }
}
