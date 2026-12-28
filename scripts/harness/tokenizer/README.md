# Offline token calibration

This optional comparison uses the Node.js 24+ packages pinned here. The default test suite, product gate and all other harness tools need no package install.

From the repository root, install the two encoders once and obtain the pinned tokenizer data. The calibration script checks SHA-256 before parsing. Neither model weights nor inference credentials are required.

```sh
npm ci --prefix scripts/harness/tokenizer --ignore-scripts
mkdir -p target/harness
curl -fL https://huggingface.co/deepseek-ai/DeepSeek-V4.1-Flash/resolve/314113f8a7dadb388215396ba5fbee2c610a04d6/tokenizer.json -o target/harness/tokenizer.json
node scripts/harness/chinese_tokens.mjs target/harness/tokenizer.json # append optional extra text files here
```

The comparison uses the checked-out OpenSpec corpus, the Rust estimator test, the supplied DeepSeek tokenizer without special tokens, and the bundled o200k_base and cl100k_base ranks. For offline reruns keep the tokenizer file and installed modules, and prefetch the Cargo dependencies. Set `CARGO_NET_OFFLINE=true` to disallow Cargo downloads.
