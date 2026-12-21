#!/bin/sh
# game-app.sh <wine> <name> [<game folder>]: makes (or refreshes) the app that WINMAC_APP=1 runs the title from, and prints the Wine
# loader to start. The title's process then belongs to an app of its own name, marked as a game. macOS turns Game
# Mode on for it in full screen, which it does not do for the bare `wine` binary, and the app switcher and permission
# lists (screen recording, assistive control) treat it as an application.
#
# Rosetta Wine: target/<name>.app, with its own bundle identifier (local.winmac.game) and Dock icon. The loader opens
# ntdll.so beside its own path (loader/main.c), and ntdll takes every other path from the folder ntdll.so is in
# (dlls/ntdll/unix/loader.c, init_paths). So Contents/MacOS holds hard links to everything in lib/wine/x86_64-unix
# (hard links, not symbolic ones: ntdll resolves its own path, and new processes run the loader beside ntdll),
# Contents/MacOS also links to every folder of lib/wine (x86_64-windows, x86_64-unix, i386-windows where Wine has it),
# and the bundle's top level links to bin/, share/ and the contents of lib/, where the relative paths from
# Contents/MacOS land (../../bin, ../../share/wine, the libraries' @loader_path/../..).
#
# Native ARM64 Wine: its loader is already an app (lib/wine/aarch64-unix/wine.app), signed with a provisioning profile
# that macOS checks, so it cannot be signed again or renamed. CrossOver Preview's has no Info.plist file, its signature
# covers none, and the one compiled into it does not say it is a game. target/game-app-arm64 is then a stand-in for
# Wine's folder: hard links to the loader folder, links to the rest, and a copy of wine.app with an Info.plist added. It
# keeps the bundle identifier the loader is signed with. The installed Wine is not changed, and a copy whose signature
# is not valid is not used. A loader with an Info.plist file (the one fetch-arm64-loader.sh gets, or one signed by
# build-wine-arm64.sh) cannot be given another: it is started as it is if it names a games category, else refused.
#
# The icon is the game's own: the logo its MicrosoftGame.Config names, read from the player's folder at each start, or
# the image WINMAC_APP_ICON names. It is set as Finder's Get Info window sets one, beside the bundle's Contents, which
# leaves the signature valid (codesign --verify; only --strict objects to it).
#
# LSUIElement keeps Wine's helper processes (explorer.exe /desktop) out of the Dock; Wine makes a process a regular
# app when it shows its first window. Nothing here deletes a folder: files that differ from Wine's are replaced.
set -e
wine=$1
name=${2:-WinMac Game}
game=${3:-}
case "$name" in
    */*|.*|'') echo "game-app.sh: not a bundle name: $name" >&2; exit 1 ;;
esac
cd "$(dirname "$0")/../.."
root=$PWD
prefix=$(cd "$(dirname "$wine")/.." && pwd -P)

# Every start looks at every file, so a Wine rebuilt, signed again or copied in is taken over whole. A Wine on another
# volume cannot be hard-linked: its files are copied, and put in place by a rename.
copy() {
    cmp -s "$1" "$2" && return
    cp -p "$1" "$2.new"
    mv -f "$2.new" "$2"
}
mirror() {
    [ "$1" -ef "$2" ] || ln -f "$1" "$2" 2>/dev/null || copy "$1" "$2"
}
mirror_files() {
    for f in "$1"/*; do
        [ ! -f "$f" ] || mirror "$f" "$2/${f##*/}"
    done
}
link() {
    [ "$(readlink "$2" 2>/dev/null)" = "$1" ] || ln -sfn "$1" "$2"
}
# link_entries <folder> <into> <names to leave out>
link_entries() {
    for f in "$1"/*; do
        case " $3 " in *" ${f##*/} "*) ;; *) link "$f" "$2/${f##*/}" ;; esac
    done
}
# write_plist <Contents folder> <bundle identifier> <more keys>
write_plist() {
    xml_name=$(printf '%s' "$name" | sed 's/&/\&amp;/g; s/</\&lt;/g; s/>/\&gt;/g')
    cat > "$1/Info.plist.new" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>wine</string>
<key>CFBundleIdentifier</key><string>$2</string>
<key>CFBundleName</key><string>$xml_name</string>
<key>CFBundleDisplayName</key><string>$xml_name</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>LSApplicationCategoryType</key><string>public.app-category.games</string>
<key>LSSupportsGameMode</key><true/>
<key>LSUIElement</key><true/>
<key>NSHighResolutionCapable</key><true/>
<key>NSPrincipalClass</key><string>WineApplication</string>
$3
</dict></plist>
PLIST
    mv -f "$1/Info.plist.new" "$1/Info.plist"
}

