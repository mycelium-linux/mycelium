#!/home/ajmwagar/swiss-watch/jupyter-preview/venv/bin/python
"""Bounded Jupyter provider ABI for the existing Mycelium MCP provider registry.

One JSON request on stdin, one JSON answer on stdout. Credentials and the
Jupyter service token are leased by the registry from Geode and passed only in
JUPYTER_TOKEN; they are never returned. This provider is not a shell.
"""
from __future__ import annotations

import base64
import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile
import time
import uuid
from pathlib import Path

import requests
import websocket

URL = os.environ.get("JUPYTER_URL", "http://[fd7a:115c:a1f0:0:5aab:28ee:ebe3:a67f]:8888").rstrip("/")
PUBLIC_URL = os.environ.get("JUPYTER_PUBLIC_URL", URL).rstrip("/")
TOKEN = os.environ.get("JUPYTER_TOKEN", "")
ROOT = Path(os.environ.get("JUPYTER_ROOT", "/home/ajmwagar/swiss-watch/jupyter-preview/root")).resolve()
VFS_ROOT = os.environ.get("JUPYTER_VFS_ROOT", "/home/ajmwagar/.local/share/fungos/desktops/fpl")
VFS_BIN = os.environ.get("JUPYTER_VFS_BIN", "/home/ajmwagar/.local/bin/fungos-vfs")
VFS_PREFIX = os.environ.get("JUPYTER_VFS_PREFIX", "notebooks/")
STATE = Path(os.environ.get("JUPYTER_STATE", "/tmp/jupyter-mcp-state.json"))
LOCK = Path(os.environ.get("JUPYTER_LOCK", "/tmp/jupyter-mcp-locks"))
SUBJECT = os.environ.get("MYCELIUM_MCP_SUBJECT", "")
TENANT = os.environ.get("MYCELIUM_MCP_TENANT", "")
MAX_CELL = 65536
H = {"Authorization": "token " + TOKEN} if TOKEN else {}


def refuse(message, kind="invalid", **extra):
    return {"ok": False, "payload": {"error": kind, "message": message, **extra}}


def api(method, path, body=None, timeout=20):
    if not TOKEN:
        raise RuntimeError("no Geode-leased Jupyter credential")
    response = requests.request(method, URL + path, headers=H, json=body, timeout=timeout)
    if response.status_code in (401, 403):
        raise PermissionError("Jupyter denied this subject's credential")
    if response.status_code == 409:
        raise FileExistsError("notebook already exists")
    if not response.ok:
        try:
            message = response.json().get("message") or response.json().get("reason")
        except Exception:
            message = response.text[:200]
        raise RuntimeError(f"Jupyter HTTP {response.status_code}: {message}")
    if not response.content:
        return None, response.headers.get("ETag")
    return response.json(), response.headers.get("ETag")


def safe_path(path):
    if not isinstance(path, str) or not path.endswith(".ipynb") or len(path) > 512:
        raise ValueError("path must be a bounded .ipynb path")
    if path.startswith("/") or ".." in path or "\\" in path or "://" in path:
        raise ValueError("path must be relative and inside the notebook root")
    candidate = (ROOT / path).resolve()
    if candidate != ROOT and ROOT not in candidate.parents:
        raise ValueError("path escapes the notebook root")
    return path, candidate


def open_url(path):
    return PUBLIC_URL + "/lab/tree/" + requests.utils.quote(path)


def revision_of(headers, content):
    if headers:
        return headers
    return hashlib.sha256(json.dumps(content, sort_keys=True, separators=(",", ":")).encode()).hexdigest()


def acquire(path):
    LOCK.mkdir(parents=True, exist_ok=True)
    key = hashlib.sha256(path.encode()).hexdigest()[:24]
    target = LOCK / key
    deadline = time.time() + 3
    while True:
        try:
            target.mkdir()
            return target
        except FileExistsError:
            if time.time() > deadline:
                raise TimeoutError("notebook is locked by another provider request")
            time.sleep(0.05)


def release(target):
    try:
        target.rmdir()
    except FileNotFoundError:
        pass


