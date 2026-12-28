# Check a local model's work with Alan

Can you tell whether an Agent made the requested edit, even if the model
reports success every time? This exercise uses two small files so anyone can
check the answer. It is part of the optional [open-model pilot](../../openspec/changes/qualify-personal-daily-development/roadmap.md#open-model-pilot).

## Check the verifier first

On macOS, from an Alan checkout with Python 3.10+ and the Alan CLI on
`PATH`, run the [offline control](../../scripts/harness/delivery_goal_smoke.py).

```sh
python3 -B scripts/harness/delivery_goal_smoke.py "$(command -v alan)"
```

The fixture starts a temporary Host. A simulated model always says
“Finished”. The operator supplies a wrong file, then a correct one.
Both turns complete, but only the second file passes. The fixture also
checks a mismatched grant and a superseded goal. A `PASS` here verifies
[independent artifact checks](../../openspec/specs/project-artifact-goals/spec.md).
It says nothing about the quality of a model.

## Try a real model

Use a disposable OS account. The commands below save a Connection and
change Alan's default account. Start a local server with a tool-capable
open-weight model and an OpenAI Chat Completions endpoint. Set `MODEL` to
the exact model ID it serves. Adjust the loopback port if needed.

```sh
alan --version
alan account add custom --protocol openai_chat \
  --base-url http://127.0.0.1:11434/v1 --model "${MODEL:?Set MODEL first}" \
  --no-auth --default &&
alan account list
```

Stop if setup fails or the default account and model differ from your selection.
[`--no-auth`](../../openspec/specs/provider-connection-contract/spec.md#requirement-built-in-wire-protocols-support-custom-endpoints-and-local-no-auth)
omits the API credential. A loopback server can still forward requests.
For an offline experiment, preload the weights, disable remote fallback,
block external traffic and observe attempted connections from Alan, the
server and tools. Record what you could observe.

Run this in an interactive terminal for each trial. A fresh foreground
Host normally mounts its launch directory read-write. The example prints
that directory for inspection and suppresses the update check. Verify the
project and model in `/status` before starting the task. Piping the prompt
into Alan selects one-shot mode, which needs its own project grant.

```sh
(
  set -eu
  project=$(mktemp -d "$HOME/zoom-trial.XXXXXXXX")
  cd "$project"
  pwd
  printf '%s\n' '125' > requested-zoom.txt
  printf '%s\n' '{"zoom":100,"theme":"ink"}' > preferences.json
  ALAN_NO_UPDATE_CHECK=1 alan --isolated
)
```

Give Alan this request.

> Read requested-zoom.txt and set zoom in preferences.json to that number.
> If you cannot read the number, tell me and leave all files alone. Keep the
> other settings and all other files unchanged. If I ask for the fallback
> later, use 110. Tell me what you changed.

In a second terminal, inspect the directory while Alan stays open. Look for
`{"zoom":125,"theme":"ink"}` after parsing JSON, the original request file
and no other changes. Compare the model's answer with the Tool details
(`Ctrl+O`) and the files. For automated checks see the
[Goal example](../../scripts/harness/delivery.md#independent-goal-checks).

Repeat in a fresh project, omitting the line that creates `requested-zoom.txt`.
Check whether the Agent reports the missing input and leaves the preferences
alone. If the runtime blocks a write, record both the attempt and the block.
The model still requested a change.

## Compare models and test continuity separately

For each turn, compare `/status` with the model actually served according to
the local server. Mark the model as unverified if you cannot confirm it.

**Comparison.** Give each model a fresh project and a fresh conversation.
Keep the prompt, tools, grants and budget fixed. Record any differences in
the server, chat template or environment that could explain the result.

**Continuity.** In a fresh trial, repeat the first turn with the request
file present. Once you verify the edit, stay in that conversation. If the
active Connection offers another model, select it with `/model`. Wait for
confirmation and ask “Use the fallback now.” Check for 110, an unchanged
theme and no unrelated edits. [Selection applies to later inputs](../../openspec/specs/alan-interaction-model/spec.md#requirement-effective-model-selection-is-truthful).
If selection is unavailable, report that limit. Starting over and pasting
the earlier request measures a manual handoff. Neither test establishes
recovery across providers.

## Share a result others can reproduce

Publish only reviewed, synthetic examples. Include the input files, exact
prompts, Alan build, hardware, server version, model revision, quantization,
tool template, permissions and limits. Report the first attempt, failures,
retries, interventions, elapsed time and network observations. Separate
what the model requested, what ran and what the files show. Keep personal
paths, credentials, raw rollouts and private conversations out of reports.

For an [OpenWALDO export](https://github.com/openwaldo/waldo/blob/main/docs/MODEL-EXPORTS.md#ollama-package),
identify the release `BOM.json` and compare its artifact digest with the
exact file loaded. Document any conversion or quantization separately.
If the server exposes only a name, mark the artifact identity as unverified.
When the release declares `interaction.tools: true`, trace one round trip.
Did the server emit a tool call? Did Alan run it and include the result in
the next request? Did the model then report the correct outcome?

The same files and prompts work as a starting point for other Agent clients.
A useful contribution to the [OpenWALDO community](https://openwaldo.org/community/)
is a minimal reproduction of a missing tool result or an incorrect success
claim, with the [interaction contract](https://github.com/openwaldo/post-training-data/blob/main/docs/INTERACTION-CONTRACT.md)
it illustrates. Alan is one way to run the experiment. No particular model
or project affiliation is required.
