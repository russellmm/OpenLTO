#!/usr/bin/env bash
# Builds OpenLTO for Linux, and makes a .deb and a .tar.gz of it in dist. From Windows:
#   wsl -d Ubuntu -- bash /mnt/c/path/to/OpenLTO/tools/build-linux.sh
# The .deb is for the Ubuntu it's built on and newer ones. The programs in the .tar.gz are the same.
set -euo pipefail
source "$HOME/.cargo/env" 2>/dev/null || true
here="$(cd "$(dirname "$0")/.." && pwd)"
# Outside the home folder, because Tauri puts the name of the folder in the program. Everybody can write in /var/tmp, so this
# makes sure that nobody else made it first.
copy="/var/tmp/openlto-build-$(id -u)"
mkdir -p "$here/dist"
mkdir -m 700 "$copy" 2>/dev/null || true
if [ -L "$copy" ] || [ ! -d "$copy" ] || [ ! -O "$copy" ]; then echo "$copy belongs to somebody else." >&2; exit 1; fi
chmod 700 "$copy"
rsync -a --chmod=u+rwX --delete --exclude target --exclude /crates/app/gen --exclude target-lint --exclude .git --exclude .secrets --exclude dist --exclude docs --exclude '*.vtape' "$here/" "$copy/"
cd "$copy"
# Folder names from this computer stay out of the programs.
export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$HOME=home"$'\x1f'"--remap-path-prefix=$copy=openlto"
export OPENLTO_BUILT="$(date +%F)"
nice -n 19 cargo build --release --locked -p openlto-app -p openlto-cli
if grep -aqF "$HOME/" target/release/openlto-window target/release/openlto; then echo "The programs still have your home folder in them." >&2; exit 1; fi
version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
root="$work/openlto_${version}_amd64"
install -Dm755 target/release/openlto-window "$root/usr/bin/openlto-window"
install -Dm755 target/release/openlto "$root/usr/bin/openlto"
# Readable for everybody, whatever this computer's habits are.
(cd packaging/linux && find usr -type f) | while read -r file; do install -Dm644 "packaging/linux/$file" "$root/$file"; done
install -Dm644 LICENSE "$root/usr/share/doc/openlto/copyright"
python3 tools/licenses.py x86_64-unknown-linux-gnu "$root/usr/share/doc/openlto/LICENSES-OF-LIBRARIES.txt"
install -Dm644 crates/app/icons/icon.png "$root/usr/share/icons/hicolor/256x256/apps/com.openlto.app.png"
sed -i "s/@VERSION@/$version/;s/@DATE@/$OPENLTO_BUILT/" "$root/usr/share/metainfo/com.openlto.app.metainfo.xml"
if command -v desktop-file-validate > /dev/null; then desktop-file-validate "$root/usr/share/applications/com.openlto.app.desktop"; fi
if command -v appstreamcli > /dev/null; then appstreamcli validate --no-net "$root/usr/share/metainfo/com.openlto.app.metainfo.xml"; fi

# What the programs need, as the system's own packages. The library for the icon next to the clock is only looked for while
# OpenLTO runs, so it isn't found this way.
mkdir -p "$work/debian" && printf 'Source: openlto\n\nPackage: openlto\nArchitecture: amd64\n' > "$work/debian/control"
needs="$(cd "$work" && dpkg-shlibdeps -O "$root/usr/bin/openlto-window" "$root/usr/bin/openlto" 2>"$work/needs.log" | sed -n 's/^shlibs:Depends=//p')" || true
if [ -z "$needs" ]; then echo "It's not clear what the programs need:" >&2; cat "$work/needs.log" >&2; exit 1; fi
tar -C "$work" -czf "$here/dist/OpenLTO-$version-linux-x86_64.tar.gz" --owner=0 --group=0 --transform "s,^openlto_${version}_amd64,OpenLTO-$version," "openlto_${version}_amd64"

mkdir -p "$root/DEBIAN"
cat > "$root/DEBIAN/control" <<END
Package: openlto
Version: $version+${OPENLTO_BUILT//-/}
Architecture: amd64
Maintainer: OpenLTO <openlto@localhost>
Homepage: https://github.com/russellmm/OpenLTO
Installed-Size: $(du -sk --exclude=DEBIAN "$root" | cut -f1)
Depends: $needs, libayatana-appindicator3-1
Recommends: libnotify-bin, pkexec
Section: utils
Priority: optional
Description: Back up to LTO tape and restore from it
 OpenLTO backs up folders to LTO tapes, checks them, and restores files.
 Its tapes use LTFS, the open standard, so other programs can read them too.
END
# People at the computer may use the tape drive from now on, also one that's connected already.
cat > "$root/DEBIAN/postinst" <<'END'
#!/bin/sh
set -e
if [ "$1" = configure ] && command -v udevadm > /dev/null; then
    udevadm control --reload || true
    udevadm trigger --subsystem-match=scsi_generic --action=change || true
fi
END
# And not anymore once it's gone.
cat > "$root/DEBIAN/postrm" <<'END'
#!/bin/sh
set -e
if [ "$1" = remove ] && command -v udevadm > /dev/null; then
    udevadm control --reload || true
    udevadm trigger --subsystem-match=scsi_generic --action=change || true
fi
END
chmod 755 "$root/DEBIAN/postinst" "$root/DEBIAN/postrm" "$root/DEBIAN"
fakeroot dpkg-deb --build "$root" "$here/dist/openlto_${version}_amd64.deb" > /dev/null
echo "needs: $needs"
ls -la "$here/dist"
