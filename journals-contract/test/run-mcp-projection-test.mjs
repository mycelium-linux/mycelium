import { loadProviders, invokeProvider } from '/home/ajmwagar/src/theseus-repl/scripts/mcp-provider-registry.mjs';
import * as fs from 'node:fs';
import * as net from 'node:net';
import * as path from 'node:path';

const ROOT = '/home/ajmwagar/src/jupyterlab-deploy-1209/journals-contract';
const state = '/home/ajmwagar/.mycelium/managed/jupyterlab-fpl';
const token = fs.readFileSync(path.join(state, 'token'), 'utf8').trim();
const socket = '/tmp/journals-mcp-test.sock';
try { fs.unlinkSync(socket); } catch {}
const geode = net.createServer(c => {
  let raw = '';
  c.on('data', chunk => {
    raw += chunk;
    if (!raw.includes('\n')) return;
    let request;
    try { request = JSON.parse(raw.trim()); } catch { c.end(JSON.stringify({ok:false,error:'invalid'})); return; }
    const match = /^geode:\/\/jupyter\/([^/]+)\/(read|write)$/.exec(String(request.reference || ''));
    const allowed = match && ((match[2] === 'read' && request.purpose === 'jupyter.read') || (match[2] === 'write' && request.purpose === 'jupyter.write'));
    c.end(JSON.stringify(allowed ? {ok:true,secret_b64:Buffer.from(token).toString('base64')} : {ok:false,error:'denied'}));
  });
});
await new Promise(resolve => geode.listen(socket, '127.0.0.1', resolve));
const provider = loadProviders({dir: path.join(ROOT, 'providers')}).find(item => item.id === 'jupyter');
const auth = {tenant:'fpl', principal:'journals-contract-test', subject:'journals-contract-test'};
const call = (operation, args={}) => invokeProvider({provider, operation, arguments:args, auth, socket, timeoutMs:120000});
const notebook = `projects/reactive-devex/journals/mcp-projection-${Date.now()}.ipynb`;
try {
  console.log('provider', provider.id, provider.available, provider.reason || '');
  const created = await call('create', {path:notebook, cells:[
    {cell_type:'markdown', id:'intro', source:'# MCP journals projection'},
    {cell_type:'code', id:'demo', source:'(+ 40 2)'}
  ]});
  console.log('create', created.payload.revision, created.payload.open_url);
  const opened = await call('open', {path:notebook});
  console.log('open', opened.payload.cells.map(c => c.id));
  const inserted = await call('insert', {path:notebook, revision:opened.payload.revision, index:1, source_kind:'markdown', source:'inserted'});
  const edited = await call('edit', {path:notebook, revision:inserted.payload.revision, cell_id:inserted.payload.cell_id, source:'updated'});
  const moved = await call('move', {path:notebook, revision:edited.payload.revision, cell_id:inserted.payload.cell_id, index:0});
  const deleted = await call('delete', {path:notebook, revision:moved.payload.revision, cell_id:inserted.payload.cell_id});
  const saved = await call('save', {path:notebook});
  console.log('mutations', Boolean(inserted.payload.revision && edited.payload.revision && moved.payload.revision && deleted.payload.revision), saved.payload.vfs.cid);
  console.log('list_contains', (await call('list', {})).payload.notebooks.some(x => x.path === notebook));
} finally {
  geode.close();
  try { fs.unlinkSync(socket); } catch {}
}
