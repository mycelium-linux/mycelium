#!/bin/sh
# Render the shared hardware capability manifest.
#
# The manifest describes capability presence, not permission: identity and
# grants stay in Mycelium/Unibus. WITs are referenced by hash from an existing
# source tree; this script never copies or redefines one.
#
# Usage:
#   ./render-capabilities.sh --rootfs DIR --out FILE --profile NAME --arch amd64 \
#     --base-sha256 HEX [--wit-dir DIR] [--wifi] [--ble] \
#     [--compositor BIN] [--headless]
set -eu

rootfs=; out=; profile=; arch=; base_sha=; wit_dir=; wifi=0; ble=0; compositor=; headless=1
while [ $# -gt 0 ]; do
  case "$1" in
    --rootfs) rootfs=$2; shift 2 ;;
    --out) out=$2; shift 2 ;;
    --profile) profile=$2; shift 2 ;;
    --arch) arch=$2; shift 2 ;;
    --base-sha256) base_sha=$2; shift 2 ;;
    --wit-dir) wit_dir=$2; shift 2 ;;
    --wifi) wifi=1; shift ;;
    --ble) ble=1; shift ;;
    --compositor) compositor=$2; headless=0; shift 2 ;;
    --headless) headless=1; shift ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done

[ -d "$rootfs" ] || { echo "--rootfs required" >&2; exit 2; }
[ -n "$out" ] || { echo "--out required" >&2; exit 2; }
[ -n "$profile" ] || { echo "--profile required" >&2; exit 2; }
[ -n "$arch" ] || { echo "--arch required" >&2; exit 2; }
[ -n "$base_sha" ] || { echo "--base-sha256 required" >&2; exit 2; }

json_str() { printf '%s' "$1" | sed 's/\\/\\\\/g; s/"/\\"/g'; }

# provider WIT PKG VERSION FILE BINARY TOOLPATH PKG...
provider() {
  pkg=$1; ver=$2; file=$3; bin=$4; tool=$5; shift 5
  sha=$(sha256sum "$wit_dir/$file" | cut -d' ' -f1)
  avail=false
  if [ -n "$bin" ] && [ -x "$rootfs/usr/local/bin/$bin" ]; then avail=true; fi
  pkgs=$(printf '"%s",' "$@" | sed 's/,$//')
  if [ -n "$bin" ] && [ -x "$rootfs/usr/local/bin/$bin" ]; then
    binsha=$(sha256sum "$rootfs/usr/local/bin/$bin" | cut -d' ' -f1)
    binjson="\"$bin\""
  else
    binsha=; binjson=null
  fi
  tooling=false
  if [ -n "$tool" ] && [ -x "$rootfs$tool" ]; then tooling=true; fi
  printf '{"wit":{"package":"%s","version":"%s","sha256":"%s","source_path":"%s/%s"},"host_binary":%s,"host_packages":[%s],"available":%s,"host_tooling":%s' \
    "$pkg" "$ver" "$sha" "$(json_str "$wit_dir")" "$file" "$binjson" "$pkgs" "$avail" "$tooling"
  [ -n "$binsha" ] && printf ',"host_binary_sha256":"%s"' "$binsha"
  printf '}'
}

{
  printf '{\n"schema_version":1,\n"profile":"%s",\n"architecture":"%s",\n' "$(json_str "$profile")" "$arch"
  printf '"display":{"headless":%s' "$([ "$headless" -eq 1 ] && echo true || echo false)"
  if [ -n "$compositor" ]; then
    csha=$(sha256sum "$compositor" | cut -d' ' -f1)
    printf ',"compositor":{"provider":"canvas","optional":true,"available":true,"binary_sha256":"%s","runtime":"external","configuration":"/etc/fungos/canvas.enabled"}' "$csha"
  else
    printf ',"compositor":null'
  fi
  printf '},\n"radios":{'
  first=1
  if [ "$wifi" -eq 1 ]; then
    [ $first -eq 1 ] || printf ','; first=0; printf '"wifi":'
    provider soil:net 0.1.0 soil-net.wit "" /usr/sbin/wpa_supplicant wpa_supplicant iw
  fi
  if [ "$ble" -eq 1 ]; then
    [ $first -eq 1 ] || printf ','; first=0; printf '"ble":'
    provider soil:ble 1.2.0 soil-ble.wit "" /usr/bin/bluetoothctl bluez
  fi
  printf '},\n'
  printf '"provenance":{"base_artifact_sha256":"%s","generated_at":"%s","generator":"fungOS/hardware/render-capabilities.sh"}\n' \
    "$base_sha" "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
  printf '}\n'
} > "$out"
python3 -m json.tool "$out" >/dev/null || { echo "rendered manifest is not valid JSON" >&2; exit 1; }
echo "wrote $out"
