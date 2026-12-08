# JupyterLab (optional managed install)

This is an **optional** host-level install served by the existing Mycelium
managed-install catalog and Store. It is not a base dependency and it does not
create a second store, registry, route table or installer.

It installs a pinned JupyterLab runtime, a per-principal notebook root with an
ACL/atomic-save gate, an optional provisional Soil kernel, and a lifecycle
controller. Service publication uses the existing signed application-owner lease
and the existing Frontdoor; this recipe never edits `routes.json`, certificates,
DNS, listeners or auth configuration.

The Store/catalog owner accepts the signed manifest through the existing catalog
interface. This recipe ships unsigned in the source tree; production entries are
signed by the existing release/catalog trust path.
