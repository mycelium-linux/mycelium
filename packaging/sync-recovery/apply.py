#!/usr/bin/env python3
"""Apply the versioned sync-recovery desired config, or dry-run it.

This is a config migration, not an updater and not a binary installer. The
release package/OTA owns binary delivery; this script only verifies that the
running soil-sync digest is the released one, backs up config, writes desired
config atomically, and proves the Records outbox/sync_peers did not move.
"""
import argparse, hashlib, json, os, pathlib, shutil, sqlite3, subprocess, sys, tempfile, time

ROOT = pathlib.Path(__file__).resolve().parent
MIGRATION = ROOT / "migrations/20261206-fpl-trust-storm.json"

def sha(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()

def expand(text, home, config):
    return text.replace("@HOME@", str(home)).replace("@CONFIG@", str(config))

def db_snapshot(home):
    db = home / ".local/share/fungos/records/records.sqlite3"
    if not db.is_file():
        return {"present": False}
    c = sqlite3.connect(f"file:{db}?mode=ro", uri=True, timeout=10)
    out = {
        "present": True,
        "outbox": c.execute("select book_id,peer_id,op_id,attempts,next_attempt_hlc from outbox order by book_id,peer_id,op_id").fetchall(),
        "sync_peers": c.execute("select book_id,peer_id from sync_peers order by book_id,peer_id").fetchall(),
        "meta": c.execute("select key,value from meta order by key").fetchall(),
    }
    c.close()
    return out

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--role", required=True, choices=["neo", "studio", "agora"])
    ap.add_argument("--home", default=str(pathlib.Path.home()))
    ap.add_argument("--soil-sync", default=None, help="running/released soil-sync binary to verify")
    ap.add_argument("--artifact-digest", default=None, help="expected sha256 for the target")
    ap.add_argument("--write", action="store_true")
    ap.add_argument("--activate", action="store_true")
    ap.add_argument("--restore", default=None, help="backup manifest from a prior --write")
    args = ap.parse_args()
    home = pathlib.Path(args.home).resolve()
    mig = json.loads(MIGRATION.read_text())
    role = mig["roles"][args.role]

    if args.artifact_digest:
        if not args.soil_sync or not pathlib.Path(args.soil_sync).is_file():
            sys.exit("artifact digest requested but --soil-sync is missing")
        got = sha(args.soil_sync)
        if got != args.artifact_digest:
            sys.exit(f"soil-sync digest mismatch: got {got} want {args.artifact_digest}")
        print(f"artifact digest OK {got}")

    before = db_snapshot(home)
    stamp = time.strftime("%Y%m%dT%H%M%SZ", time.gmtime())
    manifest = {"schema": "mycelium.sync-recovery.backup.v1", "migration": mig["id"], "role": args.role, "created_at": stamp, "files": [], "db_before": before}
    if args.restore:
        b = json.loads(pathlib.Path(args.restore).read_text())
        for item in b["files"]:
            dst = pathlib.Path(item["destination"])
            if item["existed"]:
                shutil.copy2(item["backup"], dst)
            elif dst.exists():
                dst.unlink()
        print(f"restored {len(b['files'])} files from {args.restore}")
        return

    for item in role["files"]:
        src = ROOT / item["source"]
        config = pathlib.Path(expand(item["config"], home, home / ".config/fungos"))
        dst = pathlib.Path(expand(item["destination"], home, config))
        text = expand(src.read_text(), home, config)
        existed = dst.exists()
        same = False
        if existed:
            if dst.suffix == ".json":
                try:
                    same = json.loads(dst.read_text()) == json.loads(text)
                except json.JSONDecodeError:
                    same = False
            else:
                same = dst.read_text() == text
        print(f"{'same' if same else 'change'} {dst}")
        if not same:
            backup = dst.with_name(dst.name + f".bak-sync-recovery-{mig['id']}-{stamp}")
            manifest["files"].append({"destination": str(dst), "existed": existed, "backup": str(backup) if existed else None})
            if args.write:
                dst.parent.mkdir(parents=True, exist_ok=True)
                if existed:
                    shutil.copy2(dst, backup)
                tmp = dst.with_name(dst.name + ".tmp")
                tmp.write_text(text)
                os.chmod(tmp, int(item["mode"], 8))
                tmp.replace(dst)
        elif not args.write:
            pass

    after = db_snapshot(home)
    if before != after:
        sys.exit("refusing: outbox/sync_peers/meta changed during config migration")
    print("invariant OK: outbox/sync_peers/meta unchanged")
    if not args.write:
        print("dry-run: no files written")
        return
    mpath = home / ".local/share/fungos/sync-recovery-backups" / f"{mig['id']}-{args.role}-{stamp}.json"
    mpath.parent.mkdir(parents=True, exist_ok=True)
    mpath.write_text(json.dumps(manifest, indent=2) + "\n")
    print(f"backup manifest {mpath}")
    if args.activate:
        for cmd in role["activate"]:
            print("activate:", cmd)
            subprocess.run(cmd, shell=True, check=True)
    else:
        print("not activated: pass --activate after OTA owner approval")

if __name__ == "__main__":
    main()
