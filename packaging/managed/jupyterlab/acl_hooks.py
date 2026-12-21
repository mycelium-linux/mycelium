"""Per-principal storage gate for the optional JupyterLab managed install.

The root is one principal's directory, mode 0700. Saves stay inside it, refuse
symlinks, and are followed by an atomic-write/fsync/chmod post-save step. This
is deliberately small: the host owns the principal boundary; Jupyter owns the
file format.
"""
from pathlib import Path
import os
import stat
from tornado.web import HTTPError


def _root() -> Path:
    root = Path(os.environ["JUPYTERLAB_PRINCIPAL_ROOT"]).resolve()
    info = root.stat()
    if not root.is_dir():
        raise HTTPError(403, "principal notebook root is not a directory")
    if info.st_uid != os.getuid():
        raise HTTPError(403, "principal notebook root is not owned by this user")
    if stat.S_IMODE(info.st_mode) & 0o077:
        raise HTTPError(403, "principal notebook root must be mode 0700")
    return root


def _inside(root: Path, path: str) -> Path:
    target = (root / path).resolve(strict=False)
    if target != root and root not in target.parents:
        raise HTTPError(403, "notebook path escapes the principal root")
    parent = target.parent
    while parent != root:
        if parent.is_symlink():
            raise HTTPError(403, "notebook path traverses a symlink")
        parent = parent.parent
    if target.exists() and target.is_symlink():
        raise HTTPError(403, "notebook path is a symlink")
    return target


def pre_save_hook(model, path, contents_manager, **kwargs):
    """Refuse a save that would leave the principal root or cross a symlink."""
    _inside(_root(), path)
    return None


def post_save_hook(model, os_path, contents_manager, **kwargs):
    """Files are private; fsync the containing directory after the atomic rename."""
    target = Path(os_path)
    target.chmod(0o600)
    try:
        descriptor = os.open(target.parent, os.O_RDONLY)
        try:
            os.fsync(descriptor)
        finally:
            os.close(descriptor)
    except OSError:
        pass
