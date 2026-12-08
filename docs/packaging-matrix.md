# Linux packaging matrix

First-party recipe readiness is not distribution inclusion. None of these
recipes is published to a public repository, and no new signing authority is
created by this matrix.

| Target | Recipe | Status | Notes |
|---|---|---|---|
| Debian/Ubuntu `.deb` | `packaging/linux/` | existing builder | Static-musl CLI package with notices/provenance; APT repository publication and signing remain release-owner work. |
| Arch/Omarchy `PKGBUILD` | `packaging/arch/PKGBUILD` | candidate | AUR/Omarchy repository publication requires a signed release digest and review. |
| Fedora/RHEL RPM | `packaging/rpm/mycelium.spec` | candidate | DNF repository publication and signing remain release-owner work. |
| Flatpak | `packaging/flatpak/README.md` | blocked | No Linux GUI/Wry/WebKitGTK client exists; host daemon must stay outside the sandbox. |
| Nix | none | later | Not implemented. |

Architectures are `x86_64` and `aarch64`. Recipes consume the signed release
archive; the placeholder digests in the Arch/RPM recipes must be replaced from
the signed release `SHA256SUMS` before publication. Builds are static-musl, so
the recipes declare no runtime library dependency and disable stripping.
