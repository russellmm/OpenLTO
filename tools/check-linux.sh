#!/usr/bin/env bash
# Builds and tests OpenLTO on Linux from a copy in the home folder. From Windows:
#   wsl -d Ubuntu -- bash /mnt/c/path/to/OpenLTO/tools/check-linux.sh
set -euo pipefail
source "$HOME/.cargo/env" 2>/dev/null || true
here="$(cd "$(dirname "$0")/.." && pwd)"
copy="$HOME/openlto-build"
mkdir -p "$copy"
rsync -a --chmod=u+rwX --delete --exclude target --exclude /crates/app/gen --exclude target-lint --exclude .git --exclude .secrets --exclude '*.vtape' "$here/" "$copy/"
cd "$copy"
# Lint in its own target folder, so it doesn't wait for the tests' build lock.
CARGO_TARGET_DIR=target-lint cargo clippy --workspace --all-targets -- -D warnings > lint.log 2>&1 &
lint=$!
failed=0
cargo test --workspace > test.log 2>&1 || failed=1
# The tests don't need the window itself, but it has to build.
cargo build -p openlto-app > app.log 2>&1 || { failed=1; tail -30 app.log; }
grep -E '^(warning|error)|-->|panicked|left:|right:|FAILED|test result: .* [1-9][0-9]* (passed|failed)' test.log || true
wait $lint && echo "Lint: clean" || { failed=1; tail -30 lint.log; }
exit $failed
