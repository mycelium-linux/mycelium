# Journals install repo binding

The repository is an installation binding, never a constant in the sync worker.
Schema: `mycelium.journals.install.v1`
(`schema/journals-install.schema.json`).

## Supported installer modes

```text
existing-private   select an existing authorized private Forge repository
create-private     create a new private repo through the existing Forge account
vfs-only           no Git remote; durable local VFS outbox only
```

No mode silently copies data. Binding changes update configuration only and
require `--approve-change` when replacing a non-null binding. Data migration is
a separate reviewed action.

## Canonical config

```json
{
  "schema": "mycelium.journals.install.v1",
  "installation_id": "jupyterlab-fpl-8921",
  "desktop": "fpl",
  "binding": {
    "mode": "existing",
    "provider": "forge",
    "owner": "FuturePresentLabs",
    "name": "journals",
    "remote": "https://github.com/FuturePresentLabs/journals.git",
    "branch": "master",
    "path_prefix": "fpl",
    "visibility": "private"
  },
  "paths": {
    "notebook_root": "<installation notebook root>",
    "vfs_root": "<Desktop VFS root>",
    "worktree": "<local Git working tree>"
  },
  "sync": {
    "enabled": true,
    "push": true,
    "debounce_seconds": 5,
    "forced_push": false,
    "hydration_writes": false,
    "allow_public_repo": false,
    "allow_personal_data": false,
    "commit_policy": "one-commit-per-debounced-batch",
    "allow": ["projects/reactive-devex/journals/fpl-shared-journal-1209.ipynb"]
  }
}
```

FPL default suggestion is `FuturePresentLabs/journals`. Personal is a separate
installation and defaults to VFS-only until an owner creates its own private
repo. A Personal binding must never point at the shared FPL repo.

## CLI

```sh
journals_install.py inspect --config <config>
journals_install.py verify --config <config>              # Forge private/access + dirty tree
journals_install.py verify --config <config> --offline    # local-only check
journals_install.py bind-existing --config <config> --owner O --name R --dry-run
journals_install.py bind-existing --config <config> --owner O --name R --approve-change
journals_install.py create-private --config <config> --owner O --name R --dry-run --approve-change
journals_install.py create-private --config <config> --owner O --name R --approve-change
journals_install.py vfs-only --config <config> --approve-change
```

`create-private --dry-run` does not call the Forge. A real create uses the
existing Forge token/API; no new registry or forge is introduced.

## Safe migration

1. Inspect and verify current binding.
2. `--dry-run` the proposed binding.
3. Obtain owner approval and explicitly pass `--approve-change`.
4. Update config only; do not copy notebooks or push.
5. Review `git status` in the worktree; dirty work is preserved.
6. Run the worker separately after review.

## Actual checks

```text
FPL inspect: FuturePresentLabs/journals, private=true, permissions push/admin
FPL verify: remote_ok=true, worktree dirty work detected/preserved
Personal verify: binding=null, sync disabled, remote_ok=true
vfs-only without approval: refused, no migration/push
vfs-only with approval on temp config: config-only change
FPL worker with config: pending 0 -> no commit
Personal worker with config: skipped, no Git publication
```
