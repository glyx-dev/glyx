#!/usr/bin/env bash
# Fail if a Linux binary needs a newer glibc than we promise.
#
# A binary linked on a new distribution asks for that distribution's glibc symbol versions and does not start on older ones
# ("version `GLIBC_2.43' not found"), which nothing on the build machine shows.
#
#   check_glibc.sh <max version> <file>...
set -euo pipefail
max="$1"; shift
[ "$#" -gt 0 ] || { echo "usage: check_glibc.sh <max version> <file>..." >&2; exit 2; }
failed=0
for f in "$@"; do
  symbols="$(objdump -T "$f")"
  need="$(grep -oE 'GLIBC_[0-9]+(\.[0-9]+)+' <<< "$symbols" | sed 's/GLIBC_//' | sort -uV | tail -n 1 || true)"
  [ -n "$need" ] || { echo "::error::$f: no glibc symbols found (is it a dynamic Linux binary?)"; failed=1; continue; }
  if [ "$(printf '%s\n%s\n' "$need" "$max" | sort -V | tail -n 1)" != "$max" ]; then
    echo "::error::$f needs glibc $need; the limit is $max. Symbols:"
    grep -F "GLIBC_$need" <<< "$symbols" | awk '{print "  " $NF}' | sort -u | head -n 20 || true
    failed=1
  else
    echo "$f: needs glibc $need (limit $max)"
  fi
done
exit "$failed"
