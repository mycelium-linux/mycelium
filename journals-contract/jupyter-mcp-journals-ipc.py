#!/home/ajmwagar/swiss-watch/jupyter-preview/venv/bin/python
"""Line-delimited Loam-IPC adapter over the existing Jupyter MCP provider.

One JSON request per line, one JSON response per line. This file contains no
notebook storage, Jupyter transport, ACL, registry, or token handling of its own:
it imports the existing provider implementation and forwards methods.
"""
import importlib.util
import json
import os
import sys
from pathlib import Path

PROVIDER = os.environ.get(
    "JUPYTER_PROVIDER_FILE",
    str(Path(__file__).with_name("..") / "jupyter-mcp-provider.py"),
)
spec = importlib.util.spec_from_file_location("jupyter_mcp_provider", PROVIDER)
provider = importlib.util.module_from_spec(spec)
spec.loader.exec_module(provider)

def reply(obj):
    sys.stdout.write(json.dumps(obj, separators=(",", ":")) + "\n")
    sys.stdout.flush()

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    try:
        request = json.loads(line)
        method = request.get("method")
        if method not in provider.METHODS:
            raise ValueError("unsupported journals operation")
        payload = provider.METHODS[method](request.get("payload") or {})
        reply({"ok": True, "payload": payload})
    except FileNotFoundError as error:
        reply(provider.refuse(str(error), "exists"))
    except PermissionError as error:
        reply(provider.refuse(str(error), "denied"))
    except TimeoutError as error:
        reply(provider.refuse(str(error), "conflict"))
    except Exception as error:
        reply(provider.refuse(str(error)[:300], "invalid"))