# set_icon <app>: without an image, or if it cannot be read, the app keeps the icon it has.
set_icon() {
    image=${WINMAC_APP_ICON:-}
    if [ -z "$image" ] && [ -f "$game/MicrosoftGame.Config" ]; then
        image=$(sed -n 's/.*Square480x480Logo="\([^"]*\)".*/\1/p' "$game/MicrosoftGame.Config" | head -n 1 | tr '\\' '/')
        [ -z "$image" ] || image="$game/$image"
    fi
    [ -n "$image" ] || return 0
    osascript -l JavaScript - "$image" "$1" >/dev/null 2>&1 <<'JS' || echo "game-app.sh: could not use $image as the icon" >&2
ObjC.import('AppKit')
function run(args) {
    const image = $.NSImage.alloc.initWithContentsOfFile(args[0])
    if (image.isNil()) throw 'not an image'
    // A rounded tile with the margin of a Mac icon.
    const icon = $.NSImage.alloc.initWithSize($.NSMakeSize(512, 512))
    const tile = $.NSMakeRect(50, 50, 412, 412)
    icon.lockFocus
    $.NSBezierPath.bezierPathWithRoundedRectXRadiusYRadius(tile, 92, 92).addClip
    image.drawInRectFromRectOperationFraction(tile, $.NSZeroRect, $.NSCompositingOperationSourceOver, 1)
    icon.unlockFocus
    if (!$.NSWorkspace.sharedWorkspace.setIconForFileOptions(icon, args[1], 0)) throw 'not set'
}
JS
}

if [ -d "$prefix/lib/wine/aarch64-unix/wine.app" ]; then
    unix="$prefix/lib/wine/aarch64-unix"
    signed="$unix/wine.app"
    if [ -e "$signed/Contents/Info.plist" ]; then
        case "$(plutil -extract LSApplicationCategoryType raw "$signed/Contents/Info.plist" 2>/dev/null)" in
            public.app-category.*games) printf '%s\n' "$wine"; exit 0 ;;
        esac
        echo "game-app.sh: the signature of $signed covers an Info.plist that does not say it is a game" >&2
        exit 1
    fi
    id=$(codesign -dv "$signed" 2>&1 | sed -n 's/^Identifier=//p')
    [ -n "$id" ] || { echo "game-app.sh: $signed is not signed" >&2; exit 1; }
    out="$root/target/game-app-arm64"
    app="$out/lib/wine/aarch64-unix/wine.app"
    mkdir -p "$out/bin" "$app/Contents/MacOS" "$app/Contents/_CodeSignature"
    link_entries "$prefix" "$out" 'bin lib'
    link_entries "$prefix/bin" "$out/bin" wine
    mirror "$prefix/bin/wine" "$out/bin/wine"
    link_entries "$prefix/lib" "$out/lib" wine
    link_entries "$prefix/lib/wine" "$out/lib/wine" aarch64-unix
    mirror_files "$unix" "$out/lib/wine/aarch64-unix"
    for f in MacOS/wine _CodeSignature/CodeResources embedded.provisionprofile; do
        [ ! -f "$signed/Contents/$f" ] || copy "$signed/Contents/$f" "$app/Contents/$f"
    done
    write_plist "$app/Contents" "$id" ''
    set_icon "$app"
    codesign --verify "$app" || { echo "game-app.sh: the signature of $app is not valid" >&2; exit 1; }
    printf '%s\n' "$out/bin/wine"
    exit 0
fi

unix="$prefix/lib/wine/x86_64-unix"
[ -f "$unix/ntdll.so" ] || { echo "game-app.sh: no ntdll.so in $unix" >&2; exit 1; }
app="$root/target/$name.app"
macos="$app/Contents/MacOS"
mkdir -p "$macos" "$app/Contents/Resources"
mirror_files "$unix" "$macos"
link_entries "$prefix/lib/wine" "$macos" ''
link_entries "$prefix/lib" "$app" ''
link "$prefix/bin" "$app/bin"
link "$prefix/share" "$app/share"
icon=
if [ -f "$root/WinMac.app/Contents/Resources/WinMac.icns" ]; then
    cp "$root/WinMac.app/Contents/Resources/WinMac.icns" "$app/Contents/Resources/game.icns"
    icon='<key>CFBundleIconFile</key><string>game</string>'
fi
write_plist "$app/Contents" local.winmac.game "$icon"
set_icon "$app"
printf '%s\n' "$macos/wine"
