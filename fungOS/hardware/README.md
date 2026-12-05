# Hardware capability profiles

Shared contract for what a fungOS image can *do* on a given host. It is not an
authorization model: identity, grants and permissions stay in Mycelium/Unibus.

One schema (`capability-manifest.schema.json`) and one renderer
(`render-capabilities.sh`) are used by both the Alpine image and the S22
Buildroot image, so the two lanes describe hardware the same way.

## Scope rules

- **Headless boots first.** The Alpine image ships headless. Optional profiles
  and adapters are inert unless explicitly installed and enabled.
- **The compositor is optional and is not replaced.** The provider is the
  existing Canvas compositor (`canvas-linux`); this tree never builds, forks or
  substitutes one. Without it the image stays headless.
- **Radio providers use the existing WITs.** WiFi is `soil:net@0.1.0`, BLE is
  `soil:ble@1.2.0` from `soil-dev-mcp/wit/`. The manifest records their
  SHA-256 and source path; no WIT is copied, redefined or re-versioned here.
- **Drivers are host packages, not image features.** `alpine-radio.optional.packages`
  and `alpine-graphical.optional.packages` are opt-in lists; the default build
  reads only `alpine-qemu.packages`.

## Optional profiles (opt-in, headless default unchanged)

```sh
# headless (default, unchanged, the milestone gate)
sudo ./scripts/build-alpine.sh amd64

# explicit optional scopes, only when a host needs them
sudo ./scripts/build-alpine.sh amd64 \
  --optional profiles/alpine-radio.optional.packages \
  --optional profiles/alpine-graphical.optional.packages
```

The image also ships two OpenRC adapters that are **not** in any runlevel:
`fungos-canvas` (needs `/etc/fungos/canvas.enabled` and the external
`canvas-linux`) and `fungos-radio` (needs `/etc/fungos/radio.enabled`, plus
`/etc/fungos/{wifi,ble}.enabled` per radio). Enabling them is an operator
action, not an image default.

## Manifest

```sh
./fungOS/hardware/render-capabilities.sh \
  --rootfs /path/to/mounted/rootfs --out capabilities.json \
  --profile alpine-qemu-headless --arch amd64 \
  --base-sha256 <rootfs tar sha256> \
  --wit-dir /path/to/soil-dev-mcp/wit --wifi --ble
```

The renderer records, per provider: WIT package/version/SHA-256/source path,
optional host binary and its hash, host packages, and `available` (false when
the host side is not installed). `display.compositor` is `null` unless an
actual compositor binary is passed with `--compositor`.

## S22 Buildroot mapping

The S22 defconfig (`cat-s22-buildroot/configs/cat_s22_defconfig`) already
carries the radio host pieces; it maps onto the same manifest fields:

| S22 Buildroot symbol | Manifest field |
| --- | --- |
| `BR2_PACKAGE_BLUEZ5_UTILS`, `BR2_PACKAGE_BLUEZ5_UTILS_CLIENT` | `radios.ble.host_packages` |
| `BR2_PACKAGE_WPA_SUPPLICANT`, `BR2_PACKAGE_WPA_SUPPLICANT_CLI`, `BR2_PACKAGE_IW` | `radios.wifi.host_packages` |
| `BR2_PACKAGE_LINUX_FIRMWARE*` | `kernel.firmware` |
| (no mesa/wayland/seatd present) | `display.headless = true` |

The S22 repository is owned by its own lane and is intentionally unchanged
here. Emitting `cat-s22.capabilities.json` from its defconfig is tracked as a
Marble so the two images converge on the schema rather than on copy-paste.

## Status of the optional providers on Alpine (audited)

- **Canvas compositor**: `canvas-linux` is a 119 MB glibc 2.39 binary; it does
  not run on the musl Alpine image and no musl build exists here. The manifest
  therefore records `compositor: null` for the shipped headless image; the
  graphical VM smoke is a later gate.
- **BLE**: `soil:ble@1.2.0` host = `bluez` (S22 already ships it).
- **WiFi**: `soil:net@0.1.0` host = `wpa_supplicant` + `iw`.
- Providers themselves (BLE/WiFi host daemons implementing the WITs) are not
  in this tree; wiring them is tracked under `mycelium-7d68`.

## Coordination

Hardware inventory for real boards comes from the river hardware inventory
worker; this manifest is an input to it (capability presence), not a
replacement. River findings that need image changes should open a Marble rather
than editing this contract in place.
