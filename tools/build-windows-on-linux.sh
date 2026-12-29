#!/usr/bin/env bash
# On Linux: builds OpenLTO for Windows, as tools/build-windows.sh does on Windows, with the same compilers. It puts the setup file
# and the licenses of its libraries in dist.
#   WINDOWS=/path/to/the/Windows/drive bash tools/build-windows-on-linux.sh
# With "test" at the end, it builds the tests instead, and runs them in Wine. Six of them fail there, because Wine doesn't have what
# they need: hidden and system marks, links to folders, thumbnails, messages, and programs with fewer rights.
# The compilers are only read from the Windows drive: Rust's Windows library, Microsoft's
# C and resource compilers and libraries, and Inno Setup. Microsoft's programs and Inno Setup run in Wine, in a profile of their own. Rust and its linker run on
# Linux. Nothing is installed. The setup file can't be tried without Windows.
set -euo pipefail
source "$HOME/.cargo/env" 2>/dev/null || true
here="$(cd "$(dirname "$0")/.." && pwd)"
drive=${WINDOWS:?Say where the Windows drive is: WINDOWS=folder}
target="${XDG_CACHE_HOME:-$HOME/.cache}/openlto-windows"
triple=x86_64-pc-windows-msvc
newest() { local found; found=$(printf '%s\n' "$@" | while read -r p; do if [[ -e $p ]]; then echo "$p"; fi; done | sort -V | tail -n 1); [[ -n $found ]] && echo "$found"; }
missing() { echo "Missing on the Windows drive ($drive): $1" >&2; exit 1; }

rust=$(newest "$drive"/Users/*/.rustup/toolchains/stable-$triple) || missing "Rust"
cl=$(newest "$drive"/Program\ Files*/Microsoft\ Visual\ Studio/*/*/VC/Tools/MSVC/*/bin/Hostx64/x64/cl.exe) || missing "Microsoft's C++ build tools"
msvc=${cl%/bin/Hostx64/x64/cl.exe}
rc=$(newest "$drive/Program Files (x86)/Windows Kits/10/bin"/10.*/x64/rc.exe) || missing "the Windows SDK"
sdk=${rc%/bin/*}; kit=${rc%/x64/rc.exe}; kit=${kit##*/}
command -v wine > /dev/null || { echo "Wine is missing." >&2; exit 1; }
# A library only fits the compiler it was made by.
grep -qF "version = \"$(rustc --version | sed 's/^rustc //')\"" "$rust/lib/rustlib/multirust-channel-manifest.toml" || { echo "Rust here ($(rustc --version)) and on the Windows drive differ: run \"rustup update stable\" on both." >&2; exit 1; }

made="$target/tools"
mkdir -p "$made/bin" "$made/lib" "$made/sysroot/lib/rustlib"
ln -sfn "$rust/lib/rustlib/$triple" "$made/sysroot/lib/rustlib/$triple"
# Windows doesn't tell capitals from small letters in a library's name. Here, each gets the spellings that are asked for.
for dir in "$sdk/Lib/$kit/um/x64" "$sdk/Lib/$kit/ucrt/x64" "$msvc/lib/x64"; do
    for f in "$dir"/*.[lL][iI][bB]; do
        stem=$(basename "$f"); stem=${stem%.*}
        ln -sfn "$f" "$made/lib/${stem,,}.lib"; ln -sfn "$f" "$made/lib/${stem^^}.lib"; ln -sfn "$f" "$made/lib/$stem.lib"
    done
done

# Microsoft's compilers take a path from Linux for an option, because it starts with "/".
cat > "$made/bin/cl.exe" <<'W'
#!/usr/bin/env bash
args=()
for a in "$@"; do case $a in
    -Xclang|--) ;;
    -xc) args+=(/TC) ;;
    -I/*|-Fo/*|-Fe/*) [[ $a =~ ^(-I|-F.)(.*) ]]; args+=("${BASH_REMATCH[1]}Z:${BASH_REMATCH[2]}") ;;
    /*/*) [[ -s $a ]] || { echo "$a is empty" >&2; exit 2; }; args+=("Z:$a") ;;
    *) args+=("$a") ;;