def vfs_snapshot(path, content):
    # Snapshot the exact bytes Jupyter serves, not a re-serialized notebook.
    raw = None
    try:
        response = requests.get(URL + "/files/" + requests.utils.quote(path), headers=H, timeout=20)
        if response.ok:
            raw = response.content
    except Exception:
        pass
    if raw is None:
        raw = json.dumps(content, indent=1, ensure_ascii=False).encode() + b"\n"
    sha = hashlib.sha256(raw).hexdigest()
    with tempfile.NamedTemporaryFile(prefix="jupyter-mcp-", suffix=".ipynb", delete=False) as handle:
        handle.write(raw)
        temporary = handle.name
    try:
        destination = VFS_PREFIX + path
        result = subprocess.run(
            [VFS_BIN, "--root", VFS_ROOT, "put", "--media-type", "application/x-ipynb+json", temporary, destination],
            capture_output=True, text=True, timeout=20,
        )
        if result.returncode != 0:
            raise RuntimeError(result.stderr.strip()[:200] or "VFS snapshot failed")
        stat = subprocess.run(
            [VFS_BIN, "--root", VFS_ROOT, "stat", destination],
            capture_output=True, text=True, timeout=10,
        )
        cid = None
        if stat.returncode == 0:
            fields = stat.stdout.strip().split("\t")
            cid = fields[-1] if fields and fields[-1].startswith("blake3:") else None
        return {"path": destination, "sha256": sha, "cid": cid, "version": 1}
    finally:
        try:
            os.unlink(temporary)
        except FileNotFoundError:
            pass


def load_state():
    try:
        return json.loads(STATE.read_text())
    except Exception:
        return {"sessions": {}}


def save_state(state):
    STATE.parent.mkdir(parents=True, exist_ok=True)
    temporary = STATE.with_suffix(".tmp")
    temporary.write_text(json.dumps(state, indent=2, sort_keys=True) + "\n")
    os.chmod(temporary, 0o600)
    os.replace(temporary, STATE)


def notebook_list():
    out = []
    def walk(prefix="", depth=0):
        data, _ = api("GET", "/api/contents/" + requests.utils.quote(prefix) + "?content=1")
        for item in data.get("content", []) if isinstance(data.get("content"), list) else []:
            name = item.get("name", "")
            path = (prefix + "/" + name).strip("/")
            if item.get("type") == "directory" and depth < 4 and name != ".ipynb_checkpoints":
                walk(path, depth + 1)
            elif item.get("type") == "notebook" and name.endswith(".ipynb"):
                out.append({"path": path, "size": item.get("size"), "last_modified": item.get("last_modified")})
    walk()
    return sorted(out, key=lambda x: x["path"])


def cells_view(content):
    cells = []
    for index, cell in enumerate(content.get("cells", [])):
        source = cell.get("source", "")
        if isinstance(source, list):
            source = "".join(source)
        cells.append({
            "id": cell.get("id") or f"cell-{index}",
            "index": index,
            "type": cell.get("cell_type"),
            "source": source,
            "execution_count": cell.get("execution_count"),
            "outputs": cell.get("outputs", []) if cell.get("cell_type") == "code" else [],
        })
    return cells


def read_notebook(path):
    path, _ = safe_path(path)
    data, etag = api("GET", "/api/contents/" + requests.utils.quote(path) + "?content=1")
    content = data.get("content")
    if not isinstance(content, dict):
        raise ValueError("path is not a notebook")
    return content, revision_of(etag, content)


def get_session(session_id):
    session = load_state().get("sessions", {}).get(session_id)
    if not session or session.get("subject") != SUBJECT:
        raise PermissionError("session is not owned by this subject")
    return session


