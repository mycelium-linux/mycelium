#!/usr/bin/env bash
# Build two independent macOS launcher bundles for the internal Alpha/Canary
# testbed. Reuses apps/macos/MyceliumMenuBar; adds only identity, lane profile
# and signing.
#
#   packaging/macos/build-lane-apps.sh \
#     --identity "Developer ID Application: Avery Wagar (8B3GZ9UEGE)" \
#     --lane-root "$HOME/Library/Application Support/Mycelium/WorkspaceLanes"
#
# Notarization needs an existing notarytool keychain profile:
#   --notarize PROFILE
set -Eeuo pipefail

ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
PKG=$ROOT/apps/macos/MyceliumMenuBar
OUT=$ROOT/dist/macos/lanes
LANE_ROOT="$HOME/Library/Application Support/Mycelium/WorkspaceLanes"
IDENTITY=
NOTARY_PROFILE=
TRANSPORT_HOME=
TRANSPORT_BIN=
TRANSPORT_SOCKET=
INSTALL=0
LOGIN_ITEM=0
NO_SIGN=0

say() { printf '==> %s\n' "$*"; }
note() { printf '    %s\n' "$*"; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }

usage() {
    sed -n '2,16p' "$0" | sed 's/^# \{0,1\}//'
}

while [ $# -gt 0 ]; do
    case "$1" in
        --identity) [ $# -ge 2 ] || die "--identity needs a value"; IDENTITY=$2; shift 2 ;;
        --notarize) [ $# -ge 2 ] || die "--notarize needs a keychain profile"; NOTARY_PROFILE=$2; shift 2 ;;
        --lane-root) [ $# -ge 2 ] || die "--lane-root needs a directory"; LANE_ROOT=$2; shift 2 ;;
        --transport-home) [ $# -ge 2 ] || die "--transport-home needs a directory"; TRANSPORT_HOME=$2; shift 2 ;;
        --transport-bin) [ $# -ge 2 ] || die "--transport-bin needs an executable"; TRANSPORT_BIN=$2; shift 2 ;;
        --transport-socket) [ $# -ge 2 ] || die "--transport-socket needs a path"; TRANSPORT_SOCKET=$2; shift 2 ;;
        --out) [ $# -ge 2 ] || die "--out needs a directory"; OUT=$2; shift 2 ;;
        --install) INSTALL=1; shift ;;
        --login-item) LOGIN_ITEM=1; shift ;;
        --no-sign) NO_SIGN=1; shift ;;
        -h|--help) usage; exit 0 ;;
        *) die "unknown option: $1" ;;
    esac
done

[ "$(uname -s)" = Darwin ] || die "the lane apps are macOS-only"
if [ "$NO_SIGN" = 0 ]; then
    [ -n "$IDENTITY" ] || die "--identity is required (or pass --no-sign for transport to a signing host)"
fi
if [ -n "$NOTARY_PROFILE" ] && [ "$NO_SIGN" = 1 ]; then
    die "--notarize needs a signed bundle; do not combine it with --no-sign"
fi

say "Building MyceliumMenuBar once"
swift build -c release --package-path "$PKG"
BIN=$(swift build -c release --package-path "$PKG" --show-bin-path)/MyceliumMenuBar
[ -x "$BIN" ] || die "swift build produced no $BIN"

