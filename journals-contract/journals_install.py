#!/usr/bin/env python3
"""Journals installation repo binding.

Config is a binding per installation; no repository is hardcoded in the sync
worker. This tool offers inspect, existing-private binding, create-private in
the existing Forge, and VFS-only/local mode. It never copies notebooks, never
pushes, and requires --approve-change to replace an existing binding.
"""
from __future__ import annotations
import argparse, json, os, pathlib, subprocess, sys, urllib.error, urllib.request

SCHEMA = "mycelium.journals.install.v1"
TOKEN_FILE = os.environ.get("JOURNALS_FORGE_TOKEN_FILE", "/home/ajmwagar/gitmyc/github-token")


def load(path: pathlib.Path) -> dict:
    d = json.loads(path.read_text())
    if d.get("schema") != SCHEMA:
        raise SystemExit(f"unsupported config schema: {d.get('schema')}")
    return d


def save(path: pathlib.Path, d: dict) -> None:
    tmp = path.with_suffix(".tmp")
    tmp.write_text(json.dumps(d, indent=2, sort_keys=True) + "\n")
    os.chmod(tmp, 0o600); os.replace(tmp, path)


def forge_request(method: str, path: str, body: dict | None = None) -> tuple[int, dict]:
    token = pathlib.Path(TOKEN_FILE).read_text().strip()
    data = json.dumps(body).encode() if body is not None else None
    req = urllib.request.Request("https://api.github.com" + path, data=data, method=method,
        headers={"Authorization": "Bearer " + token, "Accept": "application/vnd.github+json",
                 "Content-Type": "application/json"})
    try:
        with urllib.request.urlopen(req, timeout=20) as r:
            return r.status, json.loads(r.read() or b"{}")
    except urllib.error.HTTPError as e:
        try: return e.code, json.loads(e.read() or b"{}")
        except Exception: return e.code, {"message": "HTTP error"}


def inspect(path: pathlib.Path) -> dict:
    d = load(path)
    b = d.get("binding")
    out = {"config": str(path), "schema": d["schema"], "installation_id": d["installation_id"],
           "desktop": d["desktop"], "binding": b, "paths": d["paths"], "sync": d["sync"]}
    if b:
        status, repo = forge_request("GET", f"/repos/{b['owner']}/{b['name']}")
        out["remote"] = {"status": status, "private": repo.get("private"),
                         "full_name": repo.get("full_name"), "default_branch": repo.get("default_branch"),
                         "permissions": repo.get("permissions"), "message": repo.get("message")}
        out["remote_ok"] = status == 200 and repo.get("private") is True
    else:
        out["remote"] = None; out["remote_ok"] = True
    return out


def require_approval(d: dict, new_binding: dict | None, approve: bool) -> None:
    old = d.get("binding")
    if old == new_binding: return
    if old is not None and not approve:
        raise SystemExit("binding change requires --approve-change; no migration or push was performed")


def bind_existing(path: pathlib.Path, a) -> dict:
    d = load(path); b = d.get("binding")
    new = {"mode": "existing", "provider": "forge", "owner": a.owner, "name": a.name,
           "remote": f"https://github.com/{a.owner}/{a.name}.git", "branch": a.branch,
           "path_prefix": a.path_prefix, "visibility": "private"}
    require_approval(d, new, a.approve_change)
    status, repo = forge_request("GET", f"/repos/{a.owner}/{a.name}")
    if status != 200 or repo.get("private") is not True:
        raise SystemExit(f"forge repo is not an accessible private repo: status={status} private={repo.get('private')} message={repo.get('message')}")
    if a.dry_run: return {"changed": False, "dry_run": True, "binding": new, "remote": repo.get("full_name")}
    d["binding"] = new; d["desktop"] = a.desktop or d["desktop"]
    d["sync"]["enabled"] = True; d["sync"]["push"] = True; d["sync"]["allow_public_repo"] = False
    save(path, d); return {"changed": True, "binding": new}