def kernel_execute(kernel_id, source, timeout=90):
    ws = websocket.create_connection(
        URL.replace("https://", "wss://").replace("http://", "ws://")
        + f"/api/kernels/{kernel_id}/channels?session_id={uuid.uuid4()}",
        header=[f"Authorization: token {TOKEN}"], timeout=timeout,
    )
    try:
        msg_id = str(uuid.uuid4())
        ws.send(json.dumps({
            "header": {"msg_id": msg_id, "username": "jupyter-mcp", "session": str(uuid.uuid4()),
                       "msg_type": "execute_request", "version": "5.3", "date": ""},
            "parent_header": {}, "metadata": {}, "channel": "shell",
            "content": {"code": source, "silent": False, "store_history": True,
                        "user_expressions": {}, "allow_stdin": False, "stop_on_error": True},
        }))
        outputs = []
        reply = None
        deadline = time.time() + timeout
        while time.time() < deadline:
            msg = json.loads(ws.recv())
            if msg.get("parent_header", {}).get("msg_id") != msg_id:
                continue
            kind = msg.get("msg_type")
            content = msg.get("content", {})
            if kind == "stream":
                outputs.append({"type": "stream", "name": content.get("name"), "text": content.get("text")})
            elif kind in ("execute_result", "display_data"):
                outputs.append({"type": kind, "data": content.get("data", {}), "metadata": content.get("metadata", {})})
            elif kind == "error":
                outputs.append({"type": "error", "ename": content.get("ename"), "evalue": content.get("evalue"),
                                "traceback": content.get("traceback", [])})
            elif kind == "execute_reply":
                reply = content
            elif kind == "status" and content.get("execution_state") == "idle" and reply is not None:
                break
        return outputs, reply
    finally:
        ws.close()


def method_discover(payload):
    return {"notebooks": notebook_list(), "desktop": os.environ.get("JUPYTER_DESKTOP", "fpl")}


def method_list(payload):
    return method_discover(payload)


def method_open(payload):
    value = method_read(payload)
    value["open_url"] = open_url(value["path"])
    return value


def method_read(payload):
    content, revision = read_notebook(payload.get("path"))
    return {"path": payload["path"], "revision": revision, "cells": cells_view(content), "metadata": content.get("metadata", {}), "open_url": open_url(payload["path"])}


def method_create(payload):
    path, target = safe_path(payload.get("path"))
    if target.exists():
        raise FileExistsError("notebook already exists")
    cells = payload.get("cells") or []
    for cell in cells:
        if not isinstance(cell, dict) or cell.get("cell_type") not in ("code", "markdown", "raw"):
            raise ValueError("cells must be code/markdown/raw objects")
        if len(str(cell.get("source", ""))) > MAX_CELL:
            raise ValueError("cell is too large")
    metadata = payload.get("metadata") or {"kernelspec": {"name": "soil", "display_name": "Soil (canonical typed execution)", "language": "soil"}}
    if (metadata.get("kernelspec") or {}).get("name") != "soil":
        raise PermissionError("only the canonical soil kernelspec is allowed")
    nb = {"cells": [{"cell_type": c["cell_type"], "id": c.get("id") or uuid.uuid4().hex[:8],
                      "metadata": c.get("metadata", {}), "source": c.get("source", ""),
                      **({"outputs": [], "execution_count": None} if c["cell_type"] == "code" else {})} for c in cells],
          "metadata": metadata, "nbformat": 4, "nbformat_minor": 5}
    data, etag = api("PUT", "/api/contents/" + requests.utils.quote(path), {"type": "notebook", "format": "json", "content": nb})
    content, revision = read_notebook(path)
    return {"path": path, "revision": revision, "open_url": open_url(path), "vfs": vfs_snapshot(path, content)}


def method_edit(payload):
    path, _ = safe_path(payload.get("path"))
    lock = acquire(path)
    try:
        content, current = read_notebook(path)
        if payload.get("revision") != current:
            raise TimeoutError("stale notebook revision; reload before editing")
        cell_id = payload.get("cell_id")
        if not isinstance(cell_id, str):
            raise ValueError("cell_id is required")
        source = payload.get("source")
        if not isinstance(source, str) or len(source) > MAX_CELL:
            raise ValueError("source must be bounded text")
        found = False
        for cell in content.get("cells", []):
            if cell.get("id") == cell_id:
                cell["source"] = source
                found = True
                break
        if not found:
            raise ValueError("cell id not found")
        data, _ = api("PUT", "/api/contents/" + requests.utils.quote(path), {"type": "notebook", "format": "json", "content": content})
        content, revision = read_notebook(path)
        return {"path": path, "revision": revision, "open_url": open_url(path), "vfs": vfs_snapshot(path, content)}
    finally:
        release(lock)


