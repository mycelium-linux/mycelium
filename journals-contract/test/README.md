# Executable capability examples

`adapter-smoke.py` drives the working line-delimited Loam IPC adapter against the
authorized FPL dev instance. It reads the instance token from its 0600 state file
only to run the local test; it never prints or stores the token.

`run-mcp-projection-test.mjs` loads the same provider record through the existing
`mycelium-mcp` provider registry, leases a disposable Geode secret, and invokes
`list/open/create/insert/edit/move/delete/save`. It proves the MCP projection is
the same operation set as the WIT.

Run from Agora:

```sh
/home/ajmwagar/swiss-watch/jupyter-preview/venv/bin/python \
  journals-contract/test/adapter-smoke.py
node journals-contract/test/run-mcp-projection-test.mjs
```

The second command creates a temporary notebook and snapshot. Remove its
temporary notebook through the Jupyter contents API after evidence capture.
