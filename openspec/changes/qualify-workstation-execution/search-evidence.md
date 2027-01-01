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
