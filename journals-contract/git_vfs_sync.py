#!/usr/bin/env python3
"""Durable, debounced FPL Journals VFS -> Git outbox worker.

Narrow slice:
  * only .ipynb files under an allowlisted FPL notebook root;
  * VFS `pending` is the durable change outbox (the existing sync_queue);
  * commits exact notebook bytes into a private Git working tree;
  * idempotent: identical bytes do not produce a second commit;
  * never resets/stashes dirty work and never force-pushes;
  * one commit per debounce batch; acknowledgements happen only after commit.
No Personal notebook path is accepted.
"""
from __future__ import annotations

import argparse, hashlib, json, os, pathlib, subprocess, sys, time

VFS = os.environ.get("FUNGOS_VFS_BIN", "/home/ajmwagar/.local/bin/fungos-vfs")
MAX_FILE = 8 * 1024 * 1024
ALLOW_PREFIX = "projects/reactive-devex/journals/"


def run(args, *, cwd=None, env=None):
    return subprocess.run(args, cwd=cwd, env=env, capture_output=True, text=True, timeout=60)


def sha(path: pathlib.Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def load(path: pathlib.Path) -> dict:
    try:
        return json.loads(path.read_text())
    except Exception:
        return {"files": {}, "last_commit": None, "acked": []}


def save(path: pathlib.Path, data: dict) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(".tmp")
    tmp.write_text(json.dumps(data, indent=2, sort_keys=True) + "\n")
    os.chmod(tmp, 0o600)
    os.replace(tmp, path)


def pending(vfs_root: pathlib.Path, allow: tuple[str, ...]) -> list[dict]:
    r = run([VFS, "--root", str(vfs_root), "pending", "--limit", "5000"])
    if r.returncode != 0:
        raise RuntimeError((r.stderr or r.stdout)[:300])
    data = json.loads(r.stdout or "[]")
    return [x for x in data if isinstance(x, dict) and str(x.get("path", "")).endswith(".ipynb")
            and (not allow or str(x.get("path", "")) in allow)]


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--config", default=os.environ.get("JOURNALS_INSTALL_CONFIG", ""))
    ap.add_argument("--repo")
    ap.add_argument("--notebook-root")
    ap.add_argument("--vfs-root")
    ap.add_argument("--state")
    ap.add_argument("--prefix", default=None)
    ap.add_argument("--debounce", type=float, default=None)
    ap.add_argument("--allow", action="append", default=[], help="exact notebook paths to sync")
    ap.add_argument("--once", action="store_true")
    ap.add_argument("--push", action="store_true")
    ap.add_argument("--direct-remote", default=os.environ.get("JOURNALS_DIRECT_REMOTE", ""))
    a = ap.parse_args()
    if a.config:
        cfg = json.loads(pathlib.Path(a.config).read_text())
        if cfg.get("schema") != "mycelium.journals.install.v1":
            raise SystemExit("unsupported install config schema")
        if cfg.get("desktop") != "fpl" or not cfg.get("sync", {}).get("enabled"):
            print(json.dumps({"skipped": "binding disabled for this Desktop installation", "desktop": cfg.get("desktop")}, indent=2)); return 0
        a.repo = a.repo or cfg["paths"]["worktree"]
        a.notebook_root = a.notebook_root or cfg["paths"]["notebook_root"]
        a.vfs_root = a.vfs_root or cfg["paths"]["vfs_root"]
        a.state = a.state or str(pathlib.Path(cfg["paths"]["worktree"]).parent / "sync-state.json")
        a.prefix = a.prefix or cfg["binding"]["path_prefix"]
        a.debounce = cfg["sync"]["debounce_seconds"] if a.debounce is None else a.debounce
        a.allow = a.allow or list(cfg["sync"].get("allow") or [])
        a.push = a.push or bool(cfg["sync"].get("push"))
        a.direct_remote = a.direct_remote or cfg["binding"].get("remote", "")
    for name in ("repo", "notebook_root", "vfs_root", "state"):
        if not getattr(a, name): raise SystemExit(f"--{name.replace('_', '-')} or --config is required")
    a.prefix = a.prefix or "fpl"; a.debounce = 5.0 if a.debounce is None else a.debounce
    repo = pathlib.Path(a.repo).resolve()
    root = pathlib.Path(a.notebook_root).resolve()
    vfs = pathlib.Path(a.vfs_root).resolve()
    state_path = pathlib.Path(a.state)
    state = load(state_path)
    files = state.setdefault("files", {})
    results = {"pending": 0, "commits": [], "acked": [], "skipped": [], "push": None, "dirty_preserved": False}
    try:
        events = pending(vfs, tuple(a.allow) or (ALLOW_PREFIX,))
    except Exception as e:
        results["error"] = f"vfs pending: {e}"
        print(json.dumps(results, indent=2)); return 1
    results["pending"] = len(events)
    # Coalesce a burst before taking the snapshot. This is the debounce boundary.
    if events and a.debounce > 0:
        time.sleep(min(a.debounce, 30))
        events = pending(vfs, tuple(a.allow) or (ALLOW_PREFIX,))
        results["pending_after_debounce"] = len(events)
    changed = []
    for event in events:
        rel = str(event["path"])
        src = root / rel
        if not src.is_file() or src.stat().st_size > MAX_FILE:
            results["skipped"].append({"path": rel, "reason": "missing-or-too-large"})
            continue
        digest = sha(src)
        if files.get(rel) == digest:
            results["skipped"].append({"path": rel, "reason": "unchanged"})
            continue
        changed.append((rel, src, digest, event))
    if not changed:
        save(state_path, state)
        print(json.dumps(results, indent=2)); return 0
    # Copy exact bytes only. Never reset or stash unrelated dirty work.
    for rel, src, digest, event in changed:
        dest = repo / a.prefix / rel
        dest.parent.mkdir(parents=True, exist_ok=True)
        if not dest.exists() or dest.read_bytes() != src.read_bytes():
            dest.write_bytes(src.read_bytes())
    status = run(["git", "status", "--porcelain"], cwd=repo)
    results["dirty_preserved"] = bool(status.stdout.strip())
    add = run(["git", "add", "--"] + [str(pathlib.Path(a.prefix) / rel) for rel, *_ in changed], cwd=repo)
    if add.returncode != 0:
        results["error"] = (add.stderr or add.stdout)[:400]
        print(json.dumps(results, indent=2)); return 1
    staged = run(["git", "diff", "--cached", "--quiet"], cwd=repo)
    if staged.returncode == 0:
        results["skipped"].append({"reason": "already-committed"})
        # A prior run may have committed locally and failed before remote push.
        if a.push:
            env = os.environ.copy(); env.setdefault("GIT_TERMINAL_PROMPT", "0")
            push = run(["git", "push", "origin", "HEAD:master"], cwd=repo, env=env)
            if push.returncode != 0 and a.direct_remote:
                env["GIT_ASKPASS"] = os.environ.get("JOURNALS_TOKEN_ASKPASS", "/tmp/git-token-askpass")
                direct = run(["git", "push", a.direct_remote, "HEAD:master"], cwd=repo, env=env)
                push = direct
            results["push"] = {"ok": push.returncode == 0, "log": (push.stderr or push.stdout)[-300:]}
            if push.returncode != 0:
                results["error"] = "retry push failed; pending outbox retained, no force push"
                save(state_path, state); print(json.dumps(results, indent=2)); return 1
            for rel, src, digest, event in changed:
                files[rel] = digest
            ids = [str(event.get("id")) for _, _, _, event in changed if event.get("id") is not None]
            if ids:
                ack = run([VFS, "--root", str(vfs), "ack"] + ids)
                results["acked"] = ids if ack.returncode == 0 else []
            state["last_commit"] = run(["git", "rev-parse", "HEAD"], cwd=repo).stdout.strip()
        save(state_path, state)
        print(json.dumps(results, indent=2)); return 0
    msg = "journals: sync " + ", ".join(rel for rel, *_ in changed)
    commit = run(["git", "commit", "-m", msg], cwd=repo)
    if commit.returncode != 0:
        results["error"] = (commit.stderr or commit.stdout)[:400]
        print(json.dumps(results, indent=2)); return 1
    head = run(["git", "rev-parse", "HEAD"], cwd=repo).stdout.strip()
    results["commits"].append({"sha": head, "paths": [rel for rel, *_ in changed]})
    # Push before acknowledgement: a local commit is not a durable delivery.
    # Push normal, never force. Prefer the direct authorized upstream only when
    # the existing gitmycd write path is unavailable (known 400 push bug).
    push_ok = True
    if a.push:
        env = os.environ.copy()
        env.setdefault("GIT_TERMINAL_PROMPT", "0")
        push = run(["git", "push", "origin", "HEAD:master"], cwd=repo, env=env)
        results["push"] = {"mode": "gitmycd", "ok": push.returncode == 0, "log": (push.stderr or push.stdout)[-300:]}
        if push.returncode != 0 and a.direct_remote:
            env["GIT_ASKPASS"] = os.environ.get("JOURNALS_TOKEN_ASKPASS", "/tmp/git-token-askpass")
            direct = run(["git", "push", a.direct_remote, "HEAD:master"], cwd=repo, env=env)
            results["push"] = {"mode": "direct-authorized-upstream", "ok": direct.returncode == 0, "gitmycd_error": (push.stderr or push.stdout)[-300:], "log": (direct.stderr or direct.stdout)[-300:]}
            if direct.returncode != 0:
                push_ok = False
                results["error"] = "push failed; commit retained locally, no force push"
        if push.returncode != 0 and not a.direct_remote:
            push_ok = False
            results["error"] = "push failed; commit retained locally, no force push"
    if not push_ok:
        save(state_path, state)
        print(json.dumps(results, indent=2)); return 1
    ids = [str(event.get("id")) for _, _, _, event in changed if event.get("id") is not None]
    if ids:
        ack = run([VFS, "--root", str(vfs), "ack"] + ids)
        if ack.returncode == 0:
            results["acked"] = ids
    for rel, src, digest, event in changed:
        files[rel] = digest
    state["last_commit"] = head
    save(state_path, state)
    print(json.dumps(results, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
