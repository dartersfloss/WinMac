#!/bin/sh
# Check the apps tools/macos/game-app.sh makes for WINMAC_APP=1, on stand-in Rosetta and native ARM64 Wine prefixes,
# without running Wine.
set -eu
root="$(cd "$(dirname "$0")/../../.." && pwd)"
fixture="$(cd "$(mktemp -d "${TMPDIR:-/tmp}/winmac-game-app.XXXXXX")" && pwd -P)"
trap 'rm -rf "$fixture"' EXIT
mkdir -p "$fixture/tools/macos"
cp "$root/tools/macos/game-app.sh" "$fixture/tools/macos/"

# A game folder with a logo: a plain square made here.
game="$fixture/A game"
mkdir "$game"
printf '<Game><ShellVisuals Square150x150Logo="small.png" Square480x480Logo="logo.png"/></Game>\n' > "$game/MicrosoftGame.Config"
printf 'P3 2 2 255 255 0 0 0 255 0 0 0 255 255 255 0\n' > "$fixture/logo.ppm"
sips -s format png "$fixture/logo.ppm" --out "$game/logo.png" > /dev/null
icon="$(printf 'Icon\r')"

make() { sh "$fixture/tools/macos/game-app.sh" "$prefix/bin/wine" "$1" "$game"; }
inode() { stat -f %i "$1"; }
same() { test "$(inode "$1")" = "$(inode "$2")"; }
key() { plutil -extract "$2" raw "$1/Contents/Info.plist"; }
is_game() {
    plutil -lint -s "$1/Contents/Info.plist"
    test "$(key "$1" CFBundleName)" = 'Test & Game'
    test "$(key "$1" LSApplicationCategoryType)" = public.app-category.games
    test "$(key "$1" LSSupportsGameMode)" = true
    test "$(key "$1" LSUIElement)" = true
}

# Rosetta Wine: target/<name>.app.
prefix="$fixture/target/wine-cx"
unix="$prefix/lib/wine/x86_64-unix"
mkdir -p "$prefix/bin" "$prefix/share/wine" "$unix" "$prefix/lib/wine/x86_64-windows" "$prefix/lib/wine/i386-windows" \
    "$prefix/lib/external"
touch "$prefix/bin/wine"
for f in wine wine-preloader ntdll.so ws2_32.so; do echo "$f" > "$unix/$f"; done
app="$fixture/target/Test & Game.app"
test "$(make 'Test & Game')" = "$app/Contents/MacOS/wine"
for f in wine wine-preloader ntdll.so ws2_32.so; do same "$app/Contents/MacOS/$f" "$unix/$f"; done
for f in x86_64-unix x86_64-windows i386-windows; do
    test "$(readlink "$app/Contents/MacOS/$f")" = "$prefix/lib/wine/$f"
done
for f in bin share wine external; do test -L "$app/$f"; done
is_game "$app"
test "$(key "$app" CFBundleIdentifier)" = local.winmac.game
test -f "$app/$icon"

# Any one file replaced in Wine is taken over; the links stay links.
rm "$unix/wine-preloader"; echo signed > "$unix/wine-preloader"
make 'Test & Game' > /dev/null
for f in wine wine-preloader ntdll.so ws2_32.so; do same "$app/Contents/MacOS/$f" "$unix/$f"; done
test "$(readlink "$app/bin")" = "$prefix/bin"
test ! -e "$prefix/bin/bin"

# Where a hard link cannot be made (Wine on another volume), the files are copied and kept up to date.
mkdir "$fixture/stub"
printf '#!/bin/sh\n[ "$1" = -sfn ] || exit 1\nexec /bin/ln "$@"\n' > "$fixture/stub/ln"
chmod +x "$fixture/stub/ln"
(
    PATH="$fixture/stub:$PATH"
    make Copied > /dev/null
    copied="$fixture/target/Copied.app/Contents/MacOS"
    cmp "$copied/ntdll.so" "$unix/ntdll.so"
    if same "$copied/ntdll.so" "$unix/ntdll.so"; then echo "expected a copy" >&2; exit 1; fi
    echo rebuilt > "$unix/ntdll.so"
    make Copied > /dev/null
    cmp "$copied/ntdll.so" "$unix/ntdll.so"
)

for bad in ../x .hidden a/b; do
    if make "$bad" 2> /dev/null; then echo "accepted bundle name: $bad" >&2; exit 1; fi
done

# Native ARM64 Wine: target/game-app-arm64, on a loader signed as the real one is, with no Info.plist beside it.
prefix="$fixture/target/wine-arm64"
unix="$prefix/lib/wine/aarch64-unix"
signed="$unix/wine.app"
mkdir -p "$prefix/bin" "$prefix/share/wine" "$signed/Contents/MacOS" "$prefix/lib/wine/aarch64-windows" "$prefix/lib/external"
echo wine > "$prefix/bin/wine"; echo server > "$prefix/bin/wineserver"; echo ntdll > "$unix/ntdll.so"
cat > "$fixture/loader.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>CFBundleExecutable</key><string>wine</string>
<key>CFBundleIdentifier</key><string>test.loader</string><key>CFBundlePackageType</key><string>APPL</string></dict></plist>
PLIST
echo 'int main(void) { return 0; }' > "$fixture/loader.c"
cc -o "$signed/Contents/MacOS/wine" "$fixture/loader.c" -Wl,-sectcreate,__TEXT,__info_plist,"$fixture/loader.plist"
echo profile > "$signed/Contents/embedded.provisionprofile"
codesign -f -s - -i test.loader "$signed" 2> /dev/null
codesign --verify --strict "$signed"
out="$fixture/target/game-app-arm64"
app="$out/lib/wine/aarch64-unix/wine.app"
test "$(make 'Test & Game')" = "$out/bin/wine"
same "$out/bin/wine" "$prefix/bin/wine"
same "$out/lib/wine/aarch64-unix/ntdll.so" "$unix/ntdll.so"
for f in share bin/wineserver lib/external lib/wine/aarch64-windows; do test "$(readlink "$out/$f")" = "$prefix/$f"; done
for f in bin lib lib/wine lib/wine/aarch64-unix; do test ! -L "$out/$f"; done
for f in bin/bin lib/lib lib/wine/wine lib/wine/aarch64-unix/aarch64-unix; do test ! -L "$out/$f"; done
is_game "$app"
test "$(key "$app" CFBundleIdentifier)" = test.loader
test -f "$app/$icon"
codesign --verify "$app"
test ! -e "$signed/Contents/Info.plist"
make 'Test & Game' > /dev/null

# No game folder, or a logo that is not an image: the app is made all the same.
sh "$fixture/tools/macos/game-app.sh" "$prefix/bin/wine" 'Test & Game' > /dev/null
echo 'not an image' > "$game/logo.png"
make 'Test & Game' > /dev/null 2> "$fixture/err"
grep -q 'could not use .*logo.png as the icon' "$fixture/err"

# A loader whose signature covers its own Info.plist is not changed: refused, or started as it is if it names a game.
cp "$fixture/loader.plist" "$signed/Contents/Info.plist"
if make 'Test & Game' 2> /dev/null; then echo "accepted a loader with an Info.plist" >&2; exit 1; fi
cmp "$fixture/loader.plist" "$signed/Contents/Info.plist"
plutil -insert LSApplicationCategoryType -string public.app-category.action-games "$signed/Contents/Info.plist"
test "$(make 'Test & Game')" = "$prefix/bin/wine"

printf '%s\n' 'Game app: Rosetta and ARM64 apps made and refreshed'
