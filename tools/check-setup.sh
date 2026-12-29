#!/usr/bin/env bash
# Tries out the Windows setup for real, under the name "OpenLTO Try", next to an installed OpenLTO: installs it over what 1.3.13 left
# behind, opens it, updates it, turns starting at sign-in on and off, and removes it. Instead of OpenLTO, it installs a small program
# that only does what OpenLTO does before its window opens (crates/app/examples/start.rs), so no data or tape drive is used.
# In Git Bash. Windows asks for permission once:
#   bash tools/check-setup.sh
set -euo pipefail
cd "$(dirname "$0")/.."
at="$(cygpath -m "$PWD")"
OPENLTO_NAME="OpenLTO Try" CARGO_TARGET_DIR=target/try-setup cargo build -q --locked -p openlto-app --example start
inno="$LOCALAPPDATA/Programs/Inno Setup 6/ISCC.exe"
[[ -f $inno ]] || inno="/c/Program Files (x86)/Inno Setup 6/ISCC.exe"
version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
MSYS2_ARG_CONV_EXCL='*' "$inno" /Q /DTry=1 "/DVersion=$version" "/DDay=$(LC_ALL=C date +'%b %-d, %Y')" "/DProgram=$at/target/try-setup/debug/examples/start.exe" "/DLicenses=$at/LICENSE" "/DOut=$at/target/try-setup" "$at/packaging/windows/openlto.iss"
out="$PWD/target/try-setup/check.txt"
rm -f "$out"
powershell -NoProfile -ExecutionPolicy Bypass -File tools/check-setup.ps1 -At "$(cygpath -w "$PWD/target/try-setup")" -Start
for _ in $(seq 180); do if grep -q "^[0-9]* wrong" "$out" 2>/dev/null; then break; fi; sleep 1; done
cat "$out"
grep -q "^0 wrong" "$out"
