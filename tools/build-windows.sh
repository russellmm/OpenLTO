#!/usr/bin/env bash
# Builds OpenLTO for Windows, and puts the setup file and the licenses of its libraries in dist. It needs Inno Setup 6.7 or newer
# (https://jrsoftware.org/isinfo.php). In Git Bash:
#   bash tools/build-windows.sh
# Folder names from this computer stay out of the programs.
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
cd "$here"
win() { cygpath -w "$1"; }
separator=$'\x1f'
export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$(win "$HOME")=home${separator}--remap-path-prefix=$(win "$(ls -d "$HOME"/.cargo/registry/src/*/ | head -1)")=crates${separator}--remap-path-prefix=$(win "$here")=openlto"
export CARGO_TARGET_DIR="$(cygpath -m "$here/target/clean")"
export OPENLTO_BUILT="$(date +%F)"
nice -n 19 cargo build --release --locked -p openlto-app -p openlto-cli
version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
grep -aqF "$version" target/clean/release/openlto-window.exe || { echo "The program in target/clean isn't version $version." >&2; exit 1; }
mkdir -p dist
python tools/licenses.py x86_64-pc-windows-msvc dist/OpenLTO-licenses-windows.txt
if grep -aqiF "$(basename "$HOME")\\" target/clean/release/openlto-window.exe; then echo "The program has your user folder in it. Build from a folder outside of it: Tauri puts the name of the folder in the program." >&2; exit 1; fi
inno="$LOCALAPPDATA/Programs/Inno Setup 6/ISCC.exe"
[[ -f $inno ]] || inno="/c/Program Files (x86)/Inno Setup 6/ISCC.exe"
[[ -f $inno ]] || { echo "Inno Setup is missing." >&2; exit 1; }
at="$(cygpath -m "$here")"
MSYS2_ARG_CONV_EXCL='*' "$inno" /Q "/DVersion=$version" "/DDay=$(LC_ALL=C date -d "$OPENLTO_BUILT" +'%b %-d, %Y')" "/DProgram=$at/target/clean/release/openlto-window.exe" "/DLicenses=$at/dist/OpenLTO-licenses-windows.txt" "/DOut=$at/dist" "$at/packaging/windows/openlto.iss"
ls -la dist
