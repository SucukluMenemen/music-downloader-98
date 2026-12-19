#!/usr/bin/env bash
# Run a command in GitHub Actions; if it fails, show the end of its output on the run's summary page.
set -uo pipefail
log=$(mktemp)
"$@" 2>&1 | tee "$log"
code=${PIPESTATUS[0]}
if [[ $code -ne 0 ]]; then
  text=$(tail -n 45 "$log" | cut -c1-900 | tail -c 3800 | sed -e 's/%/%25/g' -e 's/\r$//' | awk '{printf "%s%%0A", $0}')
  echo "::error title=$1 ${2:-} failed ($code)::$text"
fi
exit "$code"
