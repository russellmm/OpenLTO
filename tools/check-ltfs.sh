#!/usr/bin/env bash
# Checks that OpenLTO and the standard LTFS program read each other's tapes, on virtual tapes. From Windows:
#   wsl -d Ubuntu -- bash /mnt/c/path/to/OpenLTO/tools/check-ltfs.sh
# Needs the program from github.com/LinearTapeFileSystem/ltfs (2.4.9.1, cloned with its submodule), built with
# --prefix=$HOME/ltfs-reference/install --disable-snmp --disable-lintape. That release has a bug that only concerns its
# pretend drive: on Linux, arch_open() in src/libltfs/arch/ltfs_arch_ops.h passes share_flg to open() where the
# permissions belong, so it can't read back what it wrote. Pass the last argument there before building.
set -euo pipefail
source "$HOME/.cargo/env" 2>/dev/null || true
here="$(cd "$(dirname "$0")/.." && pwd)"
copy="$HOME/openlto-build"
bin="$HOME/ltfs-reference/install/bin"
mkdir -p "$copy"
rsync -a --chmod=u+rwX --delete --exclude target --exclude /crates/app/gen --exclude target-lint --exclude .git --exclude '*.vtape' "$here/" "$copy/"
cd "$copy"
cargo build -q -p openlto-ltfs --example interop
cargo build -q -p openlto-cli
interop="$copy/target/debug/examples/interop"
work="$(mktemp -d "$HOME/ltfs-check.XXXXXX")"
mnt="$work/mnt"
trap 'fusermount -uz "$mnt" 2>/dev/null || true; [ "${ok:-}" ] && rm -rf "$work" || echo "Left in $work"' EXIT
cd "$work"; mkdir mnt mine theirs

# Names and sizes that tend to cause trouble.
fill() {
    local d="$1"
    mkdir -p "$d/2024/Übung: 1/Empty" "$d/100% & <odd>"
    head -c 3500000 /dev/urandom > "$d/2024/large.bin"
    head -c 1048576 /dev/urandom > "$d/2024/two blocks.bin"
    : > "$d/2024/empty.txt"
    echo one > "$d/2024/Übung: 1/a:b%3A.txt"
    echo two > "$d/100% & <odd>/ leading space"
    echo three > "$d/100% & <odd>/$(printf 'tab\there')"
    echo four > "$d/日本語 🎞.txt"
    local deep="$d/Lightroom" long; long="2024-07-04 Blue Angels $(printf 'Rehearsal %.0s' {1..18})x"
    for _ in {1..12}; do deep="$deep/$long"; done
    mkdir -p "$deep"; echo five > "$deep/0A1BC234-5D6E-4F70-8A9B-C0D1E2F3A4B5.lrprev"
    for i in {1..300}; do head -c $((i * 37)) /dev/urandom > "$d/2024/small $i"; done
    find "$d" -type f -exec touch -d '2019-05-06 07:08:09.123456789' {} +
}
# LTFS30061E is about its own pretend drive, which it unlocks before loading. It says so about its own tapes too.
objections() { grep -E ' ?LTFS[0-9]+['"$1"'] ' "$2" | grep -v LTFS30061E; }
their_mount() { "$bin/ltfs" -f -o devname="$1" -o tape_backend=file "${@:2}" "$mnt" > "mount.log" 2>&1 & pid=$!
    for _ in {1..100}; do mountpoint -q "$mnt" && return; kill -0 $pid 2>/dev/null || break; sleep 0.1; done
    echo "FAILED: it wouldn't mount"; grep -E '[0-9]E |[0-9]W ' mount.log || tail -20 mount.log; exit 1; }
their_unmount() { fusermount -u "$mnt"; wait $pid || true; ! objections E mount.log || { echo "FAILED: it reported errors"; exit 1; }; }
# It ends with 1 even for a new tape of its own, because it always refreshes the notes on the chip.
their_check() { local code=0; "$bin/ltfsck" -e file "$1" > check.log 2>&1 || code=$?
    if [ $code -gt 1 ] || objections EW check.log || ! grep -q 'Volume is consistent' check.log; then echo "FAILED: ltfsck isn't happy ($code)"; tail -15 check.log; exit 1; fi; }
same() { diff -r "$1" "$2" && diff <(cd "$1" && find . -type f -printf '%P %TY-%Tm-%Td %TT\n' | sort) <(cd "$2" && find . -type f -printf '%P %TY-%Tm-%Td %TT\n' | sort) || { echo "FAILED: $3"; exit 1; }; }

