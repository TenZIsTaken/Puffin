#!/bin/bash
# Local Apple Silicon launcher. Only the launcher is native, the game uses start-macos.sh.
set -euo pipefail
source "$(dirname "$0")/toolchain.sh"
unset TARGET CARGO_BUILD_TARGET
app="$ROOT/target/macos/Puffin.app"
contents="$app/Contents"

case "${1:-}" in
    open)
        if [[ ! -x "$contents/MacOS/larp-launcher" ]]; then
            echo "Missing $app. Run ./start-macos.sh build-launcher first." >&2
            exit 1
        fi
        # A running Finder instance may belong to a different profile.
        if [[ -n "${PUFFIN_HOME:-}${PUFFIN_LAUNCHER_TOOLS:-}${PUFFIN_REFERENCE_ROOT:-}" ]]; then
            exec "$contents/MacOS/larp-launcher"
        fi
        exec /usr/bin/open "$app"
        ;;
    build) ;;
    *) echo "Usage: $0 {build|open}" >&2; exit 2 ;;
esac

cd "$ROOT/launcher"
pnpm install --frozen-lockfile
pnpm build
if [[ ! -f dist/mac.html ]]; then
    echo "The frontend build did not produce dist/mac.html." >&2
    exit 1
fi

# The launcher workspace enables Tauri's custom-protocol feature, so even
# this lightweight debug build embeds dist and needs no development server.
cd src-tauri
CARGO_PROFILE_DEV_DEBUG=0 cargo build --locked --target-dir target
/usr/bin/lipo target/debug/larp-launcher -verify_arch arm64

mkdir -p "$contents/MacOS" "$contents/Resources"
/usr/bin/install -m 755 target/debug/larp-launcher "$contents/MacOS/larp-launcher"
/usr/bin/install -m 644 icons/icon.icns "$contents/Resources/icon.icns"
version=$(/usr/bin/plutil -extract version raw -o - tauri.conf.json)
identifier=$(/usr/bin/plutil -extract identifier raw -o - tauri.conf.json)
cat > "$contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key><string>larp-launcher</string>
    <key>CFBundleIdentifier</key><string>$identifier</string>
    <key>CFBundleName</key><string>Puffin</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleIconFile</key><string>icon.icns</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSRemovableVolumesUsageDescription</key><string>Puffin reads the local runner and game files from your external drive to verify and launch the game.</string>
</dict>
</plist>
EOF
/usr/bin/codesign --force --sign - --timestamp=none "$app"
/usr/bin/codesign --verify --strict "$app"
echo "Built $app"
