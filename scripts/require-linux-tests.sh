#!/usr/bin/env bash
# libtest exits successfully even if a platform gate or filter selects no tests.
# Each invocation runs a single test binary. Targeted callers use --exact.
set -euo pipefail
"$@" | awk '
    { print }
    /^test result:/ { summaries++ }
    /^test result: ok\. [1-9][0-9]* passed; 0 failed;/ { passed++ }
    END {
        if (summaries != 1 || passed != 1) {
            print "Expected a single nonempty passing Linux test run" > "/dev/stderr"
            exit 1
        }
    }
'