mkdir -p "$OUT"
build_lane() { # profile app-name bundle-id feed-channel feed-name loam-port
    local profile=$1 app_name=$2 bundle_id=$3 feed_channel=$4 feed_name=$5 loam_port=$6
    local icon
    case "$profile" in
        alpha) icon=Alpha ;;
        canary) icon=Canary ;;
        *) die "no lane icon for $profile" ;;
    esac
    local bundle="$OUT/$app_name.app"
    local lane_root="$LANE_ROOT/$profile"
    local feed_root="$lane_root/lanes/$feed_name"
    local profile_json="$bundle/Contents/Resources/LaneProfile.json"
    say "Assembling $bundle"
    rm -rf "$bundle"
    mkdir -p "$bundle/Contents/MacOS" "$bundle/Contents/Resources"
    install -m 755 "$BIN" "$bundle/Contents/MacOS/Mycelium"
    install -m 644 "$PKG/Info.plist" "$bundle/Contents/Info.plist"
    cp -R "$PKG/Resources/." "$bundle/Contents/Resources/"
    # Lane-specific Dock and menu-bar marks. The base resources remain the
    # fallback for the production/source-build app.
    install -m 644 "$PKG/Resources/Lanes/$icon/AppIcon.icns" \
        "$bundle/Contents/Resources/AppIcon.icns"
    install -m 644 "$PKG/Resources/Lanes/$icon/MenuBarIcon${icon}.png" \
        "$bundle/Contents/Resources/MenuBarIcon${icon}.png"
    install -m 644 "$PKG/Resources/Lanes/$icon/MenuBarIcon${icon}@2x.png" \
        "$bundle/Contents/Resources/MenuBarIcon${icon}@2x.png"
    install -m 644 "$PKG/Resources/Lanes/$icon/MenuBarIcon${icon}@3x.png" \
        "$bundle/Contents/Resources/MenuBarIcon${icon}@3x.png"
    /usr/libexec/PlistBuddy -c "Set :CFBundleIdentifier $bundle_id" "$bundle/Contents/Info.plist"
    # A lane is a regular Dock app while keeping its MenuBarExtra. Delete the
    # LSUIElement key rather than relying on a stringly-typed boolean.
    /usr/libexec/PlistBuddy -c "Delete :LSUIElement" "$bundle/Contents/Info.plist" >/dev/null
    /usr/libexec/PlistBuddy -c "Set :CFBundleName $app_name" "$bundle/Contents/Info.plist"
    /usr/libexec/PlistBuddy -c "Set :CFBundleDisplayName $app_name" "$bundle/Contents/Info.plist"
    /usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString ${MYCELIUM_LANE_APP_VERSION:-0.1.0}" "$bundle/Contents/Info.plist"
    /usr/libexec/PlistBuddy -c "Set :CFBundleVersion ${MYCELIUM_LANE_APP_BUILD:-1}" "$bundle/Contents/Info.plist"
    cat >"$profile_json" <<JSON
{
  "schema": 1,
  "lane": "$profile",
  "displayName": "$app_name",
  "bundleID": "$bundle_id",
  "myceliumBin": "$feed_root/current/mycelium",
  "myceliumHome": "$feed_root/home",
  "myceliumSocket": "$feed_root/home/myceliumd.sock",
  "cacheHome": "$feed_root/cache",
  "vfsRoot": "$lane_root/vfs",
  "sporesRoots": ["$lane_root/spores"],
  "loamSocket": "$lane_root/loam/loamd.sock",
  "loamPort": $loam_port,
  "keychainService": "$bundle_id",
  "updateFeed": "$lane_root/updates",
  "updateChannel": "$feed_channel",
  "transportBin": "$TRANSPORT_BIN",
  "transportHome": "$TRANSPORT_HOME",
  "transportSocket": "$TRANSPORT_SOCKET",
  "filesURL": "http://127.0.0.1:$loam_port/drive.html?desktop=personal",
  "docsURL": "http://127.0.0.1:48903/"
}
JSON
    chmod 644 "$profile_json"
    if [ "$NO_SIGN" = 0 ]; then
        codesign --force --options runtime --timestamp --sign "$IDENTITY" "$bundle" >/dev/null
        codesign --verify --deep --strict "$bundle"
    else
        note "unsigned transport bundle: sign on the authorized host before install"
    fi
    if [ -n "$NOTARY_PROFILE" ]; then
        local zip="$OUT/$app_name.zip"
        rm -f "$zip"
        ditto -c -k --keepParent "$bundle" "$zip"
        say "Notarizing $app_name with keychain profile $NOTARY_PROFILE"
        xcrun notarytool submit "$zip" --keychain-profile "$NOTARY_PROFILE" --wait \
            || die "notarization failed for $app_name"
        xcrun stapler staple "$bundle" || die "could not staple $app_name"
        rm -f "$zip"
    fi
    note "$bundle"
    if [ "$INSTALL" = 1 ]; then
        mkdir -p "$HOME/Applications"
        rm -rf "$HOME/Applications/$app_name.app"
        ditto "$bundle" "$HOME/Applications/$app_name.app"
        note "installed $HOME/Applications/$app_name.app"
        if [ "$LOGIN_ITEM" = 1 ]; then
            local installed="$HOME/Applications/$app_name.app/Contents/MacOS/Mycelium"
            local plist="$HOME/Library/LaunchAgents/$bundle_id-menubar.plist"
            mkdir -p "$HOME/Library/LaunchAgents"
            cat >"$plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key><string>$bundle_id-menubar</string>
    <key>ProgramArguments</key>
    <array><string>$installed</string></array>
    <key>RunAtLoad</key><true/>
    <key>KeepAlive</key><false/>
    <key>ProcessType</key><string>Interactive</string>
</dict>
</plist>
PLIST
            note "login item $plist (starts at next login; bootstrap only after quitting an existing instance)"
        fi
    fi
}

build_lane alpha "Mycelium A" "dev.fpl.mycelium.alpha" stable stable 48901
build_lane canary "Mycelium Canary" "dev.fpl.mycelium.canary" canary canary 48902

say "Wrote:"
note "$OUT/Mycelium A.app"
note "$OUT/Mycelium Canary.app"
[ -z "$NOTARY_PROFILE" ] && note "not notarized: no --notarize keychain profile was supplied"
true
