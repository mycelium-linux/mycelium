#!/bin/sh
# Boot the built qcow2 under QEMU/OVMF and assert the image is a working
# fungOS node with unique first-boot identity and no baked credentials.
#
# Usage: ./smoke-test.sh IMAGE.qcow2 [SERIAL_LOG] [TIMEOUT_SECONDS]
# Exit 0 only when every assertion passes; the serial log is always kept.
set -eu

image=${1:-}
[ -n "$image" ] && [ -f "$image" ] || { echo "usage: $0 IMAGE.qcow2 [SERIAL_LOG] [TIMEOUT]" >&2; exit 2; }
log=${2:-"$(dirname "$image")/$(basename "$image" .qcow2).serial.log"}
timeout_s=${3:-240}

code=0
vmlinuz=
if [ ! -e /dev/kvm ]; then echo "no /dev/kvm; this test needs KVM" >&2; exit 2; fi
for f in /usr/share/OVMF/OVMF_CODE_4M.fd /usr/share/OVMF/OVMF_CODE.fd; do
  [ -f "$f" ] && vmlinuz=$f && break
done
[ -n "$vmlinuz" ] || { echo "OVMF firmware not found" >&2; exit 2; }

vars=$(mktemp "${TMPDIR:-/tmp}/fungos-vars.XXXXXX.fd")
work_qmp=$(mktemp -u "${TMPDIR:-/tmp}/fungos-qmp.XXXXXX")
qmp="$work_qmp.sock"
cp /usr/share/OVMF/OVMF_VARS_4M.fd "$vars" 2>/dev/null || cp /usr/share/OVMF/OVMF_VARS.fd "$vars"
qemu_log=$(mktemp "${TMPDIR:-/tmp}/fungos-qemu.XXXXXX.log")
pid=

poweroff() {
  [ -S "$qmp" ] || return 0
  python3 - "$qmp" <<'PYEOF' 2>/dev/null || true
import socket, sys, json
s = socket.socket(socket.AF_UNIX); s.connect(sys.argv[1]); s.settimeout(2)
s.recv(4096)
s.sendall(json.dumps({"execute": "qmp_capabilities"}).encode()); s.recv(4096)
s.sendall(json.dumps({"execute": "system_powerdown"}).encode()); s.recv(4096)
PYEOF
}

cleanup() {
  [ -n "$pid" ] && kill "$pid" 2>/dev/null || true
  [ -n "$pid" ] && wait "$pid" 2>/dev/null || true
  rm -f "$vars" "$qmp" "$qemu_log"
}
trap cleanup EXIT INT TERM

qemu-system-x86_64 \
  -enable-kvm -machine q35 -cpu host -smp 2 -m 2048 \
  -name fungos-disk-smoke \
  -drive if=pflash,format=raw,readonly=on,file="$vmlinuz" \
  -drive if=pflash,format=raw,file="$vars" \
  -drive file="$image",if=virtio,format=qcow2 \
  -netdev user,id=n0 -device virtio-net-pci,netdev=n0 \
  -display none -serial "file:$log" -monitor none \
  -qmp "unix:$qmp,server=on,wait=off" \
  >"$qemu_log" 2>&1 &
pid=$!

deadline=$(( $(date +%s) + timeout_s ))
while [ "$(date +%s)" -lt "$deadline" ]; do
  if grep -q 'FUNGOS_BOOT OK' "$log" 2>/dev/null; then break; fi
  if ! kill -0 "$pid" 2>/dev/null; then break; fi
  sleep 2
done
poweroff
for _ in 1 2 3 4 5 6 7 8 9 10; do kill -0 "$pid" 2>/dev/null || break; sleep 1; done
sleep 1

check() {
  desc=$1; shift
  if "$@" >/dev/null 2>&1; then printf 'ok   %s\n' "$desc"
  else printf 'FAIL %s\n' "$desc"; code=1; fi
}
has() { grep -q "$1" "$log"; }

echo "== assertions =="
check "kernel booted"                has 'Linux version'
check "systemd reached multi-user"   has 'Reached target multi-user.target'
check "serial getty on ttyS0"        has 'ttyS0'
check "boot receipt printed"         has 'FUNGOS_BOOT OK'
check "mycelium installed"           has 'component=mycelium present'
check "fungos-vfs installed"         has 'component=fungos-vfs present'
check "unibus-hub installed"         has 'component=unibus-hub present'
check "loam recorded absent"         has 'component=loam absent'
check "machine-id generated"         has 'machine_id_state=generated'
check "ssh host keys generated"      has 'ssh_host_keys='
check "not enrolled (no baked cert)" has 'mycelium_enrolled=no'
check "unibus hub active"            has 'unibus_hub=active'
check "unibus hub listening"         has 'unibus_listen=1'
check "first-boot identity ran"      has 'identity hostname=fungos-'

echo
echo "== boot receipt =="
grep 'FUNGOS_BOOT' "$log" | tail -20 || true
echo
echo "serial log: $log"
if [ "$code" -ne 0 ]; then
  echo "== last 30 serial lines =="
  tail -30 "$log" | sed 's/\r$//'
fi
exit "$code"
