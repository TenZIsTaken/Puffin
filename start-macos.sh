#!/bin/bash
set -euo pipefail
umask 077
export PUFFIN_CWD="$PWD"
export PUFFIN_LAUNCHER_TOOLS="${PUFFIN_TOOLS:-}"
source "$(dirname "$0")/tools/macos/toolchain.sh"
case "${1:-}" in
    build-launcher) shift; exec /bin/bash "$ROOT/tools/macos/launcher.sh" build "$@" ;;
    launcher)
        shift
        if [[ $# -eq 0 ]]; then
            exec /bin/bash "$ROOT/tools/macos/launcher.sh" open
        fi
        # Keep a fixed-save test launch separate from any normal app instance.
        if [[ "$1" != --reference-save || ( $# -ne 2 && ( $# -ne 4 || "${3:-}" != --input-script || -z "${4:-}" ) ) ]]; then
            echo 'Usage: ./start-macos.sh launcher [--reference-save NAME [--input-script FILE]]' >&2
            exit 2
        fi
        if [[ $# -eq 4 && "$4" != /* ]]; then
            set -- "$1" "$2" "$3" "$PUFFIN_CWD/$4"
        fi
        exec "$ROOT/target/macos/Puffin.app/Contents/MacOS/larp-launcher" "$@"
        ;;
esac
exec /usr/bin/python3 -B "$ROOT/tools/macos/puffin.py" "$@"
