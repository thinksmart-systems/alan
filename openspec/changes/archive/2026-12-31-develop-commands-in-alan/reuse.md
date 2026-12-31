# Reuse a computation from Code Mode

Write an ordinary JavaScript function such as `xs => xs.filter(x => x > 1)`
to a file in the current project. Give Code Mode the relative `file` and
an explicit `input`. To try the same function on another list, pass that
file in a definition body to `check_command` with an example. Review the
returned proposal. Editing the file cannot change an accepted definition.
The ordinary inline Code Mode path retains its separate tool access.

Run the alan-tools `codemode_integration` test with Code Mode enabled on macOS
and the personal-method-command workshop test
`checked_javascript_command_runs_the_same_source_as_a_one_off`.
All ten native integration tests passed. These include cancellation before a
read, a missing project grant, a confined worker, a bounded result and reuse
in the checker. Fifteen further CLI cases used a scripted model with the
real tools. They cover changing inputs, no ambient access, disallowed paths,
ambiguous requests, wrong extensions and an example that disagrees.

Three author sessions hit limits. Review found an ignored working directory,
a missing grant check and gaps in cancellation and output handling.
Foreground Alan corrected the code and tests. When main changed the tool
guidance, Alan reconciled the two sets of instructions and tests. All ten
native integration tests passed again. Keep the two patch identities separate.

| Item | SHA-256 |
| --- | --- |
| Reviewed candidate delta | `561affc58ded5e6af7465fd722b09bdcefe29996893e0dadbba8cb090f55d0f3` |
| Reconciled delta before registry review | `65e552f76674bff59dcf26bae7f3997c0212ee620fbac3a70f73ec724e9f8749` |

## Explicit null

A caller may pass JSON null. Omitting the input is still an error. The
production registry used to reject both. A added a regression test that
also checks grant denial after validation. It failed before the schema
correction and passed afterwards. The post-review local source commit
was `94c806cc56b9a97a839b27996583c124eb46fa61` on the candidate line.

Run `x => x === null ? 314159 : 271828` in a granted project. Test null,
a missing input, false and zero. The original CLI refused the first two.
The corrected CLI returned 314159, refused the missing input and returned
271828 twice. No successful call used the namespace from inside the
worker. The first corrected run had only three visible tool completions
in its event stream. Its cause is unknown. It did not count. Four full reruns
each produced four starts and four completions with the same results.
The corrected build passed 13 focused unit tests, 10 native integration
tests and all 15 scripted reuse cases.
