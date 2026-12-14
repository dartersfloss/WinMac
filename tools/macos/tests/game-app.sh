#!/bin/sh
# Check the bundle tools/macos/game-app.sh makes for WINMAC_APP=1, on a stand-in
# Wine prefix, without running Wine.
set -eu
root="$(cd "$(dirname "$0")/../../.." && pwd)"
fixture="$(cd "$(mktemp -d "${TMPDIR:-/tmp}/winmac-game-app.XXXXXX")" && pwd)"
trap 'rm -rf "$fixture"' EXIT
prefix="$fixture/target/wine-cx"
unix="$prefix/lib/wine/x86_64-unix"
mkdir -p "$fixture/tools/macos" "$prefix/bin" "$prefix/share/wine" "$unix" \
    "$prefix/lib/wine/x86_64-windows" "$prefix/lib/external"
cp "$root/tools/macos/game-app.sh" "$fixture/tools/macos/"
touch "$prefix/bin/wine" "$unix/wine" "$unix/ntdll.so" "$unix/ws2_32.so"

make() { sh "$fixture/tools/macos/game-app.sh" "$prefix/bin/wine" "$1"; }
inode() { stat -f %i "$1"; }

app="$fixture/target/Test & Game.app"
test "$(make 'Test & Game')" = "$app/Contents/MacOS/wine"
for f in wine ntdll.so ws2_32.so; do
    test "$(inode "$app/Contents/MacOS/$f")" = "$(inode "$unix/$f")"
done
test "$(readlink "$app/Contents/MacOS/x86_64-unix")" = "$unix"
test "$(readlink "$app/Contents/MacOS/x86_64-windows")" = "$prefix/lib/wine/x86_64-windows"
for f in bin share wine external; do test -L "$app/$f"; done
plutil -lint -s "$app/Contents/Info.plist"
test "$(plutil -extract CFBundleName raw "$app/Contents/Info.plist")" = 'Test & Game'
test "$(plutil -extract CFBundleIdentifier raw "$app/Contents/Info.plist")" = local.winmac.game
test "$(plutil -extract LSUIElement raw "$app/Contents/Info.plist")" = true

# An unchanged Wine keeps the bundle; a rebuilt ntdll.so replaces it.
touch "$app/Contents/MacOS/kept"
make 'Test & Game' > /dev/null
test -f "$app/Contents/MacOS/kept"
rm "$unix/ntdll.so"; touch "$unix/ntdll.so"
make 'Test & Game' > /dev/null
test ! -e "$app/Contents/MacOS/kept"
test "$(inode "$app/Contents/MacOS/ntdll.so")" = "$(inode "$unix/ntdll.so")"

for bad in ../x .hidden a/b; do
    if make "$bad" 2> /dev/null; then echo "accepted bundle name: $bad" >&2; exit 1; fi
done
printf '%s\n' 'Game app: bundle made, kept and refreshed'