def create_private(path: pathlib.Path, a) -> dict:
    d = load(path); owner = a.owner; name = a.name
    new = {"mode": "create", "provider": "forge", "owner": owner, "name": name,
           "remote": f"https://github.com/{owner}/{name}.git", "branch": a.branch,
           "path_prefix": a.path_prefix, "visibility": "private"}
    require_approval(d, new, a.approve_change)
    if a.dry_run:
        return {"changed": False, "dry_run": True, "created": False, "binding": new, "would_create_private": f"{owner}/{name}"}
    status, repo = forge_request("POST", f"/orgs/{owner}/repos" if a.org else "/user/repos",
        {"name": name, "private": True, "description": "Private Desktop Journals", "auto_init": True})
    if status not in (200, 201) or repo.get("private") is not True:
        raise SystemExit(f"private repo creation failed: status={status} message={repo.get('message')}")
    d["binding"] = new; d["desktop"] = a.desktop or d["desktop"]
    d["sync"]["enabled"] = True; d["sync"]["push"] = True
    save(path, d); return {"changed": True, "created": True, "binding": new, "private": True}


def vfs_only(path: pathlib.Path, a) -> dict:
    d = load(path)
    require_approval(d, None, a.approve_change)
    if a.dry_run: return {"changed": False, "dry_run": True, "binding": None, "mode": "vfs-only"}
    d["binding"] = None; d["sync"]["enabled"] = False; d["sync"]["push"] = False
    d["sync"]["commit_policy"] = "no-commit"
    save(path, d); return {"changed": True, "binding": None, "mode": "vfs-only"}


def verify(path: pathlib.Path, a) -> dict:
    d = load(path); b = d.get("binding"); out = {"config": str(path), "binding": b, "offline": a.offline}
    if b:
        if not a.offline:
            status, repo = forge_request("GET", f"/repos/{b['owner']}/{b['name']}")
            out["remote"] = {"status": status, "private": repo.get("private"), "permissions": repo.get("permissions"),
                             "default_branch": repo.get("default_branch"), "message": repo.get("message")}
            out["remote_ok"] = status == 200 and repo.get("private") is True
        if b.get("visibility") != "private": out["remote_ok"] = False
    else:
        out["remote_ok"] = True
    wt = pathlib.Path(d["paths"]["worktree"])
    if wt.exists():
        r = subprocess.run(["git", "-C", str(wt), "status", "--porcelain"], capture_output=True, text=True)
        out["worktree_dirty"] = bool(r.stdout.strip())
        r = subprocess.run(["git", "-C", str(wt), "rev-parse", "--abbrev-ref", "HEAD"], capture_output=True, text=True)
        out["branch"] = r.stdout.strip()
    out["sync_enabled"] = d["sync"]["enabled"]
    out["forced_push"] = d["sync"]["forced_push"]
    out["hydration_writes"] = d["sync"]["hydration_writes"]
    out["allow_personal_data"] = d["sync"]["allow_personal_data"]
    return out


def repl(path: pathlib.Path) -> int:
    print("journals-install> inspect | bind-existing | create-private | vfs-only | verify | quit", file=sys.stderr)
    for line in sys.stdin:
        parts = line.split()
        if not parts: continue
        cmd = parts[0]
        if cmd in ("quit", "exit"): break
        # REPL intentionally requires explicit arguments for mutating operations.
        if cmd == "inspect":
            print(json.dumps(inspect(path), indent=2))
        elif cmd == "verify":
            print(json.dumps(verify(path, argparse.Namespace(offline=False)), indent=2))
        else:
            print(json.dumps({"error": "REPL supports inspect/verify; use the documented CLI for mutating binding changes"}, indent=2))
    return 0


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("command", choices=["inspect", "bind-existing", "create-private", "vfs-only", "verify", "repl"])
    ap.add_argument("--config", default="/home/ajmwagar/journals-git/fpl.install.json")
    ap.add_argument("--owner", default="FuturePresentLabs")
    ap.add_argument("--name", default="journals")
    ap.add_argument("--branch", default="master")
    ap.add_argument("--path-prefix", default="fpl")
    ap.add_argument("--desktop", choices=["fpl", "personal"])
    ap.add_argument("--org", action="store_true", default=True)
    ap.add_argument("--dry-run", action="store_true")
    ap.add_argument("--approve-change", action="store_true")
    ap.add_argument("--offline", action="store_true")
    a = ap.parse_args(); path = pathlib.Path(a.config)
    if a.command == "inspect": result = inspect(path)
    elif a.command == "bind-existing": result = bind_existing(path, a)
    elif a.command == "create-private": result = create_private(path, a)
    elif a.command == "vfs-only": result = vfs_only(path, a)
    elif a.command == "verify": result = verify(path, a)
    else: return repl(path)
    print(json.dumps(result, indent=2, sort_keys=True)); return 0


if __name__ == "__main__":
    raise SystemExit(main())
