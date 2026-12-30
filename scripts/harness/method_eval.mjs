// Generate a task *after* freezing the binary. Give the author only "prompt".
// Grade a returned program in fresh processes, with no model or source checkout.
// node scripts/harness/method_eval.mjs BINARY [TICKET] < answer.json
import { createHash, randomBytes } from "node:crypto";
import { readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { isDeepStrictEqual } from "node:util";

const [, , binary, ticket] = process.argv;
const sha = createHash("sha256").update(readFileSync(binary)).digest("hex");
const [expected, seed] = ticket?.split(":") ?? [sha, randomBytes(16).toString("hex")];
if (sha !== expected || !/^[0-9a-f]{32}$/.test(seed)) throw Error("Wrong build or ticket");
let seq = 0;
const draw = (n) => createHash("sha256").update(seed + "/" + seq++).digest().readUInt32BE() % n;
const names = ["signal", "rate", "port", "channel", "phase", "score", "team", "level", "class"];
const pick = () => names.splice(draw(names.length), 1)[0];
const [x, y, z] = [pick(), pick(), pick()];
const limit = 1 + draw(7);
const flag = Boolean(draw(2));
const grouped = Boolean(draw(2));
const higher = Boolean(draw(2));
const match = (row) => (row[x] > limit) === higher && row[y] === flag;
const run = (request) => {
  const r = spawnSync(binary, ["--methods", "--json"], {
    input: JSON.stringify(request), encoding: "utf8", timeout: 15000, maxBuffer: 65536,
  });
  if (![0, 1].includes(r.status)) throw Error("Runner failed");
  const response = JSON.parse(r.stdout);
  if (response.error_code) throw Error(JSON.stringify(response));
  return response;
};

const prompt = [
  "Return one portable method program as JSON. Do not use external tools.",
  JSON.stringify(run({ op: "discover" })),
  "Rows have fields " + x + " (integer), " + y + " (boolean), " + z + " (text).",
  "Define a named predicate: " + x + (higher ? " greater than " : " at most ") + limit + " and " + y + " is " + flag + ".",
  "Save a boundary example of that predicate with " + x + " equal to " + limit + " and " + y + " equal to " + flag + ".",
  "A second method must call the predicate to select records, preserving order.",
  "Set run to a third method that calls the second, then " + (grouped ?
    "groups by " + z + " and returns [{label: group key, size: count}] sorted by key." :
    "sorts stably by " + x + " ascending and returns the corresponding " + z + " values including repeats."),
].join("\n");

if (!ticket) {
  console.log(JSON.stringify({ ticket: sha + ":" + seed, prompt }));
} else {
  const program = JSON.parse(readFileSync(0, "utf8"));
  const { catalog } = run({ op: "inspect", program });
  const paths = catalog[program.run].calls.flatMap((b) =>
    catalog[b].calls.map((a) => [a,b]));
  const chain = paths.find(([a,b]) => catalog[a].output === "bool" &&
      catalog[b].input === "list" && program.examples?.some((e) =>
        e.run === a && e.input[x] === limit && e.input[y] === flag && e.want === match(e.input)));
  if (!chain) throw Error("Missing callable chain or boundary example");
  const evaluate = (name,input) => run({op:"evaluate",program:{...program,run:name},input}).result;
  const witness = (v, f, i) => ({[x]:v,[y]:f,[z]:"abcd"[i]});
  const fixed = [limit-1,limit,limit+1].flatMap((n) => [witness(n,true,0),witness(n,false,1)]);
  for (const row of fixed) {
    if (evaluate(chain[0],row) !== match(row)) throw Error("Predicate mismatch");
  }
  for (let i=0; i<26; i++) {
    const rows = i===0 ? [] : i===1 ? fixed : Array.from({length:12+draw(18)}, () =>
      witness(draw(10),Boolean(draw(2)),draw(4)));
    const selected = rows.filter(match);
    if (!isDeepStrictEqual(evaluate(chain[1],rows),selected)) throw Error("Selection mismatch");
    const answer = grouped ? [...new Set(selected.map((r)=>r[z]))].sort().map((label)=>
      ({label,size:selected.filter((r)=>r[z]===label).length})) :
      selected.toSorted((a,b)=>a[x]-b[x]).map((r)=>r[z]);
    if (!isDeepStrictEqual(evaluate(program.run,rows),answer)) throw Error("Output mismatch");
  }
  console.log(JSON.stringify({sha,seed,grouped,predicate:6,selection:26,composition:26}));
}
