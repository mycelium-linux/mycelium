(() => {
  const select = document.getElementById('provider');
  const frame = document.getElementById('secure-save-frame');
  const tokens = window.__GEODE_TOKENS__ || {};
  const origin = window.__GEODE_EMBED_ORIGIN__ || '';
  // Pre-filled queue: ?provider=<id> (or ?queue=id1,id2,...) preselects
  // the first queued entry; after each save the status handler can
  // advance by reloading with the next id. Unknown ids are ignored.
  const params = new URLSearchParams(location.search);
  const queue = (params.get('queue') || params.get('provider') || '')
    .split(',').map((s) => s.trim()).filter(Boolean);
  const wanted = queue.find((id) => tokens[id]);
  if (wanted) select.value = wanted;
  function load() {
    const provider = select.value;
    const token = tokens[provider] || '';
    frame.src = origin + '/embed#token=' + encodeURIComponent(token) +
      '&provider=' + encodeURIComponent(provider);
  }
  select.addEventListener('change', load);
  load();
})();
