"""Authenticated Jupyter image picker backed by the existing Loam image API.

The picker is an allowlist over existing live images, not a second image
registry. Image state (pid, generation, scopes, records book, capabilities) is
read from loamd; the policy only says which existing image an authenticated
Jupyter user/desktop may see or attach.
"""
from __future__ import annotations

import json
import os
import subprocess
from pathlib import Path

import tornado.web
from jupyter_server.base.handlers import JupyterHandler
from jupyter_server.utils import url_path_join

LOAMD = os.environ.get("IMAGE_PICKER_LOAMD")
SOCKET = os.environ.get("IMAGE_PICKER_SOCKET")
POLICY = Path(os.environ.get("IMAGE_PICKER_POLICY", "")) if os.environ.get("IMAGE_PICKER_POLICY") else None
DESKTOP_LABEL = os.environ.get("IMAGE_PICKER_NODE", "agora-one")


def _run(args, timeout=8):
    try:
        result = subprocess.run(
            args, capture_output=True, text=True, timeout=timeout,
            env={**os.environ, "HOME": os.environ.get("HOME", "/home/ajmwagar")},
        )
        if result.returncode != 0:
            return None, result.stderr.strip()[:300]
        return json.loads(result.stdout), None
    except Exception as error:
        return None, type(error).__name__ + ": " + str(error)[:300]


def _policy():
    if POLICY is None or not POLICY.is_absolute() or not POLICY.is_file():
        raise RuntimeError("image picker policy is not configured")
    return json.loads(POLICY.read_text())


def _desktop_for(user):
    # This deployment has one shared Jupyter token and no FPL/SSO principal.
    # It is explicitly a single-user preview, not per-principal desktop scope.
    try:
        policy = _policy()
    except Exception:
        return None
    name = getattr(user, "username", "") or ""
    entry = policy.get("users", {}).get(name)
    if isinstance(entry, dict):
        return entry.get("desktop")
    return policy.get("default_desktop")


def _loamd(*args):
    return _run([LOAMD, *args, "--socket", SOCKET])


def _node_summary():
    data, _ = _run(["mycelium", "services", "--json"], timeout=6)
    if not isinstance(data, dict):
        return {"id": DESKTOP_LABEL, "source": "hostname"}
    for obs in data.get("observations", []):
        value = obs.get("value", {})
        if value.get("kind") == "jupyter":
            attrs = value.get("attributes", {})
            return {
                "id": attrs.get("node_id", DESKTOP_LABEL)[:12],
                "name": attrs.get("node_name") or DESKTOP_LABEL,
                "source": "mycelium-services",
            }
    return {"id": DESKTOP_LABEL, "source": "hostname"}


def _image_summary(image_id, entry, running):
    status, error = _loamd("image", "status", image_id)
    runtime = None
    if status and status.get("ok"):
        data = status.get("data", {})
        runtime = data.get("runtime")
        view = data.get("view", {})
    elif image_id in running:
        runtime = None
        view = running[image_id]
    else:
        return None
    plan, _ = _loamd("image", "plan", entry["spore"])
    capabilities = []
    if plan and plan.get("ok"):
        pdata = plan.get("data", {})
        for item in pdata.get("host", []) + pdata.get("imports", []):
            interface = item.get("interface")
            if interface:
                capabilities.append(interface)
        for item in pdata.get("refused", []):
            interface = item.get("interface")
            if interface:
                capabilities.append("refused:" + interface)
    result = {
        "id": image_id,
        "environment": entry.get("environment", "dev"),
        "label": entry.get("label", image_id),
        "attachable": "attach" in entry.get("allowed_actions", []),
        "running": image_id in running,
        "runtime": None,
        "capabilities": sorted(set(capabilities)),
    }
    if runtime:
        result["runtime"] = {
            "mode": view.get("mode") or runtime.get("mode"),
            "pid": runtime.get("pid"),
            "generation": runtime.get("generation"),
            "scopes": runtime.get("scopes", []),
            "records_linked": runtime.get("records_linked", False),
            "instance": (runtime.get("instance") or "")[:12],
        }
    elif view:
        result["runtime"] = {
            "mode": view.get("mode"),
            "pid": view.get("pid"),
            "generation": view.get("generation"),
            "scopes": [],
            "records_linked": bool(view.get("records_book")),
            "instance": "",
        }
    return result


