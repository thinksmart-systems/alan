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
| Reconciled delivery delta | `65e552f76674bff59dcf26bae7f3997c0212ee620fbac3a70f73ec724e9f8749` |
