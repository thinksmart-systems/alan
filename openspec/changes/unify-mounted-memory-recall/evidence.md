# Mounted Memory evidence for #1832

At `3cee2ad6f` a disposable Host with a mock provider exposed process recall at `/memory/recall/<query>` and operator recall at `/mnt/mem/[domain/]recall/<query>`. The Store owns matching, ranking and the scope of documents. CLI, RPC and GUI decode the owner's response. Directory and document budgets apply across domains. Empty results no longer trigger a second document scan.

| Surface | Executed | Observations |
| --- | ---: | --- |
| CLI and Workstream Host | 3 + 8 | Independent processes, same names across domains, CJK, spaces, escaping, empty results and errors |
| GUI client | 10 + 1 | Mounted query and selected documents compared against the CLI, including the explicitly enabled disposable Host test |
| Store and Host | 5 | Read-only queries, paging, domain replacement, aggregate revocation, stable ties and path filtering |
| Engine, protocol, checkpoint, MemFs, Quartermaster | 167 + 3 + 22 + 14 + 4 | System 1, delegation, proposals, recovery and existing Store contracts |

The automatic routing fixture writes 53 files (three bootstrap, 24 topics, 18 episodic and eight daily) across 24 cases. The historical test banner labels this fixture as 52 files. Test-only follow-up `740633ac2` prints the actual case count and removes the stale file count. BM25 Recall@4 was 11/18, negative abstention 2/6 and first-stage candidate Recall@32 was 18/18. Candidate coverage does not guarantee correct final ranking. These results establish cross-client semantics and show room to improve ranking and abstention. No additional model was invoked. The GUI comparison exercised its client without a window. Large scopes remain subject to scanning budgets and read timeouts.

For the comparison between `241446052` and `411ba7d71`, the evaluation, tokenizer, candidate generation and routing test sources under `runtime/memory_recall/` are identical. The loading, ranking and tie-breaking functions used here agree. Existing test binaries from the earlier Seatbelt and integration builds used matching routing sources. All 24 selections and orderings and all 96 candidate and decision request combinations agreed field by field. Precision@4 was 11/35, with F1 of 41.5% on each side. This comparison reuses adjacent builds. It does not qualify the new explicit query budget, file filtering or summary sanitization.

A repeat product check seeded a disposable Host with 52 matching documents. Eight CLI and RPC comparisons passed. English, Chinese, whitespace, quotes and literal escapes returned the same top 50 distinct documents in stable order. Absent and 1,024-byte queries returned empty results. Slash, a 1,026-byte CJK query and a parent component were rejected. The local provider received only a catalog request. Eleven GUI client tests passed including the opt-in Host case. The GUI test checks selected documents and the absence of walks into documents on empty results. It does not replay every malformed input from the CLI matrix.

These repeat observations are tied to the following local binaries, independently of the final candidate.

| Binary | SHA-256 |
| --- | --- |
| CLI | `5614c916d92a611eab5ea32409927df69e8d8560b853dd900d7466240ac7100a` |
| GUI client tests | `aa3166eb0d704fd2874bd4066dd784d7a7c30a63f8c7de8754f11982b3e53b2d` |

## Product repeat on `6a6486dd7`

The CLI and GUI tests were rebuilt from `6a6486dd7ebbde8fc5717de1965b3b105f01a417` with the limited debug profile. The two CLI copies used for E2E and the isolated client comparison matched SHA-256 `06a9b2c97d72d10cca7a882793093d5980574ce613bbc43b07cf3782770d8990` at capture. The GUI test executable matched `036e714624f234ffae34e3eb8b5b195354e030f37cf6a21ddeb690d05990a7fb`.

All eight CLI and Host RPC cases above passed on 52 documents in a fresh temporary Store. The local catalog received one GET and no generation. `ALAN_PRODUCT_CLI=<matching CLI> <GUI test executable> --include-ignored memory::tests::` ran 11 tests, all passed, zero ignored. This includes the opt-in CLI comparison through the mounted endpoint. The GUI session snapshot also passed the separate simulated VM selection check. These are headless checks. The automatic ranking comparison above is independent of these binaries.