def _authorized_images(desktop):
    policy = _policy()
    desktop_entry = policy.get("desktops", {}).get(desktop)
    if not isinstance(desktop_entry, dict):
        return None, "desktop is not authorized"
    allowed = desktop_entry.get("allowed_images", [])
    listed, error = _loamd("image", "list")
    if listed is None or not listed.get("ok"):
        return None, "image API unavailable"
    running = {item.get("id"): item for item in listed.get("data", {}).get("images", [])}
    images = []
    for image_id in allowed:
        entry = policy.get("images", {}).get(image_id)
        if not isinstance(entry, dict):
            continue
        if entry.get("environment") == "prod" and not desktop_entry.get("allow_prod", False):
            continue
        summary = _image_summary(image_id, entry, running)
        if summary is not None:
            images.append(summary)
    return images, None


class ImagePickerPage(JupyterHandler):
    @tornado.web.authenticated
    def get(self):
        self.set_header("Content-Type", "text/html; charset=UTF-8")
        self.finish(PAGE)


class SummaryHandler(JupyterHandler):
    @tornado.web.authenticated
    def get(self):
        desktop = _desktop_for(self.current_user)
        if not desktop:
            self.set_status(403)
            self.finish({"error": "desktop is not authorized"})
            return
        images, error = _authorized_images(desktop)
        if error:
            self.set_status(403)
            self.finish({"error": error})
            return
        self.finish({"desktop": desktop, "scope": "single_user_preview", "node": _node_summary(), "images": images})


class AttachHandler(JupyterHandler):
    @tornado.web.authenticated
    def post(self):
        try:
            body = json.loads(self.request.body or b"{}")
        except Exception:
            self.set_status(400)
            self.finish({"error": "invalid JSON"})
            return
        desktop = _desktop_for(self.current_user)
        requested_desktop = body.get("desktop")
        if not desktop or requested_desktop != desktop:
            self.set_status(403)
            self.finish({"error": "desktop is not authorized"})
            return
        image_id = body.get("image")
        policy = _policy()
        desktop_entry = policy.get("desktops", {}).get(desktop, {})
        entry = policy.get("images", {}).get(image_id)
        if not isinstance(entry, dict) or image_id not in desktop_entry.get("allowed_images", []):
            self.set_status(403)
            self.finish({"error": "image is not authorized"})
            return
        if "attach" not in entry.get("allowed_actions", []):
            self.set_status(403)
            self.finish({"error": "attach is not authorized for this image"})
            return
        if entry.get("environment") == "prod":
            self.set_status(403)
            self.finish({"error": "production attach requires a separate owner-approved action"})
            return
        listed, error = _loamd("image", "list")
        if listed is None or not listed.get("ok"):
            self.set_status(503)
            self.finish({"error": "image API unavailable"})
            return
        running = {item.get("id") for item in listed.get("data", {}).get("images", [])}
        if image_id in running:
            status, _ = _loamd("image", "status", image_id)
            self.finish({"attached": True, "image": image_id, "status": status.get("data") if status else None})
            return
        started, start_error = _loamd(
            "image", "start", entry["spore"], "--id", image_id,
            "--context", entry["context"],
        )
        if started is None or not started.get("ok"):
            self.set_status(503)
            self.finish({"error": "image start failed"})
            return
        status, _ = _loamd("image", "status", image_id)
        self.finish({"attached": True, "image": image_id, "status": status.get("data") if status else started.get("data")})


