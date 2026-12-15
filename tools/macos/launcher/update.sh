#!/bin/bash
# Called with a verified release ZIP. Stage builds before touching the live install.
set -euo pipefail
export PATH=/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin
cd "$1"
zip=$2
tag=$3
fail() { echo "$*" >&2; exit 1; }
[[ -f .winmac-root && -x setup.sh && -d WinMac.app && ! -L WinMac.app ]] ||
    fail "Keep WinMac.app in its original writable WinMac folder."
[[ $tag =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail "Invalid release tag."
mkdir .winmac-update || fail "Check folder permissions and any unfinished .winmac-update folder."
work="$PWD/.winmac-update"
backup="$work/previous"
moved=()
installed=()
finished=no
cleanup() {
    set +eu
    if [[ $finished != yes ]]; then
        for path in "${installed[@]}"; do
            mv "$path" "$stage/$path" || return 1
        done
        for path in "${moved[@]}"; do
            mv "$backup/$path" "$path" || return 1
        done
    fi
    rm -rf "$work"
}
trap cleanup EXIT
mkdir -p "$backup/target"
ditto -x -k "$zip" "$work"
stage="$work/WinMac"
app="$stage/WinMac.app"
[[ -f $stage/.winmac-root && -x $stage/setup.sh && -x $stage/tools/macos/repro-native.sh &&
   $(plutil -extract CFBundleShortVersionString raw "$app/Contents/Info.plist") == "${tag#v}" &&
   $(plutil -extract CFBundleIdentifier raw "$app/Contents/Info.plist") == com.sahib453.winmac.launcher ]] ||
    fail "The release is incomplete or has the wrong version."
codesign --verify --strict "$app"
paths=(WinMac.app)
if [[ -e .git ]]; then
    changes=$(git status --porcelain --untracked-files=no)
    [[ -z $changes ]] ||
        fail "Commit or stash your changes before updating."
    git fetch --no-tags https://github.com/sahib453/WinMac.git "refs/tags/$tag"
    commit=$(git rev-parse 'FETCH_HEAD^{commit}')
    git merge-base --is-ancestor HEAD "$commit" || fail "This checkout has diverged. Update it manually."
else
    shopt -s dotglob nullglob
    for entry in "$stage"/*; do
        case ${entry##*/} in
            WinMac.app) continue ;;
            target|bench-logs|winmac.toml|.git|.winmac-update|.winmac-backup-*) fail "Unexpected release contents." ;;
        esac
        paths+=("${entry##*/}")
    done
fi
if [[ -d target/metal ]]; then
    [[ ! -L target && ! -L target/metal ]] || fail "Update the linked Metal bridge manually."
    mkdir "$stage/target"
    (cd "$stage" && sh tools/macos/metal-bridge.sh target/metal "$(command -v x86_64-w64-mingw32-gcc)")
    for arch in x86_64-unix x86_64-windows; do
        [[ ! -L target/metal/$arch ]] || fail "Update the linked Metal bridge manually."
        mkdir -p "$backup/target/metal/$arch" "target/metal/$arch"
    done
    paths+=(target/metal/x86_64-unix/winmac_metal.so target/metal/x86_64-windows/winmac_metal.dll)
fi
# The optional FSR 4 bridge, where it is installed: built again from the new sources against the same runtime
# folder. If it cannot be built the update goes on, and the launcher offers to install FSR 4 again.
fsr="$HOME/Library/Application Support/fsr4-native-macos"
if [[ ! -L target && ! -L target/metal-fsr4 &&
      ! -L target/metal-fsr4/x86_64-unix && ! -L target/metal-fsr4/x86_64-windows &&
      -s target/metal-fsr4/x86_64-windows/winmac_metal.dll && -d $fsr/src ]]; then
    mkdir -p "$stage/target"
    if (cd "$stage" && WINMAC_FSR4_ROOT="$fsr" WINMAC_BUILD_FSR4=1 sh tools/macos/metal-bridge.sh target/metal-fsr4 \
            "$(command -v x86_64-w64-mingw32-gcc)") >/dev/null 2>&1; then
        mkdir -p "$backup/target/metal-fsr4/x86_64-unix" "$backup/target/metal-fsr4/x86_64-windows" target/metal-fsr4/x86_64-unix
        paths+=(target/metal-fsr4/x86_64-unix/winmac_metal.so target/metal-fsr4/x86_64-windows/winmac_metal.dll)
    else
        echo "The FSR 4 bridge was not rebuilt. Install FSR 4 again from System." >&2
    fi
