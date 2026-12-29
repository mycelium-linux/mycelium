(() => {
  const steps = window.__GEODE_STEPS__ || [];
  const origin = window.__GEODE_EMBED_ORIGIN__ || '';
  const actor = window.__GEODE_ACTOR__ || '';
  const stepEl = document.getElementById('step');
  const dotsEl = document.getElementById('dots');
  const statusEl = document.getElementById('status');
  const backBtn = document.getElementById('back');
  const skipBtn = document.getElementById('skip');
  const total = steps.length + 2; // gear steps + passkey + done
  let index = Math.min(total - 1, Math.max(0, parseInt(new URLSearchParams(location.search).get('step') || '0', 10) || 0));
  const state = steps.map(() => 'pending'); // pending|saved|skipped
  let passkeyState = 'pending';

  const ICONS = {
    router: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7"><rect x="3" y="13" width="18" height="7" rx="2"/><path d="M7 13V8M12 13V5M17 13V8"/><circle cx="7" cy="16.5" r="1" fill="currentColor"/><circle cx="17" cy="16.5" r="1" fill="currentColor"/></svg>',
    switch: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7"><rect x="2.5" y="8" width="19" height="8" rx="2"/><path d="M6 12h.01M10 12h.01M14 12h.01M18 12h.01" stroke-width="2.6"/><path d="M7 8V4M17 8V4M7 20v-4M17 20v-4"/></svg>',
    ilo: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7"><rect x="3" y="4" width="18" height="7" rx="2"/><rect x="3" y="13" width="18" height="7" rx="2"/><circle cx="7" cy="7.5" r="1" fill="currentColor"/><circle cx="7" cy="16.5" r="1" fill="currentColor"/></svg>',
    key: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7"><circle cx="8" cy="15" r="4.5"/><path d="M11.5 11.5 20 3M16 7l3 3M13.5 9.5l2 2"/></svg>',
    done: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M4 12.5 9.5 18 20 6"/></svg>',
  };

  function setStatus(text, tone) {
    statusEl.textContent = text || '';
    statusEl.dataset.tone = tone || '';
  }
  function dots() {
    dotsEl.innerHTML = '';
    for (let i = 0; i < total; i++) {
      const d = document.createElement('div');
      d.className = 'dot' + (i < index ? ' done' : i === index ? ' on' : '');
      dotsEl.appendChild(d);
    }
  }
  function esc(s) {
    return String(s).replace(/[&<>"']/g, (c) => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));
  }

  function renderGear(step) {
    const hash = new URLSearchParams({
      mode: 'pair',
      uprovider: step.username.id, utoken: step.username.token,
      pprovider: step.password.id, ptoken: step.password.token,
      title: step.title,
    });
    stepEl.innerHTML =
      '<div class="icon">' + (ICONS[step.kind] || ICONS.key) + '</div>' +
      '<p class="step-kicker">Step ' + (index + 1) + ' of ' + total + ' · ' + esc(step.brand) + '</p>' +
      '<h1>' + esc(step.title) + '</h1>' +
      '<p class="unlocks">' + esc(step.unlocks) + '</p>' +
      '<p class="refs">' + esc(step.username.reference) + '<br>' + esc(step.password.reference) + '</p>' +
      '<iframe id="save-frame" sandbox="allow-scripts allow-same-origin" title="Geode secure credential save" src="' +
        esc(origin) + '/embed#' + hash.toString() + '"></iframe>';
    const frame = document.getElementById('save-frame');
    const handshake = () => { try { frame.contentWindow.postMessage({ type: 'geode-secure-save:hello' }, origin); } catch (_) {} };
    frame.addEventListener('load', handshake);
    setTimeout(handshake, 120);
  }

  function renderPasskey() {
    stepEl.innerHTML =
      '<div class="icon">' + ICONS.key + '</div>' +
      '<p class="step-kicker">Step ' + (index + 1) + ' of ' + total + ' · Optional</p>' +
      '<h1>Enroll a Geode passkey</h1>' +
      '<p class="unlocks">A browser passkey for <b>geode.fpl.dev</b>, separate from your FPL SSO passkey. ' +
      'This enrolls the credential and records its public key in Geode. Vault-key wrapping via PRF ' +
      'and the Geode.app ceremony still need the Apple Team ID — that part is not faked here.</p>' +
      '<p class="refs">rp: geode.fpl.dev · PRF extension requested · private key never leaves your authenticator</p>' +
      '<button class="primary" id="passkey-btn" type="button">Enroll passkey</button>' +
      '<p class="fine">Passkeys for other sites live as vault items (software authenticator in Geode); ' +
      'enrolling those is a separate flow from this unlock passkey.</p>';
    document.getElementById('passkey-btn').addEventListener('click', enrollPasskey);
  }

  function renderDone() {
    const rows = steps.map((s, i) =>
      '<li><span class="mark' + (state[i] === 'saved' ? '' : ' skip') + '">' +
      (state[i] === 'saved' ? '✓' : '–') + '</span>' + esc(s.title) +
      (state[i] === 'saved' ? ' saved' : ' skipped') + '</li>').join('') +
      '<li><span class="mark' + (passkeyState === 'saved' ? '' : ' skip') + '">' +
      (passkeyState === 'saved' ? '✓' : '–') + '</span>Geode passkey ' +
      (passkeyState === 'saved' ? 'enrolled' : 'skipped') + '</li>';
    stepEl.innerHTML =
      '<div class="icon">' + ICONS.done + '</div>' +
      '<p class="step-kicker">Done</p><h1>All set</h1>' +
      '<p class="unlocks">Saved credentials are in the pris Geode vault. Presence is verified server-side after save.</p>' +
      '<ul class="done-list">' + rows + '</ul>';
    skipBtn.style.display = 'none';
  }

  function render() {
    dots();
    setStatus('');
    backBtn.disabled = index === 0;
    skipBtn.style.display = '';
    if (index < steps.length) renderGear(steps[index]);
    else if (index === steps.length) renderPasskey();
    else renderDone();
  }

  async function enrollPasskey() {
    const btn = document.getElementById('passkey-btn');
    if (!window.PublicKeyCredential) {
      setStatus('This browser has no WebAuthn. Skip — enroll later from Safari/Chrome.', 'error');
      return;
    }
    btn.disabled = true;
    setStatus('Waiting for your authenticator…');
    try {
      const challenge = crypto.getRandomValues(new Uint8Array(32));
      const userId = new TextEncoder().encode(actor || 'avery@fpl.dev');
      const cred = await navigator.credentials.create({
        publicKey: {
          challenge,
          rp: { name: 'Geode', id: location.hostname },
          user: { id: userId, name: actor, displayName: actor },
          pubKeyCredParams: [{ type: 'public-key', alg: -7 }, { type: 'public-key', alg: -257 }],
          authenticatorSelection: { residentKey: 'preferred', userVerification: 'preferred' },
          timeout: 120000,
          attestation: 'none',
          extensions: { prf: {} },
        },
      });
      const ext = cred.getClientExtensionResults ? cred.getClientExtensionResults() : {};
      const b64 = (buf) => btoa(String.fromCharCode(...new Uint8Array(buf)))
        .replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
      const pub = cred.response.getPublicKey ? cred.response.getPublicKey() : null;
      const resp = await fetch('/api/passkey', {
        method: 'POST', credentials: 'same-origin', cache: 'no-store',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          credential_id: b64(cred.rawId),
          public_key_spki: pub ? b64(pub) : '',
          prf_enabled: !!(ext.prf && ext.prf.enabled),
          rp_id: location.hostname,
        }),
      });
      const data = await resp.json().catch(() => ({ ok: false }));
      if (!resp.ok || !data.ok) throw new Error(data.error || 'server refused enrollment record');
      passkeyState = 'saved';
      setStatus('Passkey enrolled' + (ext.prf && ext.prf.enabled ? ' · PRF enabled' : ' · PRF not reported by this browser') + '.', 'ok');
      setTimeout(() => { index++; render(); }, 700);
    } catch (e) {
      setStatus('Passkey enrollment did not complete: ' + (e && e.message ? e.message : e), 'error');
      btn.disabled = false;
    }
  }

  window.addEventListener('message', (event) => {
    if (event.origin !== origin) return;
    const frame = document.getElementById('save-frame');
    if (!frame || event.source !== frame.contentWindow) return;
    const data = event.data || {};
    if (data.type === 'geode-secure-save:ready') return;
    if (data.type !== 'geode-secure-save:result') return;
    if (data.ok) {
      state[index] = 'saved';
      setStatus('Saved ✓', 'ok');
      setTimeout(() => { index++; render(); }, 450);
    } else {
      setStatus('Save failed: ' + (data.error || 'unknown error'), 'error');
    }
  });

  backBtn.addEventListener('click', () => { if (index > 0) { index--; render(); } });
  skipBtn.addEventListener('click', () => {
    if (index < steps.length && state[index] === 'pending') state[index] = 'skipped';
    if (index === steps.length && passkeyState === 'pending') passkeyState = 'skipped';
    if (index < total - 1) { index++; render(); }
  });

  render();
})();
