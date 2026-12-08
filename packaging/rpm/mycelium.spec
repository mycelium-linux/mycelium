# Candidate first-party RPM recipe. Replace the source digest with the signed
# release digest before any repository publication.
Name:           mycelium
Version:        0.1.4
Release:        1%{?dist}
Summary:        Mycelium control plane, daemon and VFS client
License:        MIT OR Apache-2.0
URL:            https://github.com/mycelium-linux/mycelium
Source0:        https://github.com/mycelium-linux/mycelium/releases/download/v%{version}/mycelium-v%{version}-%{_arch}-unknown-linux-musl.tar.gz
ExclusiveArch:  x86_64 aarch64
AutoReqProv:    no

%description
Mycelium CLI, daemon, frontdoor, ingress, DNS resolver, geode and VFS client.
This candidate package is a first-party artifact recipe, not proof of inclusion
in any distribution repository.

%prep
%setup -q -c -T
tar -xzf %{SOURCE0}

%install
mkdir -p %{buildroot}/usr/lib/mycelium %{buildroot}/usr/bin %{buildroot}/usr/share/doc/mycelium
for binary in mycelium myceliumd mycelium-frontdoor mycelium-ingress \
  mycelium-dns-resolver geoded mycelium-vfs iroh-tun; do
  install -m 0755 "$binary" "%{buildroot}/usr/lib/mycelium/$binary"
done
install -m 0755 mycelium %{buildroot}/usr/bin/mycelium
install -m 0755 mycelium-vfs %{buildroot}/usr/bin/mycelium-vfs
install -m 0644 LICENSE %{buildroot}/usr/share/doc/mycelium/LICENSE
install -m 0644 LICENSE-APACHE %{buildroot}/usr/share/doc/mycelium/LICENSE-APACHE
install -m 0644 BUILD-INFO %{buildroot}/usr/share/doc/mycelium/BUILD-INFO

%files
/usr/bin/mycelium
/usr/bin/mycelium-vfs
/usr/lib/mycelium
/usr/share/doc/mycelium

%changelog
* Tue Dec 08 2026 Mycelium release engineering <release@fpl.dev> - 0.1.4-1
- Candidate recipe; signed release artifact and repository publication pending.
