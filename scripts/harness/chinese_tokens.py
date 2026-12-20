"""Offline comparison of Alan's estimators against text-only tokenizer counts.

uv run --with tokenizers==1.0.0 --with tiktoken==0.14.0 python scripts/harness/chinese_tokens.py TOKENIZER_JSON [EXTRA_TEXT ...]
Download tokenizer.json from deepseek-ai/DeepSeek-V4.1-Flash at revision
314113f8a7dadb388215396ba5fbee2c610a04d6. No model weights or inference needed.
"""
import hashlib
import json
import math
import os
from pathlib import Path
import re
import statistics
import subprocess
import sys
import tempfile

import tiktoken
import tokenizers


def stats(estimates, counts):
    errors = [(n - k) / k for n, k in zip(estimates, counts, strict=True)]
    absolute = sorted(map(abs, errors))
    return dict(samples=len(errors), mape=statistics.mean(absolute),
                p95_absolute=absolute[math.ceil(.95 * len(errors)) - 1],
                underestimates=sum(x < 0 for x in errors), worst_signed=min(errors))


def main(path, *extra):
    if hashlib.sha256(Path(path).read_bytes()).hexdigest() != (
            "c90dfa01249db1be4245780a052ede752e1361c612ac6d08e2bdada7d599476b"):
        raise ValueError("unexpected DeepSeek tokenizer revision")
    encoder = tokenizers.Tokenizer.from_file(path).compile()
    texts = list(dict.fromkeys(
        p for f in sorted(Path("openspec").rglob("*.md"))
        for p in re.split(r"\n\s*\n", f.read_text())
        if len(re.findall(r"[一-鿿]", p)) > max(20, len(p) * .3)))
    extra_text = [Path(p).read_text().strip() for p in extra]
    with tempfile.TemporaryDirectory() as tmp:
        corpus = Path(tmp) / "corpus.json"
        corpus.write_text(json.dumps(texts + extra_text))
        output = subprocess.check_output(
            [sys.executable, "scripts/build_artifacts.py", "run", "--", "cargo", "test",
             "--locked", "-p", "alan-agent-engine", "--lib", "chinese_token_corpus",
             "--", "--ignored", "--nocapture"], env=dict(os.environ, ALAN_TOKEN_CORPUS=str(corpus)),
            text=True)
    results = [tuple(map(int, line.split()[1:])) for line in output.splitlines()
               if line.startswith("ESTIMATE ")]
    counted = [(base, soft, len(encoder.encode(t, add_special_tokens=False).ids))
               for t, (base, soft) in zip(texts + extra_text, results, strict=True)]
    report = {}
    for name, group in (("all", counted[:len(texts)]),
                        ("adjusted", [r for r in counted[:len(texts)] if r[0] != r[1]])):
        base, soft, true = zip(*group)
        report[name] = dict(original=stats(base, true), deepseek_soft=stats(soft, true))
    for encoding in ("o200k_base", "cl100k_base"):
        enc = tiktoken.get_encoding(encoding)
        report[encoding] = stats([b for b, _ in results[:len(texts)]],
                                 [len(enc.encode_ordinary(t)) for t in texts])
    report["extra_original_soft_actual"] = counted[len(texts):]
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main(*sys.argv[1:])
