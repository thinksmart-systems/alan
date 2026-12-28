#!/bin/sh
set -eu
root="${1:?missing skill path}"
shift
exec alan skills init --path "$root" "$@"
