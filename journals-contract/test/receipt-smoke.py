import json, os, pathlib, subprocess, sys, urllib.request
state=pathlib.Path('/home/ajmwagar/.mycelium/managed/jupyterlab-fpl')
env=os.environ.copy(); env.update({
 'JUPYTER_PROVIDER_FILE':'/home/ajmwagar/src/jupyterlab-deploy-1209/jupyter-mcp-provider.py',
 'JUPYTER_URL':'http://100.80.85.86:8921','JUPYTER_PUBLIC_URL':'https://jupyter-fpl.myc',
 'JUPYTER_ROOT':str(state/'principals/fpl/notebooks'),'JUPYTER_VFS_ROOT':'/home/ajmwagar/.local/share/fungos/desktops/fpl','JUPYTER_VFS_PREFIX':'','JUPYTER_DESKTOP':'fpl',
 'JUPYTER_STATE':str(state/'mcp-receipt-state.json'),'JUPYTER_LOCK':str(state/'mcp-receipt-locks'),'JUPYTER_VFS_BIN':'/home/ajmwagar/.local/bin/fungos-vfs',
 'JUPYTER_TOKEN':(state/'token').read_text().strip(),'MYCELIUM_MCP_SUBJECT':'journals-receipt-test','MYCELIUM_MCP_TENANT':'fpl'})
adapter='/home/ajmwagar/src/jupyterlab-deploy-1209/journals-contract/jupyter-mcp-journals-ipc.py'
p=subprocess.Popen([sys.executable,adapter],stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True,env=env)
def call(method,payload):
 p.stdin.write(json.dumps({'method':method,'payload':payload})+'\n'); p.stdin.flush(); o=json.loads(p.stdout.readline()); print(method,o.get('ok'),o.get('payload',{}).get('status') or o.get('payload',{}).get('error') or ''); return o
path='projects/reactive-devex/journals/fpl-shared-journal-1209.ipynb'
opened=call('open',{'path':path}); rev=opened['payload']['revision']; cell=opened['payload']['cells'][-1]
ex=call('execute',{'path':path,'revision':rev,'cell_id':cell['id'],'source':cell['source']})
rid=(ex.get('payload') or {}).get('receipt',{}).get('receipt_id'); kid=(ex.get('payload') or {}).get('kernel_id')
print('receipt',rid is not None,'kernel',bool(kid),'outputs',len((ex.get('payload') or {}).get('outputs',[])))
print('receipts',len(call('receipts',{'path':path,'limit':5})['payload']['receipts']))
p.stdin.close(); p.wait(timeout=5)
if kid:
 try:
  req=urllib.request.Request('http://100.80.85.86:8921/api/kernels/'+kid,headers={'Authorization':'token '+env['JUPYTER_TOKEN']},method='DELETE'); urllib.request.urlopen(req,timeout=5); print('kernel cleanup ok')
 except Exception as e: print('kernel cleanup',type(e).__name__)
