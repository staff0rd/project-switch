#!/usr/bin/env bash
set -euo pipefail

if [ -n "${WSL_DISTRO_NAME:-}" ] || grep -qi microsoft /proc/version 2>/dev/null; then
    echo "Refusing to build in WSL. Run build.ps1 from a Windows checkout." >&2
    exit 1
fi

# Detect host OS and set build target
case "$(uname)" in
    Darwin) export BUILD_TARGET=macos ;;
    *)      export BUILD_TARGET=linux ;;
esac

STAGED_DIR="bin/.staging/$BUILD_TARGET"
BIN_DIR="bin/$BUILD_TARGET"

# Selected by SHA-1 because another team's certificate has a near-identical name
SIGN_IDENTITY=4BDCD82FA6DE0F19677E24D2268E4F2073103E72
SIGN_TEAM=D663PHG24B

# macOS keeps the Accessibility permission across rebuilds only while this requirement stays the same
sign_macos_binary() {
    local file="$1" identifier="$2"
    local requirement="identifier \"$identifier\" and anchor apple generic and certificate leaf[subject.OU] = \"$SIGN_TEAM\""

    if ! codesign --force --timestamp=none --sign "$SIGN_IDENTITY" --identifier "$identifier" \
        --requirements "=designated => $requirement" "$file" ||
        ! codesign --verify --strict --test-requirement "=$requirement" "$file"; then
        echo "Signing $file failed; $BIN_DIR and the running hotkey are unchanged" >&2
        exit 1
    fi
}

echo "Building for $BUILD_TARGET..."
docker compose build build
docker compose run --rm build

if [ -z "$(ls -A "$STAGED_DIR" 2>/dev/null)" ]; then
    echo "Build produced no files in $STAGED_DIR" >&2
    exit 1
fi

echo "Build completed successfully!"

if [ "$BUILD_TARGET" = "macos" ]; then
    echo "Signing macOS binaries..."
    sign_macos_binary "$STAGED_DIR/project-switch" com.projectswitch.cli
    sign_macos_binary "$STAGED_DIR/project-switch-hotkey" com.projectswitch.hotkey
fi

# The hotkey runs straight from bin/macos, so it must be stopped before its binary is replaced
if [ "$BUILD_TARGET" = "macos" ]; then
    echo "Stopping project-switch-hotkey..."
    pkill -x project-switch-hotkey || true
    for _ in $(seq 1 50); do
        pgrep -x project-switch-hotkey >/dev/null || break
        sleep 0.1
    done
fi

echo "Updating $BIN_DIR..."
rm -rf "$BIN_DIR"
mv "$STAGED_DIR" "$BIN_DIR"
rm -rf bin/.staging

if [ "$BUILD_TARGET" = "macos" ]; then
    echo "Restarting hotkey service..."
    bash "$BIN_DIR/start-hotkey.sh"
fi
