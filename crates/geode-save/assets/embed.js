(() => {
  const ancestors = (document.body.dataset.ancestors || '').split(/\s+/).filter(Boolean);
  const hash = new URLSearchParams(location.hash.slice(1));
  const pair = hash.get('mode') === 'pair';
  const form = document.getElementById('save-form');
  const usernameInput = document.getElementById('username');
  const secretInput = document.getElementById('secret');
  const submit = document.getElementById('submit');
  const status = document.getElementById('status');
  let parentOrigin = null;

  if (pair) {
    document.getElementById('username-label').classList.remove('hidden');
    document.getElementById('secret-label').textContent = 'Password';
    submit.textContent = 'Save & next →';
    usernameInput.required = true;
    setTimeout(() => usernameInput.focus(), 60);
  } else {
    setTimeout(() => secretInput.focus(), 60);
  }

  function setStatus(text, tone) {
    status.textContent = text || '';
    status.className = 'status' + (tone ? ' ' + tone : '');
  }
  function sendToParent(payload) {
    if (window.parent === window || !parentOrigin) return false;
    window.parent.postMessage(payload, parentOrigin);
    return true;
  }
  window.addEventListener('message', (event) => {
    if (event.source !== window.parent) return;
    if (!event.data || event.data.type !== 'geode-secure-save:hello') return;
    if (!ancestors.includes(event.origin)) return;
    parentOrigin = event.origin;
    window.parent.postMessage({ type: 'geode-secure-save:ready' }, parentOrigin);
  });

  async function saveOne(token, provider, secret) {
    const response = await fetch('/api/save', {
      method: 'POST', credentials: 'same-origin', cache: 'no-store',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ token, provider, secret }),
    });
    const data = await response.json().catch(() => ({ ok: false, error: 'unreadable response' }));
    if (!response.ok || !data.ok) throw new Error(data.error || 'Save failed');
    return data;
  }

  form.addEventListener('submit', async (event) => {
    event.preventDefault();
    submit.disabled = true;
    setStatus('Saving to Geode…');
    try {
      let result;
      if (pair) {
        const username = usernameInput.value.trim();
        const password = secretInput.value;
        if (!username || !password) throw new Error('Enter both username and password.');
        await saveOne(hash.get('utoken') || '', hash.get('uprovider') || '', username);
        try {
          result = await saveOne(hash.get('ptoken') || '', hash.get('pprovider') || '', password);
        } catch (e) {
          throw new Error('Username saved, password failed: ' + e.message);
        }
        usernameInput.value = '';
      } else {
        const token = hash.get('token') || '';
        if (!token) throw new Error('Missing secure-save capability token. Reopen from the host page.');
        result = await saveOne(token, hash.get('provider') || '', secretInput.value);
      }
      secretInput.value = '';
      setStatus('Saved ✓', 'ok');
      sendToParent({ type: 'geode-secure-save:result', ok: true, handle: result.handle, metadata: result.metadata || {} });
    } catch (e) {
      const message = e && e.message ? e.message : 'Save failed';
      setStatus(message, 'error');
      sendToParent({ type: 'geode-secure-save:result', ok: false, error: message });
      submit.disabled = false;
    }
  });
})();