fi
# The optional Native ARM64 Metal bridge, where it is installed: rebuilt from the new sources if llvm-mingw is present.
if [[ -s target/metal-arm64/aarch64-windows/winmac_metal.dll && ! -L target/metal-arm64 &&
      ! -L target/metal-arm64/aarch64-unix && ! -L target/metal-arm64/aarch64-windows ]]; then
    arm64_cc=""
    for cand in target/llvm-mingw/bin/arm64ec-w64-mingw32-clang \
                "$HOME/Library/Caches/winmac-macos-arm64/target/llvm-mingw/bin/arm64ec-w64-mingw32-clang"; do
        [[ -x $cand ]] && { arm64_cc="$cand"; break; }
    done
    if [[ -n $arm64_cc ]]; then
        mkdir -p "$stage/target"
        if (cd "$stage" && WINMAC_BRIDGE_ARCH=arm64 sh tools/macos/metal-bridge.sh target/metal-arm64 "$arm64_cc") >/dev/null 2>&1; then
            mkdir -p "$backup/target/metal-arm64/aarch64-unix" "$backup/target/metal-arm64/aarch64-windows" \
                     target/metal-arm64/aarch64-unix target/metal-arm64/aarch64-windows
            paths+=(target/metal-arm64/aarch64-unix/winmac_metal.so target/metal-arm64/aarch64-windows/winmac_metal.dll)
        else
            echo "The ARM64 Metal bridge was not rebuilt. Re-run ARM64 setup from System." >&2
        fi
    fi
    if [[ -s target/metal-arm64-fsr4/aarch64-windows/winmac_metal.dll && -d $fsr/src && -n $arm64_cc &&
          ! -L target/metal-arm64-fsr4 && ! -L target/metal-arm64-fsr4/aarch64-unix &&
          ! -L target/metal-arm64-fsr4/aarch64-windows ]]; then
        mkdir -p "$stage/target"
        if (cd "$stage" && WINMAC_BRIDGE_ARCH=arm64 WINMAC_FSR4_ROOT="$fsr" WINMAC_BUILD_FSR4=1 \
                sh tools/macos/metal-bridge.sh target/metal-arm64-fsr4 "$arm64_cc") >/dev/null 2>&1; then
            mkdir -p "$backup/target/metal-arm64-fsr4/aarch64-unix" "$backup/target/metal-arm64-fsr4/aarch64-windows" \
                     target/metal-arm64-fsr4/aarch64-unix target/metal-arm64-fsr4/aarch64-windows
            paths+=(target/metal-arm64-fsr4/aarch64-unix/winmac_metal.so target/metal-arm64-fsr4/aarch64-windows/winmac_metal.dll)
        else
            echo "The ARM64 FSR 4 bridge was not rebuilt. Install FSR 4 again from System." >&2
        fi
    fi
fi
for path in "${paths[@]}"; do
    if [[ -e $path || -L $path ]]; then
        mv "$path" "$backup/$path"
        moved+=("$path")
    fi
    mv "$stage/$path" "$path"
    installed+=("$path")
done
if [[ -e .git ]]; then
    git merge --ff-only --no-overwrite-ignore "$commit"
else
    # Preserve local edits inside replaced source directories.
    saved=$(mktemp -d "$PWD/.winmac-backup-XXXXXX")
    mv "$backup" "$saved/files"
fi
finished=yes
