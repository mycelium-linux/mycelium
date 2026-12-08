# Generated for the optional JupyterLab managed install. The token is read from
# the environment by the lifecycle controller, never written into this file.
import os
import re
import sys
from pathlib import Path

c = get_config()  # noqa: F821
state = Path(os.environ["JUPYTERLAB_STATE"])
sys.path.insert(0, str(state / "runtime"))
from acl_hooks import post_save_hook, pre_save_hook  # noqa: E402

name = os.environ["JUPYTERLAB_LOGICAL_NAME"]
bind = os.environ["JUPYTERLAB_BIND_ADDR"]
port = int(os.environ["JUPYTERLAB_PORT"])
origin_host = re.escape(bind)
origin_name = re.escape(name)
c.ServerApp.ip = bind
c.ServerApp.port = port
c.ServerApp.port_retries = 0
c.ServerApp.open_browser = False
c.ServerApp.root_dir = os.environ["JUPYTERLAB_PRINCIPAL_ROOT"]
c.ServerApp.allow_remote_access = True
c.ServerApp.allow_origin = ""
c.ServerApp.allow_origin_pat = (
    rf"^(http://{origin_host}:{port}|http://\[{origin_host}\]:{port}|https://{origin_name}\.myc)$"
)
c.ServerApp.disable_check_xsrf = False
c.ServerApp.allow_credentials = True
c.ServerApp.terminals_enabled = False
c.ServerApp.default_url = "/lab"
c.ServerApp.websocket_ping_interval = 30
c.ServerApp.cull_idle_timeout = 3600
c.ServerApp.cull_interval = 300
c.IdentityProvider.token = os.environ["JUPYTERLAB_TOKEN"]
c.IdentityProvider.allow_password_change = False
c.FileContentsManager.use_atomic_writing = True
c.FileContentsManager.pre_save_hook = pre_save_hook
c.FileContentsManager.post_save_hook = post_save_hook

# Optional image picker. Disabled unless the installer explicitly enables it
# and supplies the host-owned policy. The policy references existing Loam image
# IDs; it is not a second image registry.
if os.environ.get("JUPYTERLAB_IMAGE_PICKER", "0") == "1":
    os.environ.setdefault("IMAGE_PICKER_POLICY", str(state / "image-picker-policy.json"))
    c.ServerApp.jpserver_extensions = {"image_picker": True}
