#!/usr/bin/env bash
# Builds OpenLTO for Windows, and puts the setup file and the licenses of its libraries in dist. In Git Bash:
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
cp target/clean/release/openlto-window.exe dist/OpenLTO-Setup.exe
python tools/licenses.py x86_64-pc-windows-msvc dist/OpenLTO-licenses-windows.txt
if grep -aqiF "$(basename "$HOME")\\" dist/OpenLTO-Setup.exe; then echo "The setup file has your user folder in it. Build from a folder outside of it: Tauri puts the name of the folder in the program." >&2; exit 1; fi
ls -la dist