esac; done
exec wine "$MSVC_CL" "${args[@]}"
W
cat > "$made/bin/llvm-rc" <<'W'
#!/usr/bin/env bash
[[ $1 == "/?" ]] && { echo "OVERVIEW: Resource Converter"; exit 0; }
args=(/nologo)
for a in "$@"; do case $a in --) ;; /*/*) args+=("Z:$a") ;; *) args+=("$a") ;; esac; done
exec wine "$MSVC_RC" "${args[@]}"
W
linker="$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/^host: //p')/bin/rust-lld"
printf '#!/usr/bin/env bash\nexec "%s" -flavor link /lib "$@"\n' "$linker" > "$made/bin/lib.exe"
chmod +x "$made/bin"/*

export WINEPREFIX="$target/wine" WINEDEBUG=-all WINEDLLOVERRIDES='mscoree,mshtml=' MSVC_CL="$cl" MSVC_RC="$rc"
mkdir -p "$WINEPREFIX"
wineserver=$(newest "$(command -v wineserver || true)" /usr/lib/wine/wineserver* /usr/lib/*/wine/wineserver) || { echo "Wine's wineserver is missing." >&2; exit 1; }
trap '"$wineserver" -k || true' EXIT
"$wineserver" -p
# Set up once, and not by several compilers at a time.
wine cmd /c exit > /dev/null 2>&1
windows() { echo "Z:${1//\//\\}"; }
export INCLUDE="$(windows "$msvc/include");$(windows "$sdk/Include/$kit/ucrt");$(windows "$sdk/Include/$kit/um");$(windows "$sdk/Include/$kit/shared")"

# Tauri puts the name of the folder in the program, so it's built from a copy outside the home folder. Everybody can write in
# /var/tmp, so this makes sure that nobody else made it first.
copy="/var/tmp/openlto-build-$(id -u)"
mkdir -p "$here/dist"
mkdir -m 700 "$copy" 2>/dev/null || true
if [ -L "$copy" ] || [ ! -d "$copy" ] || [ ! -O "$copy" ]; then echo "$copy belongs to somebody else." >&2; exit 1; fi
chmod 700 "$copy"
rsync -a --chmod=u+rwX --delete --exclude target --exclude /crates/app/gen --exclude target-lint --exclude .git --exclude .secrets --exclude dist --exclude docs --exclude '*.vtape' "$here/" "$copy/"
cd "$copy"
separator=$'\x1f'
flags=("--sysroot=$made/sysroot" "-Lnative=$made/lib" "--remap-path-prefix=$HOME=home" "--remap-path-prefix=$copy=openlto" "--remap-path-prefix=$drive/Users=users")
CARGO_ENCODED_RUSTFLAGS="$(IFS=$separator; echo "${flags[*]}")"
export CARGO_ENCODED_RUSTFLAGS
export CARGO_TARGET_DIR="$target" CC_x86_64_pc_windows_msvc="$made/bin/cl.exe" AR_x86_64_pc_windows_msvc="$made/bin/lib.exe"
export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER="$linker" CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUNNER=wine
export OPENLTO_BUILT="$(date +%F)"
if [ "${1:-}" = test ]; then
    PATH="$made/bin:$PATH" nice -n 19 cargo test --locked --no-fail-fast --target $triple --workspace --lib --bins --tests
    exit
fi
PATH="$made/bin:$PATH" nice -n 19 cargo build --release --locked --target $triple -p openlto-app -p openlto-cli
unset CARGO_ENCODED_RUSTFLAGS

built="$target/$triple/release"
# As it is in the program: folder names with one or two bytes for each letter.
for name in "$(basename "$HOME")" "$(basename "$(dirname "$(dirname "$(dirname "$rust")")")")"; do
    for program in "$built/openlto-window.exe" "$built/openlto.exe"; do
        if grep -aqiE "[/\\\\]$name[/\\\\]" "$program" || iconv -f UTF-16LE -t UTF-8 -c "$program" 2>/dev/null | grep -aqiE "[/\\\\]$name[/\\\\]"; then echo "$program has a user folder in it." >&2; exit 1; fi
    done
done
python3 tools/licenses.py $triple "$here/dist/OpenLTO-licenses-windows.txt"
inno=$(newest "$drive"/Users/*/AppData/Local/Programs/Inno\ Setup\ 6/ISCC.exe "$drive"/Program\ Files*/Inno\ Setup\ 6/ISCC.exe) || missing "Inno Setup 6"
version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
wine "$inno" /Q "/DVersion=$version" "/DDay=$(LC_ALL=C date -d "$OPENLTO_BUILT" +'%b %-d, %Y')" "/DProgram=$(windows "$built/openlto-window.exe")" "/DLicenses=$(windows "$here/dist/OpenLTO-licenses-windows.txt")" "/DOut=$(windows "$here/dist")" "$(windows "$here/packaging/windows/openlto.iss")"
ls -la "$here/dist"
