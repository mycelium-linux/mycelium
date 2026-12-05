# fungOS QEMU disk image

This directory assembles the existing reproducible `fungOS/base` root filesystem
into a bootable QEMU disk image (qcow2). It does not define a second distro and
does not rebuild packages: `fungOS/base` remains the only rootfs builder, and
components are installed from pinned binaries.

## What is in the image

| Component | Source | Notes |
| --- | --- | --- |
| base rootfs | `fungOS/base/scripts/build.sh amd64 qemu-disk` | Debian bookworm snapshot, systemd, SSH, first-contact adapter hook |
| kernel + initramfs | `disk-image` capability | `linux-image-amd64`, `initramfs-tools` |
| bootloader | `disk-image` capability | GRUB EFI (`grub-efi-amd64`), removable path, serial console |
| mycelium | pinned musl build of `mycelium-cli --features iroh-sync` | system unit installed, **not enabled** (inert until enrolled) |
| fungos-vfs | pinned musl build of `fungos-vfs` | CLI only; no daemon, no baked VFS root |
| unibus-hub | pinned binary (glibc >= 2.34) | starts only after first boot writes a local, credential-free `hub.json` |
| loam | **absent** | current builds require glibc 2.43; see "Known gaps" |

`loam` cannot be shipped yet: every available binary requires `GLIBC_2.43`,
while this base is bookworm (glibc 2.36), and no source tree is available in
this environment. The image records `component_loam=absent` in
`/usr/lib/fungos/disk-image.json` and the boot receipt reports it. Closing that
requires a static (musl) loam build or a newer base; it is tracked as a Marble,
not silently skipped.

## First-boot identity, no baked credentials

The image contains **no** fleet identity and **no** credentials:

- `/etc/machine-id` is empty; systemd generates one per image instance.
- SSH host keys are absent; the base `fungos-ssh-host-keys.service` generates
  them on first boot.
- No `/var/lib/mycelium` state, no peer certificate, no claim, no
  `first-contact.env`, no `unibus` token.
- First boot derives a unique hostname (`fungos-<machine-id prefix>`), writes a
  local loopback-only Unibus hub configuration with a random installation id and
  no nodes/tokens, and records `/etc/fungos/disk-image-id`.
- `build-qcow2.sh` refuses to build if a first-contact environment or Unibus
  configuration would be baked in.

Because machine-id, host keys and the Unibus installation id are generated at
first boot, two VM instances from the same image are distinct nodes.

## Build

```sh
# 1. Reproducible base rootfs (existing builder, pinned snapshot).
cd fungOS/base
sudo ./scripts/build.sh amd64 qemu-disk
# -> out/fungos-qemu-disk-amd64.tar (+ .manifest, .sha256, .packages)

# 2. Pinned component binaries (recorded by SHA-256 in the image manifest).
#    mycelium: cargo zigbuild --locked --release -p mycelium-cli \
#                --features iroh-sync --target x86_64-unknown-linux-musl
#    fungos-vfs: cargo zigbuild --locked --release --bin fungos-vfs \
#                --target x86_64-unknown-linux-musl
#    unibus-hub: existing signed/installed binary
mkdir -p /tmp/components
cp .../mycelium .../fungos-vfs .../unibus-hub /tmp/components/

# 3. Disk image.
cd fungOS/disk-image
sudo ./scripts/build-qcow2.sh \
  --base ../base/out/fungos-qemu-disk-amd64.tar \
  --components /tmp/components \
  --out out/fungos-qemu-$(date -u +%Y%m%d).qcow2 \
  --size 4G
```

## Verify

```sh
./scripts/smoke-test.sh out/fungos-qemu-YYYYMMDD.qcow2
```

Boots the image under QEMU/OVMF/KVM, captures the serial console, and asserts:
kernel boot, systemd multi-user, serial getty, the `FUNGOS_BOOT OK` receipt,
component presence (including `loam absent`), generated machine-id and SSH host
keys, and that the peer is **not** enrolled.

## Reproducibility

- The rootfs tar is reproducible: pinned Debian snapshot, `SOURCE_DATE_EPOCH`,
  sorted numeric-owner tar (see `base/scripts/build.sh`).
- The qcow2 is **not** byte-reproducible: filesystem UUIDs, ext4/vfat metadata
  and GRUB's generated image are not normalized. Record `image_sha256` from the
  build output as provenance, not as a reproducible digest.
- Root UUID, base artifact digest, kernel version and every component SHA-256 are
  written into `/usr/lib/fungos/disk-image.json` inside the image and printed by
  the build.

## Known gaps

1. `loam` absent (glibc 2.43 vs bookworm 2.36; no source tree here).
2. `unibus-hub` is shipped as a prebuilt binary because its source repository is
   private and not present in this environment; pin it by SHA-256.
3. Enrollment is deliberately out of scope: the image boots unenrolled with the
   Mycelium unit inert. Pairing/enrollment remains the `install-muse.sh` /
   `mycelium setup` flow.
4. No ISO or raw image: the existing builders do not produce them; this script
   emits qcow2 only (`qemu-img convert` can produce raw on request).

## Alpine profile (pinned)

`fungOS/base/scripts/build-alpine.sh` is a second **bootstrap backend** for the
same base profile set (the Debian backend stays in `build.sh`); both feed the
same disk-image assembly. Nothing is forked: the Alpine kernel, OpenRC, GRUB
and package set are pinned in `fungOS/base/config/alpine.env` and
`fungOS/base/profiles/alpine-qemu.packages`.

```sh
cd fungOS/base
sudo env OUT_DIR=... WORK_DIR=... ./scripts/build-alpine.sh amd64
cd ../disk-image
sudo ./scripts/build-qcow2.sh --base .../fungos-alpine-amd64.tar \
  --components ... --overlay "$PWD/rootfs-overlay-alpine" \
  --state-size 512M --esp-size 96MiB --size 2G --out .../fungos-alpine.qcow2
./scripts/smoke-test-alpine.sh .../fungos-alpine.qcow2
./scripts/smoke-test-alpine.sh .../fungos-alpine.qcow2 /tmp/rescue.log --rescue
```

Layout and contract:

- GPT: 96 MiB ESP, ext4 root (kernel mounts it **read-only**), ext4 state
  labelled `FUNGOS-STATE`.
- `/etc`, `/var`, `/home` are bind mounts from the state partition, so the base
  root stays immutable while identity (machine-id, SSH host keys) persists.
  `fungos-state` re-asserts `ro` on `/` and fails closed if it cannot.
- **Fail closed**: if the state partition, its marker, or a bind mount is
  missing — or `fungos.rescue=1` is on the kernel command line — boot stops at
  `/usr/local/sbin/fungos-rescue` on the serial console. No service starts.
- **iroh-tun** is configured by default at first boot and activated only after
  trusted enrollment (`/var/lib/mycelium/pki/node.pem`).
- **VFS** is projected (materialized) into `/home/fungos/skills` from a local
  VFS root; the CAS is never mounted over a user workspace.
- Measured at the fleet-lab budget (384 MiB / 1 vCPU): boot RSS 294 MiB (qemu)
  vs 444 MiB for the Debian image; image 197 MiB vs 816 MiB.
