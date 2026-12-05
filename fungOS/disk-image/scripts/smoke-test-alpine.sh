#!/bin/sh
# Boot the Alpine qcow2 under QEMU/OVMF at the fleet-lab budget and assert the
# immutable-base contract, service gating and fail-closed rescue.
#
# Usage: ./smoke-test-alpine.sh IMAGE.qcow2 [SERIAL_LOG] [--rescue]
set -eu
image=${1:?usage: $0 IMAGE [LOG] [--rescue]}
log=${2:-"$(dirname "$image")/$(basename "$image" .qcow2).serial.log"}
mode=${3:-}
[ -e /dev/kvm ] || { echo "needs /dev/kvm" >&2; exit 2; }
vars=$(mktemp "${TMPDIR:-/tmp}/fungos-vars.XXXXXX.fd")
cp /usr/share/OVMF/OVMF_VARS_4M.fd "$vars"
qmp=$(mktemp -u "${TMPDIR:-/tmp}/fungos-qmp.XXXXXX")
bootimg=$image
if [ "$mode" = "--rescue" ]; then
  # Patch a copy's GRUB entry so the guest cannot satisfy its protected mounts.
  cp "$image" "$(dirname "$image")/rescue-copy.qcow2"
  bootimg="$(dirname "$image")/rescue-copy.qcow2"
  SUDO=""; [ "$(id -u)" -ne 0 ] && SUDO="sudo -n"
  qemu-img convert -O raw "$bootimg" "$bootimg.raw"
  L=$($SUDO losetup --find --show --partscan "$bootimg.raw")
  mkdir -p /tmp/alpine-rc
  $SUDO mount "${L}p2" /tmp/alpine-rc
  $SUDO sed -i 's/ ro / ro fungos.rescue=1 /' /tmp/alpine-rc/boot/grub/grub.cfg
  $SUDO umount /tmp/alpine-rc
  $SUDO losetup -d "$L"
  qemu-img convert -O raw "$bootimg.raw" "$bootimg.raw2" >/dev/null
  qemu-img convert -O qcow2 "$bootimg.raw2" "$bootimg"
  rm -f "$bootimg.raw" "$bootimg.raw2"
fi

qemu-system-x86_64 -enable-kvm -machine q35 -cpu host -smp 1 -m 384 \
  -name fungos-alpine-smoke \
  -drive if=pflash,format=raw,readonly=on,file=/usr/share/OVMF/OVMF_CODE_4M.fd \
  -drive if=pflash,format=raw,file="$vars" \
  -drive file="$bootimg",if=virtio,format=qcow2 \
  -netdev user,id=n0 -device virtio-net-pci,netdev=n0 \
  -display none -serial "file:$log" -monitor none \
  -qmp "unix:$qmp,server=on,wait=off" &
pid=$!
done_marker='FUNGOS_BOOT OK'
[ "$mode" = "--rescue" ] && done_marker='fungOS rescue'
for _ in $(seq 1 120); do
  grep -q "$done_marker" "$log" 2>/dev/null && break
  kill -0 "$pid" 2>/dev/null || break
  sleep 2
done
poweroff() {
  python3 - "$qmp" <<'PY' 2>/dev/null || true
import socket,sys,json
s=socket.socket(socket.AF_UNIX); s.connect(sys.argv[1]); s.settimeout(2)
s.recv(4096); s.sendall(json.dumps({"execute":"qmp_capabilities"}).encode()); s.recv(4096)
s.sendall(json.dumps({"execute":"system_powerdown"}).encode()); s.recv(4096)
PY
}
poweroff
for _ in 1 2 3 4 5 6 7 8 9 10; do kill -0 "$pid" 2>/dev/null || break; sleep 1; done
kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true
rm -f "$vars" "$qmp"
code=0
chk() { if grep -q "$2" "$log"; then echo "ok   $1"; else echo "FAIL $1"; code=1; fi; }
chk_not() { if grep -q "$2" "$log"; then echo "FAIL $1"; code=1; else echo "ok   $1"; fi; }
echo "== assertions ($mode) =="
if [ "$mode" = "--rescue" ]; then
  chk "rescue console reached"        'fungOS rescue'
  chk "reason printed"                'reason: rescue requested'
  chk_not "boot did not continue"     'FUNGOS_BOOT OK'
else
  chk "kernel booted"                 'Linux version'
  chk "openrc services started"       'OpenRC'
  chk "serial getty on ttyS0"         'ttyS0'
  chk "boot receipt"                  'FUNGOS_BOOT OK'
  chk "base root read-only"           'root_options=ro'
  chk "state partition mounted"       'state_mounted=yes'
  chk "etc bound from state"          'etc_source=/dev/'
  chk "mycelium installed"            'component=mycelium present'
  chk "fungos-vfs installed"          'component=fungos-vfs present'
  chk "unibus absent"                 'component=unibus-hub absent'
  chk "loam absent"                   'component=loam absent'
  chk "mush absent"                   'component=mush absent'
  chk "machine-id generated"          'machine_id=generated'
  chk "ssh host keys generated"       'ssh_host_keys=[1-9]'
  chk "peer not enrolled"             'mycelium_enrolled=no'
  chk "iroh-tun configured"           'iroh_tun_config=present'
  chk "iroh-tun not activated"        'iroh_tun_service=.*stopped'
fi
echo; grep 'FUNGOS_BOOT' "$log" | tail -22; echo; echo "serial: $log"
[ "$mode" = "--rescue" ] && rm -f "$bootimg"
exit "$code"