def _mutate_cell(payload, operation):
    path, _ = safe_path(payload.get("path"))
    lock = acquire(path)
    try:
        content, current = read_notebook(path)
        if payload.get("revision") != current:
            raise TimeoutError("stale notebook revision; reload before editing")
        cells = content.get("cells", [])
        cell_id = payload.get("cell_id")
        index = payload.get("index")
        if operation in ("insert", "move") and (not isinstance(index, int) or index < 0 or index > len(cells)):
            raise ValueError("index is out of bounds")
        if operation == "insert":
            source = payload.get("source")
            cell_type = payload.get("cell_type") or {"markdown": "markdown", "soil": "code"}.get(payload.get("source_kind"))
            if cell_type not in ("code", "markdown", "raw") or not isinstance(source, str) or len(source) > MAX_CELL:
                raise ValueError("insert needs bounded source and markdown/soil source_kind")
            new_id = payload.get("cell_id") or uuid.uuid4().hex[:8]
            if any(c.get("id") == new_id for c in cells):
                raise FileExistsError("cell id already exists")
            cell = {"cell_type": cell_type, "id": new_id, "metadata": {}, "source": source,
                    **({"outputs": [], "execution_count": None} if cell_type == "code" else {})}
            cells.insert(index, cell)
            cell_id = new_id
        elif operation in ("move", "delete"):
            if not isinstance(cell_id, str):
                raise ValueError("cell_id is required")
            found = next((i for i, c in enumerate(cells) if c.get("id") == cell_id), None)
            if found is None:
                raise ValueError("cell id not found")
            if operation == "move":
                cells.insert(index, cells.pop(found))
            else:
                cells.pop(found)
        else:
            raise ValueError("unsupported cell operation")
        api("PUT", "/api/contents/" + requests.utils.quote(path), {"type": "notebook", "format": "json", "content": content})
        content, revision = read_notebook(path)
        return {"path": path, "revision": revision, "cell_id": cell_id, "open_url": open_url(path),
                "vfs": vfs_snapshot(path, content)}
    finally:
        release(lock)


def method_insert(payload):
    return _mutate_cell(payload, "insert")


def method_move(payload):
    return _mutate_cell(payload, "move")


def method_delete(payload):
    return _mutate_cell(payload, "delete")


def method_kernels(payload):
    state = load_state()
    owned = []
    for session_id, session in state.get("sessions", {}).items():
        if session.get("subject") == SUBJECT:
            try:
                data, _ = api("GET", "/api/kernels/" + requests.utils.quote(session["kernel_id"]))
                owned.append({"session_id": session_id, "kernel_id": session["kernel_id"], "path": session.get("path"),
                              "name": data.get("name"), "execution_state": data.get("execution_state"),
                              "last_activity": data.get("last_activity")})
            except Exception:
                pass
    return {"kernels": owned}


