# Canonical POSIX bootstrap

`packaging/install.sh` is the canonical thin bootstrap for a published Mycelium
binary. It is POSIX `sh`, not Bash, and contains no distro-specific package,
service, FUSE, or component installer.

The repository-root `install.sh` remains the composite source/bin-dir installer
for component builds. It is not the network bootstrap and it is not a second
platform adapter.

## What the bootstrap owns

- OS/arch/libc/service-manager detection (`Darwin|Linux`; musl/gnu/libSystem;
  launchd/systemd/openrc/s6/runit/none).
- Exact target selection; BSD is rejected, not guessed.
- Signed release verification:
  - `release-manifests.json.sig` verified with the pinned `release@fpl.dev`
    SSH signer;
  - exact target entry and `artifact_digest`;
  - optional `MYCELIUM_RELEASE_KEYS` signer allowlist;
  - binary digest checked and `mycelium --version` executed before replacement (`_self-check` remains a compatibility fallback).
- Atomic install to `$PREFIX/bin/mycelium`; the previous binary is retained as
  `mycelium.previous` for `--rollback`.
- Idempotent rerun; unchanged digest is not rewritten.
- Claim handoff: `$MYCELIUM_HOME/claim.txt` mode `0600`, then
  `mycelium setup --claim-file`, then `doctor`.
- `--no-enroll`, `--dry-run`, and `--rollback`.
- `--new-principal` fails closed until the native authority path exists.

## Required release layout

For `$MYCELIUM_RELEASE_URL/<channel>/<target>/`:

```text
mycelium
release-manifests.json
release-manifests.json.sig
```

Missing manifest, signature, target entry, or digest mismatch fails closed. The
old unsigned `.../<target>/mycelium`-only layout is not accepted.

## Not owned here

- Distro package manager installation (APT/DNF/pacman/zypper/apk/Homebrew/BSD).
- Native service definitions/adapters; `mycelium setup` owns them. OpenRC is detected but has no native adapter yet.
- FUSE backend selection; the full installer owns that compatibility path.
- Component builds (VFS/Soil/Bob/tray) and source builds.
- Full uninstall; `uninstall.sh` remains the canonical uninstaller.

## Tests

```sh
sh scripts/test-bootstrap.sh
```

Tests cover OS/arch/libc target selection, BSD refusal, signed-manifest accept,
tampered binary, missing target, missing signature, untrusted signer, atomic
install, idempotent rerun, enrollment claim mode, rollback, and the absence of
distro-specific package/service forks.
