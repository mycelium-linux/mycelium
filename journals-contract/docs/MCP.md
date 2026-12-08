# Journals MCP projection

The existing `jupyter` provider remains the only Journals MCP projection. It
maps typed notebook operations (`list/open/create/insert/edit/move/delete/
execute/receipts`) to the existing Jupyter backend. Repo binding is an installer
concern, not a second MCP registry or a second notebook store.

The MCP consumer never chooses a repository, branch, worktree, or token. The
host installation config supplies those, and the sync worker runs separately.
No MCP operation publishes Private/Personal data automatically.

A repo-binding mutation is not exposed as an MCP tool in this slice; use the
installer CLI with owner approval. This avoids a remote model silently changing
where private notebooks are published.

Verified projection (existing provider registry):

```text
provider jupyter true
create/open/insert/edit/move/delete/save PASS
stable cell ids and revision CAS PASS
open URL retained
```
