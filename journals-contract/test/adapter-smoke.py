import json, os, pathlib, subprocess, sys, time, urllib.request
state=pathlib.Path('/home/ajmwagar/.mycelium/managed/jupyterlab-fpl')
env=os.environ.copy()
env.update({
 'JUPYTER_PROVIDER_FILE':'/home/ajmwagar/src/jupyterlab-deploy-1209/jupyter-mcp-provider.py',
 'JUPYTER_URL':'http://100.80.85.86:8921',
 'JUPYTER_PUBLIC_URL':'https://jupyter-fpl.myc',
 'JUPYTER_ROOT':str(state/'principals/fpl/notebooks'),
 'JUPYTER_VFS_ROOT':'/home/ajmwagar/.local/share/fungos/desktops/fpl',
 'JUPYTER_VFS_PREFIX':'',
 'JUPYTER_DESKTOP':'fpl',
 'JUPYTER_STATE':str(state/'mcp-state.json'),
 'JUPYTER_LOCK':str(state/'mcp-locks'),
 'JUPYTER_VFS_BIN':'/home/ajmwagar/.local/bin/fungos-vfs',
 'JUPYTER_TOKEN':(state/'token').read_text().strip(),
 'MYCELIUM_MCP_SUBJECT':'journals-contract-test',
 'MYCELIUM_MCP_TENANT':'fpl',
})
adapter='/home/ajmwagar/src/jupyterlab-deploy-1209/journals-contract/jupyter-mcp-journals-ipc.py'
p=subprocess.Popen([sys.executable,adapter],stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True,env=env)
def call(method,payload=None):
    p.stdin.write(json.dumps({'method':method,'payload':payload or {}})+'\n'); p.stdin.flush()
    line=p.stdout.readline()
    if not line: raise RuntimeError('adapter ended: '+p.stderr.read()[:300])
    obj=json.loads(line)
    print(method,obj.get('ok'), (obj.get('payload',{}).get('error') or obj.get('payload',{}).get('status') or ''))
    return obj
path='projects/reactive-devex/journals/journals-contract-test-1209.ipynb'
# clean prior test file through contents API, without printing token
try:
    req=urllib.request.Request('http://100.80.85.86:8921/api/contents/'+path,headers={'Authorization':'token '+env['JUPYTER_TOKEN']},method='DELETE')
    urllib.request.urlopen(req,timeout=5)
except Exception: pass
created=call('create',{'path':path,'cells':[{'cell_type':'markdown','id':'intro','source':'# Contract test'},{'cell_type':'code','id':'demo','source':'(+ 40 2)'}]})
rev=created['payload']['revision']
opened=call('open',{'path':path}); print('cells',[c['id'] for c in opened['payload']['cells']],'url',opened['payload']['open_url'])
ins=call('insert',{'path':path,'revision':rev,'index':1,'source_kind':'markdown','source':'Inserted markdown'})
rev=ins['payload']['revision']; cid=ins['payload']['cell_id']
stale_rev=rev
upd=call('edit',{'path':path,'revision':rev,'cell_id':cid,'source':'Updated markdown'})
stale=call('edit',{'path':path,'revision':stale_rev,'cell_id':cid,'source':'stale'})
print('stale_conflict',not stale.get('ok'))
rev=upd['payload']['revision']
mov=call('move',{'path':path,'revision':rev,'cell_id':cid,'index':0})
rev=mov['payload']['revision']
dele=call('delete',{'path':path,'revision':rev,'cell_id':cid})
rev=dele['payload']['revision']
saved=call('save',{'path':path}); print('vfs',saved['payload']['vfs'])
listed=call('list',{}); print('listed',sum(1 for x in listed['payload']['notebooks'] if x['path']==path))
print('receipts-before',call('receipts',{'path':path,'limit':5})['payload']['receipts'])
p.stdin.close(); p.wait(timeout=5)
# cleanup test notebook via API; leave receipt state
try:
    req=urllib.request.Request('http://100.80.85.86:8921/api/contents/'+path,headers={'Authorization':'token '+env['JUPYTER_TOKEN']},method='DELETE')
    urllib.request.urlopen(req,timeout=5); print('cleanup test notebook ok')
except Exception as e: print('cleanup failed',type(e).__name__)