def method_execute(payload):
    path, _ = safe_path(payload.get("path"))
    source = payload.get("source")
    if not isinstance(source, str) or not source or len(source) > MAX_CELL:
        raise ValueError("source must be non-empty and bounded")
    state = load_state()
    session_id = payload.get("session_id")
    if session_id:
        session = get_session(session_id)
        if session.get("path") != path:
            raise PermissionError("kernel session is not bound to this notebook path")
        kernel_id = session["kernel_id"]
    else:
        kernel_name = payload.get("kernel_name") or "soil"
        if kernel_name != "soil":
            raise PermissionError("only the canonical soil kernel is allowed")
        data, _ = api("POST", "/api/kernels", {"name": kernel_name})
        kernel_id = data["id"]
        session_id = uuid.uuid4().hex
        state.setdefault("sessions", {})[session_id] = {
            "subject": SUBJECT, "tenant": TENANT, "kernel_id": kernel_id,
            "path": path, "kernel_name": kernel_name, "created": int(time.time()),
        }
        save_state(state)
    started = int(time.time() * 1000)
    outputs, reply = kernel_execute(kernel_id, source)
    finished = int(time.time() * 1000)
    refs = sorted(set(re.findall(r"artifacts/[A-Za-z0-9._/-]+", source)))
    receipt = {"receipt_id": uuid.uuid4().hex, "path": path, "cell_id": payload.get("cell_id"),
               "kernel_id": kernel_id, "revision": payload.get("revision"), "status": (reply or {}).get("status"),
               "started_at_ms": started, "finished_at_ms": finished, "outputs": len(outputs),
               "vfs_refs": refs, "open_url": open_url(path)}
    state = load_state()
    receipts = state.setdefault("receipts", {})
    receipts[receipt["receipt_id"]] = {**receipt, "subject": SUBJECT, "tenant": TENANT}
    while len(receipts) > 100:
        receipts.pop(next(iter(receipts)))
    save_state(state)
    result = {"session_id": session_id, "kernel_id": kernel_id, "status": (reply or {}).get("status"),
              "outputs": outputs, "vfs_refs": refs, "receipt": receipt}
    if payload.get("save") is True:
        lock = acquire(path)
        try:
            content, current = read_notebook(path)
            expected = payload.get("revision") or current
            if expected != current:
                raise TimeoutError("stale notebook revision; executed output not saved")
            cell_id = payload.get("cell_id")
            if cell_id:
                for cell in content.get("cells", []):
                    if cell.get("id") == cell_id:
                        saved_outputs = []
                        count = (reply or {}).get("execution_count")
                        for output in outputs:
                            kind = output.get("type")
                            if kind == "stream":
                                saved_outputs.append({"output_type": "stream", "name": output.get("name") or "stdout", "text": output.get("text") or ""})
                            elif kind in ("execute_result", "display_data"):
                                saved_outputs.append({"output_type": kind, "data": output.get("data") or {}, "metadata": output.get("metadata") or {}, **({"execution_count": count} if kind == "execute_result" else {})})
                            elif kind == "error":
                                saved_outputs.append({"output_type": "error", "ename": output.get("ename") or "Error", "evalue": output.get("evalue") or "", "traceback": output.get("traceback") or []})
                        cell["outputs"] = saved_outputs
                        cell["execution_count"] = count
                        break
            api("PUT", "/api/contents/" + requests.utils.quote(path), {"type": "notebook", "format": "json", "content": content})
            _, result["revision"] = read_notebook(path)
            result["vfs"] = vfs_snapshot(path, content)
        finally:
            release(lock)
    return result


def method_receipts(payload):
    state = load_state()
    path = payload.get("path")
    rows = [r for r in state.get("receipts", {}).values()
            if r.get("subject") == SUBJECT and (path is None or r.get("path") == path)]
    rows.sort(key=lambda r: r.get("finished_at_ms", 0), reverse=True)
    return {"receipts": rows[:int(payload.get("limit") or 20)]}


def method_save(payload):
    path, _ = safe_path(payload.get("path"))
    content, revision = read_notebook(path)
    return {"path": path, "revision": revision, "vfs": vfs_snapshot(path, content)}


def method_interrupt(payload):
    session = get_session(payload.get("session_id"))
    api("POST", "/api/kernels/" + requests.utils.quote(session["kernel_id"]) + "/interrupt", {})
    return {"interrupted": True, "session_id": payload["session_id"], "kernel_id": session["kernel_id"]}


METHODS = {"discover": method_discover, "list": method_list, "read": method_read,
           "open": method_open, "create": method_create, "edit": method_edit,
           "insert": method_insert, "move": method_move, "delete": method_delete,
           "kernels": method_kernels, "execute": method_execute, "receipts": method_receipts,
           "save": method_save, "interrupt": method_interrupt}


def main():
    try:
        request = json.load(sys.stdin)
        method = request.get("method")
        if method not in METHODS:
            raise ValueError("unsupported Jupyter provider method")
        payload = METHODS[method](request.get("payload") or {})
        print(json.dumps({"ok": True, "payload": payload}, separators=(",", ":")))
        return 0
    except FileExistsError as error:
        print(json.dumps(refuse(str(error), "exists"), separators=(",", ":")))
    except PermissionError as error:
        print(json.dumps(refuse(str(error), "denied"), separators=(",", ":")))
    except TimeoutError as error:
        print(json.dumps(refuse(str(error), "conflict"), separators=(",", ":")))
    except Exception as error:
        print(json.dumps(refuse(str(error)[:300], "invalid"), separators=(",", ":")))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
