# Tested examples

The live provider is registered as `jupyter` with operations
`list/read/open/create/edit`.

Actual client discovery and CRUD evidence is in
`/home/ajmwagar/src/jupyterlab-deploy-1209/MCP-JOURNALS-FOUNDER-RECEIPT.md`
and `/tmp/mcp-founder-journals-test.log`.

```text
tools/list: providers_list, providers_inspect, providers_invoke
providers_list: jupyter available=true, ops list/read/open/create/edit
create/read/edit/open PASS
Git/VFS byte-identical receipt PASS
```
