#!/bin/sh
# Prototype single-source-of-truth run resolver wrapper.
# Resolves hardware policy, declarative profile, explicit env overrides, and
# coded safety fallbacks via native `winmac config --effective`, prints the
# single-line `winmac-run:` manifest, and optionally launches the title.
#
# Usage:
#   tools/macos/resolve-run.sh --dry-run [--profile <name>] [--host <spec>] [--explain] [--strict] [--format text|env|toml|json]
#   tools/macos/resolve-run.sh [--profile <name>] [--strict] <path to title executable> [winmac args...]
set -eu

REPO="$(cd "$(dirname "$0")/../.." && pwd)"
dry_run=0
profile="${WINMAC_PROFILE:-}"
legacy_set=""
host_spec=""
format="text"
explain=0
strict=0

while [ "$#" -gt 0 ]; do
    case "$1" in
        --dry-run)    dry_run=1; shift ;;
        --profile)    profile="${2:?missing value for --profile}"; shift 2 ;;
        --legacy-set) legacy_set="${2:?missing value for --legacy-set}"; shift 2 ;;
        --host)       host_spec="${2:?missing value for --host}"; shift 2 ;;
        --format)     format="${2:?missing value for --format}"; shift 2 ;;
        --explain)    explain=1; shift ;;
        --strict)     strict=1; shift ;;
        --)           shift; break ;;
        -h|--help)
            sed -n '2,9p' "$0" | sed 's/^# \{0,1\}//'
            exit 0 ;;
        *)            break ;;
    esac
done

bin="${WINMAC_BIN:-}"
if [ -z "$bin" ]; then
    if [ -x "$REPO/target/release/winmac" ]; then
        bin="$REPO/target/release/winmac"
    elif [ -x "$REPO/target/debug/winmac" ]; then
        bin="$REPO/target/debug/winmac"
    else
        (cd "$REPO" && cargo build --quiet -p winmac)
        bin="$REPO/target/debug/winmac"
    fi
fi

run_resolver() {
    _fmt="$1"
    set -- config --effective --format "$_fmt"
    [ -n "$profile" ] && set -- "$@" --profile "$profile"
    [ -n "$legacy_set" ] && set -- "$@" --legacy-set "$legacy_set"
    [ -n "$host_spec" ] && set -- "$@" --host "$host_spec"
    [ "$explain" = 1 ] && set -- "$@" --explain
    [ "$strict" = 1 ] && set -- "$@" --strict
    (cd "$REPO" && "$bin" "$@")
}

if [ "$dry_run" = 1 ] || [ "$#" -eq 0 ]; then
    exec sh -c '
        bin="$1"; repo="$2"; shift 2
        cd "$repo" && exec "$bin" "$@"
    ' _ "$bin" "$REPO" config --effective --format "$format" \
        ${profile:+--profile "$profile"} \
        ${legacy_set:+--legacy-set "$legacy_set"} \
        ${host_spec:+--host "$host_spec"} \
        $([ "$explain" = 1 ] && echo --explain) \
        $([ "$strict" = 1 ] && echo --strict)
fi

exe="$1"; shift
[ -f "$REPO/tools/macos/host-banner.sh" ] && sh "$REPO/tools/macos/host-banner.sh" "$REPO" >&2 || true

env_script=$(run_resolver env)
manifest=$(printf '%s\n' "$env_script" | sed -n '1s/^# //p')
[ -n "$manifest" ] && printf '%s\n' "$manifest" >&2

eval "$env_script"
exec "$REPO/tools/macos/winmac.sh" run --execute "$exe" --console "${WINMAC_CONSOLE:-series-s}" "$@"
