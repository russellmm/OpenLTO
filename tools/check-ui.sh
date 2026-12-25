#!/usr/bin/env bash
# The window's scripts share one space for names, so they're checked as one, in the order they're loaded.
set -euo pipefail
cd "$(dirname "$0")/../ui/app"
all="$(mktemp --suffix=.js)"
trap 'rm -f "$all"' EXIT
grep -oE 'src="[^"]+\.js"' index.html | sed 's/src="//;s/"//' | xargs cat > "$all"
node --check "$all" && echo "The window's scripts are fine together"