PAGE = """<!doctype html>
<html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Soil image picker</title>
<style>
body{font:14px/1.4 system-ui,sans-serif;margin:0;background:#f7f7f5;color:#222}
main{max-width:1100px;margin:24px auto;padding:0 20px}
h1{font-size:22px;margin:0 0 4px} .sub{color:#666;margin-bottom:18px}
.card{background:#fff;border:1px solid #ddd;border-radius:8px;padding:18px;margin-bottom:16px}
table{width:100%;border-collapse:collapse} th,td{text-align:left;padding:9px 8px;border-bottom:1px solid #eee;vertical-align:top}
th{font-size:12px;text-transform:uppercase;letter-spacing:.04em;color:#666}
.tag{display:inline-block;border:1px solid #bbb;border-radius:999px;padding:1px 8px;font-size:12px}
button{border:1px solid #333;background:#222;color:#fff;border-radius:6px;padding:6px 12px;cursor:pointer}
button:disabled{opacity:.4;cursor:default} .muted{color:#777} .err{color:#a00;white-space:pre-wrap}
code{font-size:12px;background:#f1f1f1;padding:1px 4px;border-radius:3px}
</style></head><body><main>
<h1>Soil image picker — single-user preview</h1>
<div class="sub">This is an explicitly single-user preview, not per-principal desktop scoping. Only policy-authorized images are listed. Metadata comes from the existing Loam image API. Attach may start an authorized non-production image if it is not already running; it does not patch or mutate image state.</div>
<div class="card" id="summary">Loading…</div>
<div class="card"><table><thead><tr><th>Desktop / node</th><th>Image / environment</th><th>Runtime</th><th>Capabilities</th><th></th></tr></thead><tbody id="rows"></tbody></table></div>
<div class="sub" id="note"></div>
</main>
<script>
const base = window.location.pathname.replace(/\\/+$/, '');
function esc(v){return String(v??'').replace(/[&<>\"']/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;','\"':'&quot;',"'":'&#39;'}[c]));}
function xsrf(){ const m=document.cookie.match(/(?:^|; )_xsrf=([^;]*)/); return m?decodeURIComponent(m[1]):''; }
async function api(path,opts){ const r=await fetch(base+'/api/'+path,{credentials:'same-origin',...opts,headers:{'Content-Type':'application/json','X-XSRFToken':xsrf(),...(opts&&opts.headers||{})}}); const j=await r.json().catch(()=>({error:'invalid response'})); if(!r.ok) throw new Error(j.error||('HTTP '+r.status)); return j; }
let current=null;
async function load(){ const el=document.getElementById('summary'); const rows=document.getElementById('rows'); try{ const s=await api('summary'); current=s; el.innerHTML='Desktop <code>'+esc(s.desktop)+'</code> · node <code>'+esc(s.node.id)+'</code> · '+s.images.length+' authorized image(s) · <span class="tag">single-user preview</span>'; rows.innerHTML=''; for(const im of s.images){ const tr=document.createElement('tr'); const rt=im.runtime||{}; tr.innerHTML='<td><code>'+esc(s.desktop)+'</code><br><span class="muted">'+esc(s.node.id)+'</span></td><td><b>'+esc(im.label)+'</b><br><code>'+esc(im.id)+'</code> <span class="tag">'+esc(im.environment)+'</span></td><td>'+(im.running?'<span class="tag">running</span> ':'<span class="muted">not started</span> ')+'<br><span class="muted">'+esc(rt.mode||'')+' pid '+esc(rt.pid==null?'—':rt.pid)+' gen '+esc(rt.generation==null?'—':rt.generation)+'</span></td><td>'+(im.capabilities.length?im.capabilities.map(c=>'<code>'+esc(c)+'</code>').join('<br>'):'<span class="muted">none</span>')+'</td><td></td>'; const btn=document.createElement('button'); btn.textContent=im.attachable?'Attach':'Read only'; btn.disabled=!im.attachable || im.environment==='prod'; btn.onclick=async()=>{btn.disabled=true;try{const r=await api('attach',{method:'POST',body:JSON.stringify({desktop:s.desktop,image:im.id})}); document.getElementById('note').textContent='Attached '+im.id+(r.attached?' · generation '+(r.status&&r.status.runtime?r.status.runtime.generation:'—'):''); await load();}catch(e){document.getElementById('note').textContent='Attach denied: '+e.message;btn.disabled=false;}}; tr.lastElementChild.appendChild(btn); rows.appendChild(tr);} }catch(e){el.innerHTML='<span class="err">'+e.message+'</span>';}
}
load();
</script></body></html>"""


def _load_jupyter_server_extension(serverapp):
    host = serverapp
    base = host.base_url
    host.web_app.add_handlers(".*$", [
        (url_path_join(base, "image-picker"), ImagePickerPage),
        (url_path_join(base, "image-picker/api/summary"), SummaryHandler),
        (url_path_join(base, "image-picker/api/attach"), AttachHandler),
    ])

# For jupyter_server's extension loader.
load_jupyter_server_extension = _load_jupyter_server_extension
