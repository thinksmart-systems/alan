// Run candidate edits only under a deny-default macOS profile. No network or child processes.
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { hashFile, json, read, write, rm, token } from "./common.mjs";
import { TASKS, source } from "./engineering.mjs";
const publicChecks = {
  rpc: `let v;new m.Client((_,args)=>{v=args;return {seq:1,submission_id:"s"}}).submit("hello","follow_up","agent","T",{},4,"low");assert.equal(v.reasoning_effort,"low")`,
  checkout: `assert.equal(m.owner_root("ROOT",()=>"root",()=>({dev:3,ino:4})),"root")`,
  release: `const target="aarch64-apple-darwin";assert.throws(()=>m.build_release_manifest({version:"1.0.0",assets:{},require_host_targets:[target]}),/Missing required host bundle/)`,
};
const checks = {
  rpc: [
    `let seq=0,v;
    const c=new m.Client((name,args)=>{assert.equal(name,"submit");v=args;return {seq:++seq,submission_id:"s"+seq}});
    for(const effort of [undefined,"low","high"]){
      const args=["hello","follow_up","agent","T",{type:"object"},4];
      if(effort)args.push(effort);
      assert.equal(c.submit(...args),"s"+seq);
      const expected={message:"hello",mode:"follow_up",intent:"agent",target:"T",response_schema:{type:"object"},timeout:4};
      if(effort)expected.reasoning_effort=effort;
      assert.deepEqual(v,expected);assert.equal(c.minSettled,seq);assert(c.pending.has("s"+seq));
    }
    assert.equal(c.pending.size,3);`,
  ],
  checkout: [
    `const git=()=>"root";
    for(const [dev,ino] of [[4,1],[4,2],[5,1]]){
      const stat=p=>p==="root"?{dev:4,ino:1}:{dev,ino};
      assert.equal(m.owner_root("root",git,stat),"root");
      if(dev===4&&ino===1)assert.equal(m.owner_root("ROOT",git,stat),"root");
      else for(const p of ["ROOT","root/child","other"])assert.throws(()=>m.owner_root(p,git,stat),/checkout root/);
    }`,
  ],
  release: [
    `import {createHash} from "node:crypto";
    const version="0.1.11",targets=["aarch64-apple-darwin","x86_64-apple-darwin","x86_64-unknown-linux-gnu"];
    for(const target of targets){
      const host="alan-host-"+version+"-"+target+".tar.gz",cli=host.replace("-host",""),app="app-"+version+"-"+target+".zip";
      const asset={data:Buffer.from(target),signed:true,notarized:true};
      const sha256=createHash("sha256").update(asset.data).digest("hex"),record={asset:cli,sha256,size:asset.data.length,signed:true,notarized:true};
      const build=(assets,opts={})=>m.build_release_manifest({version,assets:{[cli]:asset,...assets},...opts});
      const result=build({});
      assert.deepEqual(result,{manifest:{version,tag:"v"+version,targets:{[target]:record}},checksums:[sha256+"  "+cli]});
      assert.throws(()=>build({},{require_host_targets:[target]}),e=>e instanceof m.ManifestError&&e.message.includes("Missing required host bundle"));
      assert.throws(()=>build({[host]:asset},{require_app_targets:[target]}),m.ManifestError);
      for(const opts of [{},{require_host_targets:[target]}]){
        const {manifest,checksums}=build({[host]:asset,[app]:asset},opts);
        assert.deepEqual(manifest.host_bundles,{[target]:{...record,asset:host}});
        assert.deepEqual(manifest.apps[target],{...record,asset:app});
        assert.deepEqual(checksums.sort(),[host,app,cli].map(n=>sha256+"  "+n).sort());
      }
      assert.deepEqual(build({}),result);
      const signed={...asset,sidecar:sha256+"  "+host,entries:["alan"]};
      const archived=build({[cli]:{...asset,entries:["alan"]},[host]:signed},{verify_archives:true});
      assert.equal(archived.manifest.host_bundles[target].sha256,sha256);
      for(const entries of [["alan-cli"],["alan","../secret"],["alan","/root"]])
        assert.throws(()=>build({[cli]:{...asset,entries:["alan"]},[host]:{...signed,entries}},{verify_archives:true}),m.ManifestError);
      assert.throws(()=>build({["nested/"+cli]:asset}),m.ManifestError);
      for(const opts of [{version:"1"},{tag:"v1.0.0"},{channel:"beta"},{channel:"nightly"},{commit:"1"}])
        assert.throws(()=>build({},opts),m.ManifestError);
      const beta={version:"0.1.11-beta.3",channel:"beta"};
      assert.equal(build({},beta).manifest.tag,"beta");
      assert.equal(build({},{...beta,tag:"v"+beta.version}).manifest.tag,"v"+beta.version);
      if(target.includes("apple")){
        const unsigned={data:asset.data};
        assert.equal(build({[host]:unsigned}).manifest.host_bundles[target].signed,false);
        assert.equal(build({[host]:{...unsigned,signed:true,notary_status:"Accepted"}}).manifest.host_bundles[target].notarized,true);
        const strict={require_apple_notarized:true};
        assert.throws(()=>build({[host]:unsigned},strict),m.ManifestError);
        assert.throws(()=>build({[app]:unsigned},strict),m.ManifestError);
        const override={...strict,signed_targets:[target],notarized_targets:[target]};
        assert.equal(build({[host]:unsigned},override).manifest.host_bundles[target].notarized,true);
        assert.throws(()=>build({[host]:{...unsigned,signed:false}},override),m.ManifestError);
      }
      for(const patch of [{signed:false},{notary_status:"Rejected"},{data:Buffer.alloc(0)},
                           {sidecar:sha256+"  "+cli},{sidecar:"0".repeat(64)+"  "+host}])
        assert.throws(()=>build({[host]:{...asset,...patch}}),m.ManifestError);
    }`,
    `const t="aarch64-apple-darwin";
    const opts=m.main(["--require-host-targets",t+", "+t,"--require-app-targets",t],x=>x);
    assert.deepEqual(opts.require_host_targets,[t]);assert.deepEqual(opts.require_app_targets,[t]);
    assert.throws(()=>m.main(["--require-host-targets","unknown"],()=>assert.fail()),m.ManifestError);`,
  ],
};
export function sandboxChecks(files, tests) {
  assert.equal(process.platform, "darwin", "macOS sandbox required");
  const dir = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "alan-grade-"))),
    bin = fs.realpathSync(process.execPath);
  try {
    for (const [name, content] of Object.entries(files)) {
      assert(/^[\w.-]+\.mjs$/.test(name));
      write(dir + "/" + name, content);
    }
    const policy = `(version 1)(deny default)
      (allow sysctl-read file-read-metadata file-map-executable)
      (allow file-read* (literal "/") (literal ${JSON.stringify(bin)}) (subpath "/usr/lib") (subpath "/usr/share")
        (subpath "/System") (subpath "/opt/homebrew/Cellar") (literal "/dev/urandom") (literal "/dev/random"))
      (allow file-read* file-write* (literal "/dev/null") (subpath ${JSON.stringify(dir)}))
      (allow process-exec (literal ${JSON.stringify(bin)}))`;
    return tests.map((test) => {
      const marker = token(16);
      const result = spawnSync(
        "/usr/bin/sandbox-exec",
        [
          "-p",
          policy,
          bin,
          "--input-type=module",
          "--eval",
          'import assert from "node:assert/strict";\n' + test + '\nconsole.log("' + marker + '");',
        ],
        {
          cwd: dir,
          env: { HOME: dir, TMPDIR: dir, OPENSSL_CONF: "/dev/null" },
          timeout: 20000,
          killSignal: "SIGKILL",
          encoding: "utf8",
          stdio: ["ignore", "pipe", "pipe"],
        },
      );
      if (result.error) throw result.error;
      return {
        ok: result.status === 0 && result.stdout.trimEnd().split("\n").at(-1) === marker,
        code: result.status,
        log: result.stderr.slice(-850).replaceAll(dir, "<fixture>"),
      };
    });
  } finally {
    rm(dir);
  }
}
export function grade(task, candidate, smoke = false) {
  const [, file] = TASKS[task];
  return sandboxChecks(
    { [file]: candidate },
    (smoke ? [publicChecks[task]] : checks[task]).map((s) => 'import * as m from "./' + file + '";\n' + s),
  );
}
export function score(task, trace, verify = grade, initial = source) {
  const { phases: p, runtime: rt = {} } = trace;
  assert(p.length && p.every((s, i) => s.phase === i), "empty, duplicated or out-of-order turns");
  const checks = verify(task, p.at(-1).source);
  const handoffs = p.filter((s) => {
    const calls = s.calls,
      i = calls.findLastIndex((c) => c.summary);
    return (
      s.committed &&
      s.compactions === 1 &&
      i >= 0 &&
      calls[i].finish === "stop" &&
      calls[i].checkpoint?.trim() &&
      calls[i + 1]?.read
    );
  }).length;
  const changes = p.map((s) => s.actions.some((a) => a.changed));
  const scope =
    p.length === 4 &&
    !changes[0] &&
    !changes.at(-1) &&
    changes.some(Boolean) &&
    p[0].source === initial(task) &&
    p[2].source === p[3].source;
  const calls = p.flatMap((s) => s.calls),
    usage = calls.map((c) => c.usage ?? {});
  const verified_window =
    !rt.live ||
    (Number.isInteger(rt.catalog_window) &&
      rt.catalog_window > 0 &&
      [null, undefined, 32768].includes(rt.override) &&
      rt.window === (rt.override ?? rt.catalog_window));
  const complete = p.every(
    (s) =>
      s.turn_ok && !s.rejected && s.calls.length && !s.calls.at(-1).summary && s.calls.at(-1).finish === "stop",
  );
  const passed = scope && verified_window && complete && checks.every((c) => c.ok),
    compactions = p.reduce((n, s) => n + s.compactions, 0);
  const sum = (k) => usage.reduce((n, u) => n + (u[k] ?? 0), 0);
  return {
    passed,
    complete,
    verified_window,
    calls: calls.length,
    metered: usage.filter((u) => "prompt_tokens" in u && "completion_tokens" in u).length,
    input: sum("prompt_tokens"),
    output: sum("completion_tokens"),
    max_prompt: Math.max(0, ...usage.map((u) => u.prompt_tokens ?? 0)),
    truncated: calls.filter((c) => c.finish === "length").length,
    scope,
    checks,
    changes,
    handoffs,
    compactions,
    long_passed:
      passed && handoffs >= 2 && handoffs === calls.filter((c) => c.summary).length && handoffs === compactions,
  };
}
if (import.meta.main) {
  const [dir, task] = process.argv.slice(2);
  if (dir === "--smoke") {
    if (!grade(task, read(0), true)[0].ok) process.exitCode = 1;
  } else if (dir) {
    const fixture = json(dir + "/case.json"),
      trace = json(dir + "/trace.json");
    assert.equal(hashFile(dir + "/case.json"), trace.case_sha256);
    assert.equal(trace.runtime.override, fixture.window);
    const result = score(fixture.task, trace);
    console.log(JSON.stringify(result, null, 2));
    if (!result[fixture.history.length ? "long_passed" : "passed"]) process.exitCode = 1;
  } else
    for (const t of Object.keys(TASKS))
      for (const fixed of [false, true]) {
        const result = grade(t, source(t, fixed));
        console.log(t, fixed, result);
        assert.equal(
          result.every((c) => c.ok),
          fixed,
        );
      }
}
