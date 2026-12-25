#!/usr/bin/env bash
# Opens OpenLTO's window on an invisible screen for a few seconds, to see that it starts. Run check-linux.sh first, which builds it.
#   wsl -d Ubuntu -- bash /mnt/c/path/to/OpenLTO/tools/picture-linux-window.sh /mnt/c/some/folder/picture.xwd
# The picture is in the xwd format: a header (its size is the first big-endian number), a color map of 12 bytes per entry, then BGRX.
set -u; cd ~/openlto-build; d=$(mktemp -d ~/window-check.XXXXXX); mkdir $d/fb $d/data
Xvfb :77 -screen 0 1280x860x24 -fbdir $d/fb > /dev/null 2>&1 & x=$!; sleep 1
DISPLAY=:77 WAYLAND_DISPLAY= GDK_BACKEND=x11 OPENLTO_DATA=$d/data timeout 14 dbus-run-session target/debug/openlto-window > $d/log 2>&1 & w=$!
sleep 11; cp $d/fb/Xvfb_screen0 "$1"; wait $w; echo "ended with $? (124 = still running when I stopped it)"; head -5 $d/log; ls $d/data
kill $x; rm -rf "$d"