fill mine
echo "1. A tape from OpenLTO, read by the standard program"
"$interop" format ours "OpenLTO: test & more"; "$interop" add ours mine; "$interop" export ours ours.theirs
their_check ours.theirs
their_mount ours.theirs -o ro
same mine "$mnt" "the files differ"
python3 - "$mnt/2024/large.bin" mine/2024/large.bin <<'P'
import hashlib, os, sys
stored = [os.getxattr(sys.argv[1], n) for n in ("user.ltfs.hash.sha256sum", "ltfs.hash.sha256sum") if n in os.listxattr(sys.argv[1]) or n.startswith("user.")][0]
assert stored.decode() == hashlib.sha256(open(sys.argv[2], "rb").read()).hexdigest(), stored
P
their_unmount

echo "2. The standard program adds to it, and OpenLTO reads that"
their_mount ours.theirs
mkdir "$mnt/Added"; cp -r --preserve=timestamps mine/2024 "$mnt/Added/"; rm "$mnt/2024/small 7"; ln -s ../2024/large.bin "$mnt/Added/link"
their_unmount
their_check ours.theirs
"$interop" import ours.theirs back; "$interop" get back back.files
cp -r --preserve=all mine expected; mkdir expected/Added; cp -r --preserve=timestamps mine/2024 expected/Added/; rm "expected/2024/small 7"; ln -s ../2024/large.bin expected/Added/link
same expected back.files "the files differ"

echo "3. OpenLTO adds to that, and the standard program reads it"
mkdir -p more/Third; head -c 700000 /dev/urandom > more/Third/file; "$interop" add back more; "$interop" export back back.theirs
their_check back.theirs
their_mount back.theirs -o ro
cp -r --preserve=all more/Third expected/; same expected "$mnt" "the files differ"
their_unmount

echo "4. A tape from the standard program, read by OpenLTO"
mkdir made
"$bin/mkltfs" -e file -d made -n "Made by LTFS" > mkltfs.log 2>&1 || { echo "FAILED: mkltfs"; tail mkltfs.log; exit 1; }
their_mount made
cp -r --preserve=timestamps mine/. "$mnt/"
their_unmount
"$interop" import made made.ours; "$interop" get made.ours made.files
same mine made.files "the files differ"
echo "5. A backup made with OpenLTO's commands, read by the standard program"
openlto="$copy/target/debug/openlto"
"$openlto" format --virtual ours5 --name "From the commands" > /dev/null
"$openlto" backup mine --virtual ours5 --job "Everything & more" > backup.log || { cat backup.log; exit 1; }
"$interop" export ours5 ours5.theirs
their_check ours5.theirs
their_mount ours5.theirs -o ro
found="$(cd "$mnt/$(sed -n 's/^On the tape: //p' backup.log)/root$work" && pwd)"
same mine "$found/mine" "the files differ"
their_unmount

echo "6. After that only what changed, which the standard program adds to before OpenLTO restores it"
"$interop" import ours5.theirs ours6
echo changed > "mine/100% & <odd>/ leading space"; echo new > "mine/2024/Übung: 1/new"
for i in {1..300}; do rm "mine/2024/small $i"; done
"$openlto" backup mine --virtual ours6 --job "Everything & more" --changes > backup.log || { cat backup.log; exit 1; }
grep -q 'New or changed: 2 files' backup.log && grep -q 'Gone: 300 files' backup.log || { cat backup.log; echo "FAILED: it found other changes"; exit 1; }
"$interop" export ours6 ours6.theirs
their_check ours6.theirs
run="$(sed -n 's/^On the tape: //p' backup.log)"
their_mount ours6.theirs
[ "$(cd "$mnt/$run" && find . -type f | wc -l)" = 2 ] || { echo "FAILED: the files differ"; exit 1; }
python3 - "$mnt/$run" "root$work/mine/2024" <<'P'
import json, os, sys
note = lambda path, name: json.loads(next(os.getxattr(path, n) for n in ("user." + name, name) if n in os.listxattr(path)))
assert note(sys.argv[1], "openlto.based-on")["path"].startswith("OpenLTO/Everything & more/")
folder = os.path.join(sys.argv[1], sys.argv[2])
gone = [n for i in range(1, 9) for n in ([] if i > 1 and not any(x.endswith(f"openlto.gone.{i}") for x in os.listxattr(folder)) else note(folder, "openlto.gone" + (f".{i}" if i > 1 else "")))]
assert sorted(gone) == sorted(f"small {i}" for i in range(1, 301)), gone
P
echo more > "$mnt/Added by the other program"
their_unmount
"$interop" import ours6.theirs back6
"$openlto" restore "$run/root$work/mine" --virtual back6 --to whole > restore.log || { cat restore.log; exit 1; }
same mine whole/mine "the files differ"

ok=1
echo "PASSED: OpenLTO and the standard LTFS program read each other's tapes"
