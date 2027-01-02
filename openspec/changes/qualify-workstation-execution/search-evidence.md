# Search component measurements for #1831

[The supervised development trial](https://github.com/thinksmart-systems/alan/blob/b26e3778f6279f9ccd086b84da9d7bbab63e03d6/openspec/changes/archive/2027-01-02-evolve-alan-development/verification.md) is archived by #1853. These measurements belong to #1847 and supplement its search results under #1831. They introduce no separate search contract.

The comparison baseline `241446052` includes [#1825](https://github.com/thinksmart-systems/alan/pull/1825), merged as `f486cdb31`. The candidate is `213035967`. Both use the same ignored `production_search_fixture` test from `crates/tools/src/namespace_fs_tests/search_cost.rs` on the same macOS arm64 workstation. The fixture calls GrepTool through the Native adapter and the namespace backed by MountFs and HostDirFs. It checks ordered paths, totals, line numbers and truncation. It contains 200 files with 3090 content bytes. The encoded directory occupies 1799 bytes. Only the final file passes the late-case glob.

Each ABBA round uses fresh fixtures. Within one process the first invocation of each case is followed by three repeats. Each first value is the median of two invocations. Each repeated value is the median of six. Values below are milliseconds, rounded. OS caches were not flushed. First invocation is not a cold disk measurement.

| Backend and case | A first / repeat | B first / repeat | Second round A first / repeat | Second round B first / repeat |
| --- | ---: | ---: | ---: | ---: |
| Native, first | 734.3 / 371.4 | 23.2 / 18.5 | 1070.1 / 1101.9 | 28.1 / 23.1 |
| Native, filtered last | 497.2 / 507.9 | 354.2 / 414.9 | 1339.8 / 1157.3 | 1341.8 / 1218.9 |
| Native, absent | 1607.0 / 1171.1 | 1206.0 / 1334.5 | 2824.8 / 2736.6 | 3025.9 / 3057.5 |
| Native, all | 1730.7 / 1033.7 | 1260.0 / 1361.4 | 3100.3 / 2579.5 | 1972.9 / 2421.6 |
| Namespace, first | 15.3 / 3.0 | 7.9 / 3.1 | 10.3 / 9.8 | 10.2 / 9.7 |
| Namespace, filtered last | 23.2 / 25.6 | 37.7 / 18.4 | 87.8 / 30.8 | 100.0 / 29.6 |
| Namespace, absent | 189.4 / 144.3 | 429.0 / 272.2 | 247.4 / 350.8 | 547.5 / 441.8 |
| Namespace, all | 165.0 / 111.5 | 263.9 / 286.7 | 155.4 / 282.6 | 307.7 / 304.2 |

| Namespace fixture | A requests / stats | B requests / stats | Read reply bytes, both |
| --- | ---: | ---: | ---: |
| First | 18 / 4 | 18 / 4 | 1813 |
| Filtered last | 612 / 202 | 413 / 3 | 1815 |
| Absent and all | 1209 / 202 | 1209 / 202 | 4889 |

The meter counts aP operations and reply data. Native bypasses aP. Native filesystem syscall totals and disk reads were not measured. The first and last matching files contain 14 and 16 bytes respectively. The candidate defers Native authorization until traversal reaches an entry and checks the namespace glob before fetching file metadata. Both rounds demonstrate earlier Native first results and 199 fewer namespace metadata calls with the selective glob. Several exhaustive and absent samples got slower, including both namespace absent rounds. High concurrent build load limits timing attribution. There is no evidence of a general latency improvement.

The selected search suite passed 29 tests plus the separately executed measurement test. This measurement does not complete the installed CLI, successor handover or independent self-development tasks in this change.

## Result and observation checks

The implementation at `213035967` and its integration at `e0e556a2d` have the same stable patch ID, `6f2f6181b8fe055f7677c57bf2a7bd3694622d99`. The comparison base contains #1825. This evidence covers search, leaving the full development trial and successor comparison in their existing tasks.

A separate shared-tree check used six files and the Native and Namespace implementations. Both found a three-byte CJK match starting at byte 65,535, produced no prefix result for invalid UTF-8 and failed an explicit grep of that file. Both also respected exclusions, explicit re-inclusion, empty results and limit-one truncation. The Native path omitted the opened file from observations on decoding failure. The regression failed before `24b8bf132` and passed after recording the observation on successful open. A direct build of the affected tool modules passed 33 tests, with one measurement skipped.

## Integrated repeat on `9f7bd686d`

Two further ABBA rounds used the saved `241446052` baseline test executable with the measurement fixture and the exact `alan-tools` test executable from `9f7bd686d`. Their SHA-256 digests start with `23e8c5bc93f6bb35` and `7945158e35e7635b`. The fixture body is byte-identical. The new meter also implements Discard. All eight invocations passed, with 256 queries in total. Each cell shows medians of four first calls and twelve repeats in milliseconds. Each process created its own input and used it across its cases. System caches remained warm. The binaries came from separate debug builds. Concurrent build load and profile differences limit the timing comparison.

|Backend|Case|A ms first / repeat|B ms first / repeat|A requests / stats|B requests / stats|Read bytes A and B|
|---|---|---:|---:|---:|---:|---:|
| native | first | 275.23 / 262.64 | 19.32 / 17.44 | – | – | – |
| native | late | 257.32 / 286.50 | 364.89 / 329.01 | – | – | – |
| native | absent | 568.87 / 662.93 | 996.73 / 678.24 | – | – | – |
| native | all | 875.96 / 875.95 | 664.49 / 720.00 | – | – | – |
| namespace | first | 4.58 / 2.87 | 3.78 / 3.35 | 18 / 4 | 18 / 4 | 1813 |
| namespace | late | 26.22 / 24.29 | 26.96 / 27.86 | 612 / 202 | 413 / 3 | 1815 |
| namespace | absent | 152.06 / 110.04 | 100.04 / 94.85 | 1209 / 202 | 1209 / 202 | 4889 |
| namespace | all | 96.34 / 73.60 | 194.77 / 90.22 | 1209 / 202 | 1209 / 202 | 4889 |

The most reliable saving for the selective glob is 199 fewer metadata requests with identical reply data. Its elapsed time increased slightly here. The median time to the first Native match decreased in both measurement sets. Exhaustive and absent timings varied in both directions across measurement sets. No general speedup is established.

## Cleanup follow-up on `af5379434`

The same two ABBA rounds used the previous baseline binary and the candidate binary with SHA-256 prefix `ad955f1bfcf48333`. The same assertions passed for 256 queries. The first Native hit again improved. Namespace filtering retained the request reduction and the same read payload. Repeated selective calls took longer. Host load was high. Use the operation counts when assessing the change in work.

|Backend|Case|A ms first / repeat|B ms first / repeat|A requests / stats|B requests / stats|Read bytes A and B|
|---|---|---:|---:|---:|---:|---:|
| native | first | 475.94 / 592.47 | 44.61 / 36.24 | – | – | – |
| native | late | 657.91 / 651.60 | 787.76 / 843.28 | – | – | – |
| native | absent | 1624.36 / 1571.51 | 1994.55 / 2300.72 | – | – | – |
| native | all | 1417.65 / 1601.20 | 2441.43 / 1909.23 | – | – | – |
| namespace | first | 25.96 / 12.16 | 9.09 / 4.39 | 18 / 4 | 18 / 4 | 1813 |
| namespace | late | 56.70 / 37.84 | 52.64 / 185.03 | 612 / 202 | 413 / 3 | 1815 |
| namespace | absent | 472.66 / 223.76 | 594.64 / 422.43 | 1209 / 202 | 1209 / 202 | 4889 |
| namespace | all | 435.98 / 319.07 | 367.43 / 566.81 | 1209 / 202 | 1209 / 202 | 4889 |
