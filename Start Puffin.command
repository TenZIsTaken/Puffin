#!/bin/bash
# Use the native launcher when built. Preserve the CLI-only installation.
set -eu
cd "$(dirname "$0")"
if [[ -x target/macos/Puffin.app/Contents/MacOS/larp-launcher ]]; then
    exec ./start-macos.sh launcher
fi
exec ./start-macos.sh play
