#!/usr/bin/env bash
# Static lint for the candidate Linux packaging recipes. It does not publish,
# build a package, or require distro tools on the CI host.
set -Eeuo pipefail
ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
fail() { printf 'FAIL: %s\n' "$1" >&2; exit 1; }
ok() { printf 'ok - %s\n' "$1"; }

bash -n "$ROOT/packaging/arch/PKGBUILD" ] || fail "PKGBUILD is not valid shell"
grep -q '^pkgname=mycelium$' "$ROOT/packaging/arch/PKGBUILD" || fail "PKGBUILD name"
grep -q "arch=('x86_64' 'aarch64')" "$ROOT/packaging/arch/PKGBUILD" || fail "PKGBUILD arches"
grep -q 'REPLACE_WITH_SIGNED_RELEASE_SHA256' "$ROOT/packaging/arch/PKGBUILD" || fail "PKGBUILD must make the signing placeholder explicit"
! grep -Eq 'curl[[:space:]]*\|[[:space:]]*(sh|bash)|sudo[[:space:]]' "$ROOT/packaging/arch/PKGBUILD" || fail "PKGBUILD must not pipe installers or call sudo"
ok "Arch PKGBUILD is valid and unpublisheable until a signed digest is supplied"

grep -q '^Name:[[:space:]]*mycelium$' "$ROOT/packaging/rpm/mycelium.spec" || fail "RPM name"
grep -q '^ExclusiveArch:[[:space:]]*x86_64 aarch64$' "$ROOT/packaging/rpm/mycelium.spec" || fail "RPM arches"
grep -q '^AutoReqProv:[[:space:]]*no$' "$ROOT/packaging/rpm/mycelium.spec" || fail "RPM must not infer dynamic deps for static-musl"
! grep -Eq 'sudo[[:space:]]|curl[[:space:]]*\|[[:space:]]*(sh|bash)' "$ROOT/packaging/rpm/mycelium.spec" || fail "RPM recipe must not elevate or pipe installers"
if command -v rpmspec >/dev/null 2>&1; then
  rpmspec -P "$ROOT/packaging/rpm/mycelium.spec" >/dev/null || fail "rpmspec parse"
fi
ok "RPM spec is valid and does not infer a libc dependency"

grep -q 'No Flatpak manifest is included yet' "$ROOT/packaging/flatpak/README.md" || fail "Flatpak status must stay explicit"
grep -q 'GUI-only' "$ROOT/packaging/flatpak/README.md" || fail "Flatpak host-daemon boundary"
ok "Flatpak remains explicitly blocked until a real Linux GUI exists"

printf 'all packaging recipe checks passed\n'
