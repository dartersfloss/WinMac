#!/bin/sh
# game-app.sh <wine> <name>: makes (or refreshes) target/<name>.app, a bundle that
# Wine's loader runs from, and prints the loader inside it. The title's process
# then belongs to an app with its own name, Dock icon and bundle identifier
# (local.winmac.game), so macOS, the app switcher and accessibility permission
# lists (screen recording, assistive control) treat it as an application rather
# than the bare `wine` binary.
#
# How Wine finds itself from inside a bundle: the loader opens ntdll.so beside
# its own path (loader/main.c), and ntdll takes every other path from the
# folder ntdll.so is in (dlls/ntdll/unix/loader.c, init_paths). So
# Contents/MacOS holds hard links to everything in lib/wine/x86_64-unix (hard
# links, not symbolic ones: ntdll resolves its own path, and new processes run
# the loader beside ntdll), Contents/MacOS/x86_64-windows and x86_64-unix point
# at the real folders, and the bundle's top level links to bin/, share/ and the
# contents of lib/, where the relative paths from Contents/MacOS land
# (../../bin, ../../share/wine, the libraries' @loader_path/../..).
# LSUIElement keeps Wine's helper processes (explorer.exe /desktop) out of the
# Dock; Wine makes a process a regular app when it shows its first window.
set -e
wine=$1
name=${2:-WinMac Game}
case "$name" in
    */*|.*|'') echo "game-app.sh: not a bundle name: $name" >&2; exit 1 ;;
esac
cd "$(dirname "$0")/../.."
root=$PWD
prefix=$(cd "$(dirname "$wine")/.." && pwd)
unix="$prefix/lib/wine/x86_64-unix"
[ -f "$unix/ntdll.so" ] || { echo "game-app.sh: no ntdll.so in $unix" >&2; exit 1; }
app="$root/target/$name.app"
macos="$app/Contents/MacOS"
# Rebuild when the loader or ntdll changed (a Wine rebuild or another toolkit
# copied in), or when the bundle is missing.
fresh=1
for f in wine ntdll.so; do
    [ -f "$macos/$f" ] && [ "$(stat -f %i "$macos/$f")" = "$(stat -f %i "$unix/$f")" ] || fresh=0
done
[ "$(readlink "$macos/x86_64-unix" 2>/dev/null)" = "$unix" ] || fresh=0
if [ $fresh = 0 ]; then
    rm -rf "$app"
    mkdir -p "$macos" "$app/Contents/Resources"
    for f in "$unix"/*; do
        ln "$f" "$macos/"
    done
    ln -s "$prefix/lib/wine/x86_64-windows" "$macos/x86_64-windows"
    ln -s "$unix" "$macos/x86_64-unix"
    for f in "$prefix"/lib/*; do
        ln -s "$f" "$app/"
    done
    ln -s "$prefix/bin" "$app/bin"
    ln -s "$prefix/share" "$app/share"
fi
icon=
if [ -f "$root/WinMac.app/Contents/Resources/WinMac.icns" ]; then
    cp "$root/WinMac.app/Contents/Resources/WinMac.icns" "$app/Contents/Resources/game.icns"
    icon='<key>CFBundleIconFile</key><string>game</string>'
fi
xml_name=$(printf '%s' "$name" | sed 's/&/\&amp;/g; s/</\&lt;/g; s/>/\&gt;/g')
cat > "$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>wine</string>
<key>CFBundleIdentifier</key><string>local.winmac.game</string>
<key>CFBundleName</key><string>$xml_name</string>
<key>CFBundleDisplayName</key><string>$xml_name</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>LSApplicationCategoryType</key><string>public.app-category.games</string>
<key>LSUIElement</key><true/>
<key>NSHighResolutionCapable</key><true/>
$icon
</dict></plist>
EOF
printf '%s\n' "$macos/wine"
