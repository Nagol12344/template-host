const $ = (id) => document.getElementById(id);
let me = null;
let templates = [];
let current = null; // meta
let dirty = false;

function showStatus(msg, kind='') { const el=$('status'); el.textContent=msg||''; el.className='status ' + (kind||''); }
function esc(s){ return (s??'').toString(); }
function api(path, opts={}) {
  opts.headers = opts.headers || {};
  if (opts.body && !(opts.body instanceof FormData) && typeof opts.body !== 'string') {
    opts.headers['Content-Type'] = 'application/json';
    opts.body = JSON.stringify(opts.body);
  }
  return fetch(path, { credentials: 'same-origin', ...opts }).then(async r => {
    const text = await r.text();
    let data = null; try { data = text ? JSON.parse(text) : null; } catch { data = text; }
    if (!r.ok) throw new Error((data && data.error) || (typeof data==='string'&&data) || r.statusText);
    return data;
  });
}

function accessLabel(access) {
  if (!access) return '';
  if (access.type === 'management') return 'management';
  if (access.type === 'all') return 'all templates';
  if (access.type === 'template') return `template: ${access.slug || '?'}`;
  return '';
}

function canManageAllTemplates() {
  return !!me?.access && (me.access.type === 'management' || me.access.type === 'all');
}

function isManagement() {
  return !!me?.access && me.access.type === 'management';
}

async function loadMe() {
  me = await api('/api/me');
  const who = me.authenticated
    ? `Signed in as ${me.username} (${accessLabel(me.access)})`
    : 'Not signed in';
  $('authState').textContent = who;
  $('loginCard').classList.toggle('hidden', me.authenticated);
  $('loginHint').textContent = me.discord_auth_configured
    ? 'You will be redirected to Discord for authorization.'
    : 'Discord auth is not configured on the server. Set DISCORD_CLIENT_ID and DISCORD_CLIENT_SECRET.';
  $('discordLoginBtn').disabled = !me.discord_auth_configured;
  $('authedLeft').classList.toggle('hidden', !me.authenticated);
  $('logoutBtn').classList.toggle('hidden', !me.authenticated);
  $('adminCard').classList.toggle('hidden', !(me.authenticated && isManagement()));
  $('newTemplateBtn').classList.toggle('hidden', !canManageAllTemplates());
  $('metricsBtn').classList.toggle('hidden', !canManageAllTemplates());

  if (me.authenticated) {
    await refreshTemplates();
    if (isManagement()) await refreshUsers();
    connectWs();
  } else {
    templates = [];
    current = null;
    renderList();
    renderEditor();
    try { ws?.close(); } catch {}
    ws = null;
    wsSetStatus('offline', false);
    wsPeers.clear();
    wsRenderPresence();
  }
}

async function refreshUsers() {
  const users = await api('/api/users');
  const box = $('userList'); box.innerHTML = '';
  for (const u of users) {
    const row = document.createElement('div');
    row.className = 'template-card';
    row.style.marginBottom = '6px';

    const title = document.createElement('div');
    title.innerHTML = `<strong>${esc(u.username || '(unknown)')}</strong> <span class="muted">(${esc(u.discord_id)})</span>`;

    const access = document.createElement('div');
    access.className = 'muted';
    access.style.margin = '4px 0 8px 0';
    access.textContent = `Access: ${accessLabel(u.access)}`;

    const controls = document.createElement('div');
    controls.className = 'row';
    controls.style.flexWrap = 'wrap';
    controls.style.alignItems = 'stretch';

    const typeSel = document.createElement('select');
    typeSel.style.flex = '1 1 160px';
    typeSel.style.minWidth = '0';
    typeSel.innerHTML = `
      <option value="management">Management</option>
      <option value="all">All templates</option>
      <option value="template">One template</option>`;
    typeSel.value = u.access?.type || 'all';

    const slugInp = document.createElement('input');
    slugInp.style.flex = '1 1 140px';
    slugInp.style.minWidth = '0';
    slugInp.placeholder = 'template slug';
    slugInp.value = u.access?.type === 'template' ? (u.access.slug || '') : '';
    slugInp.style.display = typeSel.value === 'template' ? '' : 'none';

    typeSel.onchange = () => { slugInp.style.display = typeSel.value === 'template' ? '' : 'none'; };

    const saveBtn = document.createElement('button');
    saveBtn.className = 'small shrink';
    saveBtn.textContent = 'Save';
    saveBtn.onclick = async () => {
      try {
        const access = typeSel.value === 'template'
          ? { type: 'template', slug: slugInp.value.trim() }
          : { type: typeSel.value };
        await api('/api/users/' + encodeURIComponent(u.id) + '/access', { method: 'PUT', body: { access } });
        showStatus('Access updated', 'ok');
        await refreshUsers();
      } catch (e) { showStatus(e.message, 'error'); }
    };

    const del = document.createElement('button');
    del.className = 'small danger shrink';
    del.textContent = 'Delete';
    del.onclick = async () => {
      if (!confirm(`Remove access for ${u.username} (${u.discord_id})?`)) return;
      try {
        await api('/api/users/' + encodeURIComponent(u.id), { method: 'DELETE' });
        showStatus('User removed', 'ok');
        await refreshUsers();
      } catch (e) { showStatus(e.message, 'error'); }
    };

    controls.append(typeSel, slugInp, saveBtn, del);
    row.append(title, access, controls);
    box.appendChild(row);
  }
  if (!users.length) box.innerHTML = '<div class="muted">No users yet.</div>';
}

async function refreshTemplates() {
  templates = await api('/api/templates');
  renderList();
}

function renderList() {
  const box = $('templateList'); box.innerHTML='';
  if (!templates.length) { box.innerHTML = '<div class="muted">No templates yet.</div>'; return; }
  for (const t of templates) {
    const b = document.createElement('button');
    b.textContent = `${t.title} (${t.slug})`;
    b.className = (current && current.slug === t.slug) ? 'active' : '';
    b.onclick = () => openTemplate(t.slug);
    box.appendChild(b);
  }
}

function emptyDocument() {
  return { faction:'', contact:'', whitelist:[], templates:[] };
}

function newTemplateMeta() {
  return { slug:'', title:'', document: emptyDocument(), draft_document: emptyDocument(), published_at: null, owned_images:[], isNew:true };
}

async function openTemplate(slug) {
  try {
    current = await api('/api/templates/' + encodeURIComponent(slug));
    current.isNew = false;
    dirty = false;
    renderList(); renderEditor(); drawPreview();
    const imgUrl = inferCanvasImageUrl(current.canvas_page_url, current.canvas_image_url);
    if (imgUrl) await loadCanvasBackground(imgUrl);
    showStatus('Loaded template ' + slug, 'ok');
  } catch(e) { showStatus(e.message, 'error'); }
}

function ensureDocument() {
  if (!current.draft_document) current.draft_document = current.document ? structuredClone(current.document) : emptyDocument();
  if (!current.document) current.document = structuredClone(current.draft_document);
  if (!Array.isArray(current.draft_document.whitelist)) current.draft_document.whitelist = [];
  if (!Array.isArray(current.draft_document.templates)) current.draft_document.templates = [];
  return current.draft_document;
}

function computePxlsBounds(doc) {
  const entries = (doc?.templates || []);
  let minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity;
  let any = false;
  for (const t of entries) {
    const src = (t.sources || []).find(s => s && s.trim());
    if (!src) continue;
    let w = t.frameWidth != null ? Number(t.frameWidth) : null;
    let h = t.frameHeight != null ? Number(t.frameHeight) : null;
    if (!w || !h) {
      const abs = new URL(src, location.origin).href;
      const entry = imageCache.get(abs);
      if (entry && entry.ok) {
        w = w || entry.img.naturalWidth;
        h = h || entry.img.naturalHeight;
      }
    }
    if (!w || !h) continue;
    const x = Number(t.x) || 0;
    const y = Number(t.y) || 0;
    minX = Math.min(minX, x);
    minY = Math.min(minY, y);
    maxX = Math.max(maxX, x + w);
    maxY = Math.max(maxY, y + h);
    any = true;
  }
  if (!any) return null;
  return { ox: minX, oy: minY, tw: maxX - minX, th: maxY - minY };
}

function updatePxlsUi() {
  if (!current || !current.slug) {
    if ($('pxlsOverlayUrl')) $('pxlsOverlayUrl').value = '';
    if ($('pxlsLink')) $('pxlsLink').value = '';
    if ($('pxlsInfo')) $('pxlsInfo').textContent = '';
    return;
  }
  const doc = ensureDocument();
  const overlayUrl = location.origin + '/t/' + encodeURIComponent(current.slug) + '.pxls.png';
  $('pxlsOverlayUrl').value = overlayUrl;
  const bounds = computePxlsBounds(doc);
  const base = ($('pxlsCanvasBase').value || '').trim().replace(/#.*$/, '');
  if (!bounds) {
    $('pxlsInfo').textContent = 'No renderable template entries with known size yet (set frame size or load images).';
    $('pxlsLink').value = '';
    return;
  }
  $('pxlsInfo').textContent = `ox=${bounds.ox} oy=${bounds.oy} tw=${bounds.tw} th=${bounds.th}`;
  if (!base) {
    $('pxlsLink').value = '';
    return;
  }
  const params = new URLSearchParams();
  params.set('template', overlayUrl);
  params.set('ox', String(bounds.ox));
  params.set('oy', String(bounds.oy));
  params.set('tw', String(bounds.tw));
  params.set('title', current.title || current.slug || 'template');
  $('pxlsLink').value = base + '#' + params.toString();
}

function renderEditor() {
  const has = !!current;
  $('metricsPanel').classList.add('hidden');
  $('editor').classList.toggle('hidden', !has);
  $('editorEmpty').classList.toggle('hidden', has);
  $('deleteBtn').disabled = !has || !!current?.isNew || !canManageAllTemplates();
  $('rollbackBtn').disabled = !has || !!current?.isNew;
  $('slug').disabled = !has || !current?.isNew;
  if (!has) { $('editorTitle').textContent = 'Template editor'; drawPreview(); updatePxlsUi(); return; }
  const doc = ensureDocument();
  $('editorTitle').textContent = current.isNew ? 'New template' : `Editing: ${current.slug}`;
  $('slug').value = current.slug || '';
  $('title').value = current.title || '';
  $('publicUrl').value = current.slug ? (location.origin + '/t/' + encodeURIComponent(current.slug) + '.json') : '';
  $('draftUrl').value = current.slug ? (location.origin + '/t/' + encodeURIComponent(current.slug) + '.draft.json') : '';
  $('publishState').textContent = current.published_at ? ('Published: ' + fmtTs(current.published_at)) : (current.isNew ? '' : 'Not published yet');
  $('faction').value = doc.faction || '';
  $('contact').value = doc.contact || '';
  $('canvasPageUrl').value = current.canvas_page_url || '';
  $('canvasImageUrl').value = current.canvas_image_url || '';
  renderWhitelist();
  renderTemplateEntries();
  updatePxlsUi();
}

function renderWhitelist() {
  const doc = ensureDocument();
  const box = $('whitelistList'); box.innerHTML = '';
  doc.whitelist.forEach((w, i) => {
    const row = document.createElement('div'); row.className='template-card';
    row.innerHTML = `<div class="row" style="margin-bottom:8px"><strong style="flex:1">Entry ${i+1}</strong><button class="small danger shrink" data-act="del">Remove</button></div>
      <div class="kv"><label>Name</label><input data-k="name" value="${esc(w.name||'')}" placeholder="Name"></div>
      <div class="kv" style="margin-top:8px"><label>URL</label><input data-k="url" value="${esc(w.url||'')}" placeholder="https://.../template.json"></div>`;
    row.querySelector('[data-act="del"]').onclick = () => { doc.whitelist.splice(i,1); dirty=true; renderWhitelist(); sendDraftUpdate(); };
    row.querySelectorAll('input').forEach(inp => inp.oninput = (e) => { w[e.target.dataset.k] = e.target.value; dirty=true; });
    box.appendChild(row);
  });
  if (!doc.whitelist.length) box.innerHTML = '<div class="muted">No whitelist entries.</div>';
}

function numOrNull(v) { if (v === '' || v === null || v === undefined) return null; const n = Number(v); return Number.isFinite(n) ? n : null; }
function intOrNull(v) { const n = numOrNull(v); return n===null ? null : Math.trunc(n); }
function boolOrNull(v) { if (v === 'null' || v === '') return null; return v === 'true'; }

function renderTemplateEntries() {
  const doc = ensureDocument();
  const box = $('templatesList'); box.innerHTML = '';
  doc.templates.forEach((t, i) => {
    if (!Array.isArray(t.sources)) t.sources = [];
    const state = ui(t);
    const card = document.createElement('div'); card.className='template-card';
    card.draggable = true;
    card.dataset.index = String(i);
    card.innerHTML = `
      <div class="row" style="margin-bottom:8px">
        <button class="small shrink" data-act="toggle" title="Collapse/expand">${state.collapsed ? '▸' : '▾'}</button>
        <span class="shrink muted" style="cursor:grab;user-select:none" title="Drag to reorder">⠿</span>
        <h3 style="flex:1;margin:0">Template ${i+1}: ${esc(t.name||'Untitled')}</h3>
        <button class="small shrink" data-act="up">Up</button>
        <button class="small shrink" data-act="down">Down</button>
        <button class="small danger shrink" data-act="del">Remove</button>
      </div>
      <div class="muted" data-progress-index="${i}" style="margin:-2px 0 8px 24px;font-size:12px"></div>
      <div data-body class="${state.collapsed ? 'hidden' : ''}">
      <div class="kv"><label>Name</label><input data-k="name" value="${esc(t.name||'')}"></div>
      <div class="kv" style="margin-top:8px"><label>X</label><input data-k="x" type="number" value="${esc(t.x ?? 0)}"></div>
      <div class="kv" style="margin-top:8px"><label>Y</label><input data-k="y" type="number" value="${esc(t.y ?? 0)}"></div>
      <div class="kv" style="margin-top:8px"><label>Frame width</label><input data-k="frameWidth" type="number" placeholder="(full image)" value="${t.frameWidth ?? ''}"></div>
      <div class="kv" style="margin-top:8px"><label>Frame height</label><input data-k="frameHeight" type="number" placeholder="(full image)" value="${t.frameHeight ?? ''}"></div>
      <div class="kv" style="margin-top:8px"><label>Frame count</label><input data-k="frameCount" type="number" min="1" value="${t.frameCount ?? 1}"></div>
      <div class="kv" style="margin-top:8px"><label>Seconds/frame</label><input data-k="secondsPerFrame" type="number" step="any" placeholder="(Infinity)" value="${t.secondsPerFrame ?? ''}"></div>
      <div class="kv" style="margin-top:8px"><label>Start timestamp</label><input data-k="startTimestamp" type="number" step="any" value="${t.startTimestamp ?? 0}"></div>
      <div class="kv" style="margin-top:8px"><label>Looping</label><select data-k="looping"><option value="null">(default)</option><option value="true">true</option><option value="false">false</option></select></div>
      <div class="kv" style="margin-top:8px"><label>Priority</label><input data-k="priority" type="number" placeholder="(none)" value="${t.priority ?? ''}"></div>
      <div class="kv" style="margin-top:8px"><label>Blink ms</label><input data-k="blinkingPeriodMillis" type="number" placeholder="(none)" value="${t.blinkingPeriodMillis ?? ''}"></div>
      <div style="margin-top:10px">
        <div class="row" style="margin-bottom:6px"><strong style="flex:1">Sources</strong><button class="small shrink" data-act="addsrc">Add source</button></div>
        <div data-sources></div>
        <div class="row" style="margin-top:8px">
          <input type="file" accept="image/*" data-upload class="shrink" style="flex:1" />
          <button class="small shrink" data-act="upload">Upload image</button>
        </div>
        <div class="muted" style="margin-top:6px">Uploaded images get versioned names for Cloudflare caching. Replacing/removing references removes old owned files on save/delete.</div>
      </div>
      </div>`;
    card.querySelector('[data-k="looping"]').value = (t.looping===true?'true':t.looping===false?'false':'null');
    card.querySelector('[data-act="toggle"]').onclick = () => { state.collapsed = !state.collapsed; renderTemplateEntries(); };
    card.querySelector('[data-act="del"]').onclick = () => { doc.templates.splice(i,1); dirty=true; renderTemplateEntries(); drawPreview(); sendDraftUpdate(); };
    card.querySelector('[data-act="up"]').onclick = () => { if (i===0) return; [doc.templates[i-1],doc.templates[i]]=[doc.templates[i],doc.templates[i-1]]; dirty=true; renderTemplateEntries(); drawPreview(); sendDraftUpdate(); };
    card.querySelector('[data-act="down"]').onclick = () => { if (i>=doc.templates.length-1) return; [doc.templates[i+1],doc.templates[i]]=[doc.templates[i],doc.templates[i+1]]; dirty=true; renderTemplateEntries(); drawPreview(); sendDraftUpdate(); };
    card.querySelector('[data-act="addsrc"]').onclick = () => { t.sources.push(''); dirty=true; renderTemplateEntries(); sendDraftUpdate(); };
    card.querySelector('[data-act="upload"]').onclick = async () => {
      const file = card.querySelector('[data-upload]').files[0];
      if (!file) return showStatus('Choose an image file first','error');
      if (current.isNew) return showStatus('Save the template first before uploading images','error');
      try {
        const fd = new FormData(); fd.append('file', file);
        const res = await api('/api/templates/' + encodeURIComponent(current.slug) + '/images', { method:'POST', body: fd });
        t.sources.push(res.url);
        dirty = true;
        renderTemplateEntries(); drawPreview();
        sendDraftUpdate();
        showStatus('Image uploaded: ' + res.filename, 'ok');
      } catch(e) { showStatus(e.message,'error'); }
    };
    card.querySelectorAll('[data-k]').forEach(inp => inp.oninput = (e) => {
      const k = e.target.dataset.k;
      if (k==='name') t.name = e.target.value;
      else if (k==='x' || k==='y') t[k] = intOrNull(e.target.value) ?? 0;
      else if (k==='frameWidth' || k==='frameHeight' || k==='frameCount' || k==='startTimestamp' || k==='priority' || k==='blinkingPeriodMillis') t[k] = intOrNull(e.target.value);
      else if (k==='secondsPerFrame') t[k] = numOrNull(e.target.value);
      else if (k==='looping') t[k] = boolOrNull(e.target.value);
      dirty = true;
      if (k==='name') card.querySelector('h3').textContent = `Template ${i+1}: ${t.name||'Untitled'}`;
      drawPreview();
    });

    const srcBox = card.querySelector('[data-sources]');
    t.sources.forEach((s, si) => {
      const row = document.createElement('div'); row.className='source-row';
      const inp = document.createElement('input'); inp.value = s; inp.placeholder='https://... or /i/...';
      inp.oninput = (e) => { t.sources[si] = e.target.value; dirty=true; drawPreview(); };
      const rm = document.createElement('button'); rm.className='small danger shrink'; rm.textContent='X';
      rm.onclick = () => { t.sources.splice(si,1); dirty=true; renderTemplateEntries(); drawPreview(); sendDraftUpdate(); };
      row.append(inp, rm); srcBox.appendChild(row);
    });
    if (!t.sources.length) srcBox.innerHTML = '<div class="muted">No sources. Upload an image or add a URL.</div>';

    // Drag to reorder
    card.addEventListener('dragstart', (e) => {
      if (e.target.closest('input,select,textarea,button')) { e.preventDefault(); return; }
      dragTemplateIndex = i;
      e.dataTransfer.effectAllowed = 'move';
      e.dataTransfer.setData('text/plain', String(i));
      card.style.opacity = '0.5';
    });
    card.addEventListener('dragend', () => { dragTemplateIndex = null; card.style.opacity = ''; box.querySelectorAll('.template-card').forEach(c => c.style.outline=''); setActiveCanvasTemplate(activeCanvasTemplateIndex); });
    card.addEventListener('dragover', (e) => {
      if (dragTemplateIndex === null || dragTemplateIndex === i) return;
      e.preventDefault();
      e.dataTransfer.dropEffect = 'move';
      card.style.outline = '2px solid var(--accent)';
    });
    card.addEventListener('dragleave', () => { card.style.outline=''; setActiveCanvasTemplate(activeCanvasTemplateIndex); });
    card.addEventListener('drop', (e) => {
      e.preventDefault();
      card.style.outline='';
      const from = dragTemplateIndex;
      if (from === null || from === i) return;
      const [moved] = doc.templates.splice(from, 1);
      const to = from < i ? i - 1 : i;
      doc.templates.splice(to, 0, moved);
      dirty = true;
      renderTemplateEntries();
      drawPreview();
    });

    box.appendChild(card);
  });
  if (!doc.templates.length) box.innerHTML = '<div class="muted">No template entries. Add one.</div>';
  if (activeCanvasTemplateIndex !== null && activeCanvasTemplateIndex >= doc.templates.length) activeCanvasTemplateIndex = null;
  setActiveCanvasTemplate(activeCanvasTemplateIndex);
  renderProgressUI();
}

async function publishCurrent() {
  if (!current) return;
  if (current.isNew) return showStatus('Save draft first', 'error');
  try {
    if (dirty) await saveCurrent();
    if (dirty) return; // save failed
    const saved = await api('/api/templates/' + encodeURIComponent(current.slug) + '/publish', {
      method: 'POST',
      body: { expected_updated_at: current.updated_at }
    });
    const collapsed = (ensureDocument().templates || []).map(t => !!ui(t).collapsed);
    current = saved; current.isNew = false; dirty = false;
    (ensureDocument().templates || []).forEach((t, i) => { ui(t).collapsed = !!collapsed[i]; });
    showStatus('Published', 'ok');
    await refreshTemplates();
    renderList(); renderEditor(); drawPreview();
  } catch(e) { showStatus(e.message, 'error'); }
}

async function rollbackCurrent() {
  if (!current || current.isNew) return;
  if (!confirm(`Rollback the published version of "${current.slug}" to the previous published version?`)) return;
  try {
    const saved = await api('/api/templates/' + encodeURIComponent(current.slug) + '/rollback', {
      method: 'POST',
      body: { expected_updated_at: current.updated_at }
    });
    const collapsed = (ensureDocument().templates || []).map(t => !!ui(t).collapsed);
    current = saved; current.isNew = false; dirty = false;
    (ensureDocument().templates || []).forEach((t, i) => { ui(t).collapsed = !!collapsed[i]; });
    showStatus('Rolled back published version', 'ok');
    await refreshTemplates();
    renderList(); renderEditor(); drawPreview();
  } catch (e) { showStatus(e.message, 'error'); }
}

async function saveCurrent() {
  if (!current) return;
  const doc = ensureDocument();
  current.slug = $('slug').value.trim();
  current.title = $('title').value.trim();
  doc.faction = $('faction').value;
  doc.contact = $('contact').value;
  current.canvas_page_url = $('canvasPageUrl').value.trim() || null;
  current.canvas_image_url = $('canvasImageUrl').value.trim() || null;
  // clean empty whitelist entries? keep as-is; server normalizes
  try {
    const collapsed = (doc.templates || []).map(t => !!ui(t).collapsed);
    let saved;
    const payload = {
      title: current.title,
      document: doc,
      canvas_page_url: current.canvas_page_url,
      canvas_image_url: current.canvas_image_url,
      expected_updated_at: current.updated_at
    };
    if (current.isNew) {
      saved = await api('/api/templates', { method:'POST', body: { slug: current.slug, ...payload } });
    } else {
      saved = await api('/api/templates/' + encodeURIComponent(current.slug), { method:'PUT', body: payload });
    }
    current = saved; current.isNew = false; dirty = false;
    (ensureDocument().templates || []).forEach((t, i) => { ui(t).collapsed = !!collapsed[i]; });
    showStatus('Draft saved', 'ok');
    await refreshTemplates();
    renderList(); renderEditor(); drawPreview();
  } catch(e) { showStatus(e.message, 'error'); }
}

async function deleteCurrent() {
  if (!current || current.isNew) return;
  if (!confirm(`Delete template "${current.slug}"? This also deletes owned images.`)) return;
  try {
    await api('/api/templates/' + encodeURIComponent(current.slug), { method:'DELETE' });
    showStatus('Deleted ' + current.slug, 'ok');
    current = null; dirty = false;
    await refreshTemplates();
    renderList(); renderEditor(); drawPreview();
  } catch(e) { showStatus(e.message, 'error'); }
}

function inferCanvasImageUrl(pageUrl, imageUrl) {
  imageUrl = (imageUrl||'').trim();
  if (imageUrl) return imageUrl;
  pageUrl = (pageUrl||'').trim();
  if (!pageUrl) return '';
  try {
    const u = new URL(pageUrl);
    // Ludwig /place: use the canvas snapshot image
    if (/ludwig\.gg$/i.test(u.hostname) && /\/place\/?$/i.test(u.pathname)) {
      return u.origin + '/place/canvas.png';
    }
  } catch {}
  return '';
}

function fmtTs(ts) {
  if (!ts) return '-';
  const d = new Date(ts * 1000);
  return d.toISOString().replace('T',' ').slice(0,19) + ' UTC';
}

function barChart(entries, opts={}) {
  const max = Math.max(1, ...entries.map(e => e.value));
  const width = opts.width || 520;
  const barH = 18;
  const gap = 6;
  const labelW = opts.labelW || 140;
  const height = entries.length * (barH + gap) + 10;
  if (!entries.length) return '<div class="muted">No data yet.</div>';
  const rows = entries.map((e, i) => {
    const y = i * (barH + gap);
    const w = Math.max(2, Math.round((e.value / max) * (width - labelW - 60)));
    const color = e.color || '#7dd3a7';
    return `<g transform="translate(0,${y})">
      <text x="${labelW-6}" y="13" text-anchor="end" fill="#c9d1d9" font-size="12">${esc(e.label)}</text>
      <rect x="${labelW}" y="0" width="${w}" height="${barH}" rx="3" fill="${color}"></rect>
      <text x="${labelW + w + 6}" y="13" fill="#f3f4f6" font-size="12">${e.value}${e.suffix||''}</text>
    </g>`;
  }).join('');
  return `<svg viewBox="0 0 ${width} ${height}" width="100%" style="max-width:${width}px;display:block">${rows}</svg>`;
}

function lineChart(points, opts={}) {
  if (!points.length) return '<div class="muted">No data yet.</div>';
  const width = opts.width || 560;
  const height = opts.height || 220;
  const pad = {l:40,r:10,t:10,b:30};
  const maxY = Math.max(1, ...points.map(p => p.value));
  const innerW = width - pad.l - pad.r;
  const innerH = height - pad.t - pad.b;
  const xs = points.map((p,i) => pad.l + (points.length===1 ? innerW/2 : i*(innerW/(points.length-1))));
  const ys = points.map(p => pad.t + innerH - (p.value/maxY)*innerH);
  const path = xs.map((x,i)=>`${i===0?'M':'L'} ${x.toFixed(1)} ${ys[i].toFixed(1)}`).join(' ');
  const dots = xs.map((x,i)=>`<circle cx="${x.toFixed(1)}" cy="${ys[i].toFixed(1)}" r="3" fill="#7dd3a7"><title>${esc(points[i].label)}: ${points[i].value}</title></circle>`).join('');
  const yLabels = [0, Math.ceil(maxY/2), maxY].map(v => {
    const y = pad.t + innerH - (v/maxY)*innerH;
    return `<line x1="${pad.l}" y1="${y}" x2="${width-pad.r}" y2="${y}" stroke="#333" /><text x="${pad.l-6}" y="${y+4}" text-anchor="end" fill="#aaa" font-size="11">${v}</text>`;
  }).join('');
  const xEvery = Math.max(1, Math.ceil(points.length / 8));
  const xLabels = points.map((p,i) => (i % xEvery === 0 || i===points.length-1) ? `<text x="${xs[i].toFixed(1)}" y="${height-6}" text-anchor="middle" fill="#aaa" font-size="10">${esc(p.label.slice(5))}</text>` : '').join('');
  return `<svg viewBox="0 0 ${width} ${height}" width="100%" style="max-width:${width}px;display:block">
    ${yLabels}
    <path d="${path}" fill="none" stroke="#7dd3a7" stroke-width="2"/>
    ${dots}
    ${xLabels}
  </svg>`;
}

async function showMetrics() {
  try {
    const data = await api('/api/metrics');
    const m = data.metrics || {};
    $('editor').classList.add('hidden');
    $('editorEmpty').classList.add('hidden');
    $('metricsPanel').classList.remove('hidden');
    $('editorTitle').textContent = 'Metrics';
    $('metricsSummary').innerHTML = `
      <div class="card" style="flex:1"><div class="muted">Total opens</div><div style="font-size:24px">${m.total_opens||0}</div></div>
      <div class="card" style="flex:1"><div class="muted">Unique visitors</div><div style="font-size:24px">${m.unique_visitors||0}</div></div>
      <div class="card" style="flex:1"><div class="muted">Tracked templates</div><div style="font-size:24px">${Object.keys(m.by_template||{}).length}</div></div>`;

    const days = Object.entries(m.by_day||{}).sort((a,b)=>a[0].localeCompare(b[0])).slice(-30);
    $('chartDays').innerHTML = lineChart(days.map(([k,v]) => ({label:k, value:v})));

    const tpls = Object.entries(m.by_template||{}).sort((a,b)=>b[1]-a[1]).slice(0,15);
    $('chartTemplates').innerHTML = barChart(tpls.map(([k,v]) => ({label:k, value:v})));

    const since = Object.entries(m.opens_since_update||{}).map(([slug,v]) => {
      const upd = (data.template_updates||{})[slug];
      return { label: slug, value: v, suffix: upd ? ` (updated ${fmtTs(upd)})` : '' };
    }).sort((a,b)=>b.value-a.value).slice(0,15);
    $('chartSinceUpdate').innerHTML = barChart(since, {width:720, labelW:160});

    const devices = Object.entries(m.by_device||{}).sort((a,b)=>b[1]-a[1]);
    $('chartDevices').innerHTML = barChart(devices.map(([k,v]) => ({label:k, value:v, color:'#93c5fd'})));

    const countries = Object.entries(m.by_country||{}).sort((a,b)=>b[1]-a[1]).slice(0,15);
    $('chartCountries').innerHTML = barChart(countries.map(([k,v]) => ({label:k, value:v, color:'#f2c14e'})));

    const recent = (m.recent||[]).slice().reverse().slice(0,100);
    $('recentOpens').innerHTML = recent.length ? `<table style="width:100%;border-collapse:collapse">
      <thead><tr><th style="text-align:left;padding:4px;border-bottom:1px solid #444">Time</th><th style="text-align:left;padding:4px;border-bottom:1px solid #444">Template</th><th style="text-align:left;padding:4px;border-bottom:1px solid #444">Country</th><th style="text-align:left;padding:4px;border-bottom:1px solid #444">Device</th></tr></thead>
      <tbody>${recent.map(e=>`<tr><td style="padding:4px;border-bottom:1px solid #2a2a2a">${esc(fmtTs(e.ts))}</td><td style="padding:4px;border-bottom:1px solid #2a2a2a">${esc(e.slug)}</td><td style="padding:4px;border-bottom:1px solid #2a2a2a">${esc(e.country)}</td><td style="padding:4px;border-bottom:1px solid #2a2a2a">${esc(e.device)}</td></tr>`).join('')}</tbody></table>` : '<div class="muted">No opens recorded yet.</div>';
  } catch(e) {
    showStatus(e.message, 'error');
  }
}

function closeMetrics() {
  $('metricsPanel').classList.add('hidden');
  renderEditor();
}

// --- Live websocket ---
let ws = null;
let wsReconnectTimer = null;
let wsHelloUser = null;
const wsPeers = new Map(); // username -> lastSeen
let editingSendTimer = null;
let draftSendTimer = null;
let applyingRemoteDraft = false;

function wsSetStatus(text, ok) {
  const el = $('wsStatus');
  if (!el) return;
  el.textContent = text;
  el.style.background = ok ? '#245a42' : '#333';
  el.style.color = ok ? '#d7fff0' : '#ddd';
}

function wsRenderPresence() {
  const el = $('wsPresence');
  if (!el) return;
  const names = Array.from(wsPeers.keys());
  if (!names.length) { el.textContent = 'No other editors connected.'; return; }
  el.textContent = 'Online: ' + names.join(', ');
}

function wsLog(line) {
  const box = $('wsLog');
  if (!box) return;
  const div = document.createElement('div');
  div.style.padding = '6px 8px';
  div.style.border = '1px solid #333';
  div.style.borderRadius = '6px';
  div.style.background = '#151719';
  div.textContent = line;
  box.prepend(div);
  while (box.children.length > 40) box.removeChild(box.lastChild);
}

function connectWs() {
  if (ws && (ws.readyState === WebSocket.OPEN || ws.readyState === WebSocket.CONNECTING)) return;
  if (!me?.authenticated) return;
  const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
  const url = proto + '//' + location.host + '/api/ws';
  try { ws = new WebSocket(url); } catch (e) { wsSetStatus('offline', false); return; }
  wsSetStatus('connecting...', false);
  ws.onopen = () => {
    wsSetStatus('live', true);
    wsPeers.clear();
    wsRenderPresence();
    wsLog('Connected to live updates.');
  };
  ws.onclose = () => {
    wsSetStatus('offline', false);
    wsPeers.clear();
    wsRenderPresence();
    if (me?.authenticated) {
      clearTimeout(wsReconnectTimer);
      wsReconnectTimer = setTimeout(connectWs, 2000);
    }
  };
  ws.onerror = () => { try { ws.close(); } catch {} };
  ws.onmessage = async (ev) => {
    let msg;
    try { msg = JSON.parse(ev.data); } catch { return; }
    const type = msg.type;
    if (type === 'hello') {
      wsHelloUser = msg.user || null;
      return;
    }
    if (type === 'presence') {
      const by = msg.by;
      if (!by || by === wsHelloUser) return;
      if (msg.kind === 'join') wsPeers.set(by, Date.now());
      if (msg.kind === 'leave') wsPeers.delete(by);
      wsRenderPresence();
      wsLog(`${by} ${msg.kind === 'join' ? 'joined' : 'left'}`);
      return;
    }
    if (type === 'editing') {
      const by = msg.by;
      if (!by || by === wsHelloUser) return;
      wsPeers.set(by, Date.now());
      wsRenderPresence();
      const slug = msg.slug ? ` (${msg.slug})` : '';
      const field = msg.field ? `: ${msg.field}` : '';
      wsLog(`${by} is editing${slug}${field}`);
      return;
    }
    if (type === 'draft_update' || type === 'draft_saved') {
      const by = msg.by || 'someone';
      const slug = msg.slug || '';
      const isSelf = by === wsHelloUser;
      if (!isSelf) wsLog(`${by} updated draft ${slug}`);

      // Always track server timestamps for the currently open template so save/publish
      // conflict checks don't go stale after WS autosaves.
      if (current && current.slug === slug) {
        if (msg.updated_at !== undefined) current.updated_at = msg.updated_at;
        if (msg.published_at !== undefined) current.published_at = msg.published_at;
      }

      if (current && current.slug === slug && !isSelf && msg.draft_document) {
        const collapsed = (ensureDocument().templates || []).map(t => !!ui(t).collapsed);
        const active = document.activeElement;
        const isTyping = active && (active.tagName === 'INPUT' || active.tagName === 'TEXTAREA' || active.tagName === 'SELECT') && active.closest('#editor');
        applyingRemoteDraft = true;
        try {
          current.title = msg.title ?? current.title;
          current.draft_document = msg.draft_document;
          if (msg.canvas_page_url !== undefined) current.canvas_page_url = msg.canvas_page_url;
          if (msg.canvas_image_url !== undefined) current.canvas_image_url = msg.canvas_image_url;
          dirty = false;
          (ensureDocument().templates || []).forEach((t, i) => { ui(t).collapsed = !!collapsed[i]; });
          if (!isTyping) {
            renderEditor();
            drawPreview();
          } else {
            // Keep focus while typing; just refresh preview/title.
            $('editorTitle').textContent = current.isNew ? 'New template' : `Editing: ${current.slug}`;
            $('publicUrl').value = current.slug ? (location.origin + '/t/' + encodeURIComponent(current.slug) + '.json') : '';
            $('draftUrl').value = current.slug ? (location.origin + '/t/' + encodeURIComponent(current.slug) + '.draft.json') : '';
            drawPreview();
          }
        } finally {
          applyingRemoteDraft = false;
        }
      } else if (!isSelf) {
        try { await refreshTemplates(); } catch {}
      }
      return;
    }

    if (type === 'template_published' || type === 'template_created' || type === 'template_deleted') {
      const by = msg.by || 'someone';
      const slug = msg.slug || '';
      const verb = type === 'template_published' ? 'published' : type === 'template_created' ? 'created' : 'deleted';
      if (by !== wsHelloUser) wsLog(`${by} ${verb} ${slug}`);
      try { await refreshTemplates(); } catch {}
      if (type === 'template_deleted' && current && current.slug === slug && by !== wsHelloUser) {
        current = null;
        renderList();
        renderEditor();
        showStatus(`Template ${slug} was deleted by ${by}`, 'error');
      } else if (type === 'template_published' && current && current.slug === slug && by !== wsHelloUser) {
        try {
          const fresh = await api('/api/templates/' + encodeURIComponent(slug));
          const collapsed = (ensureDocument().templates || []).map(t => !!ui(t).collapsed);
          const wasDirty = dirty;
          current = fresh; current.isNew = false;
          if (!wasDirty) dirty = false;
          (ensureDocument().templates || []).forEach((t, i) => { ui(t).collapsed = !!collapsed[i]; });
          renderList(); renderEditor(); drawPreview();
          showStatus(`Template ${slug} was published by ${by}.`, 'ok');
        } catch (e) {}
      } else {
        renderList();
      }
      return;
    }
  };
}

function sendEditingPing(field) {
  if (!ws || ws.readyState !== WebSocket.OPEN) return;
  if (!current?.slug) return;
  clearTimeout(editingSendTimer);
  editingSendTimer = setTimeout(() => {
    try {
      ws.send(JSON.stringify({ type: 'editing', slug: current.slug, field: field || '' }));
    } catch {}
  }, 400);
}

function sendDraftUpdate() {
  if (applyingRemoteDraft) return;
  if (!ws || ws.readyState !== WebSocket.OPEN) return;
  if (!current?.slug || current.isNew) return;
  clearTimeout(draftSendTimer);
  draftSendTimer = setTimeout(() => {
    try {
      const doc = ensureDocument();
      ws.send(JSON.stringify({
        type: 'draft_update',
        slug: current.slug,
        title: $('title')?.value ?? current.title ?? '',
        document: doc,
        canvas_page_url: $('canvasPageUrl')?.value?.trim() || null,
        canvas_image_url: $('canvasImageUrl')?.value?.trim() || null,
      }));
      dirty = false;
      showStatus('Draft synced', 'ok');
    } catch (e) {}
  }, 500);
}

function bind() {
  document.addEventListener('input', (e) => {
    if (!current) return;
    const t = e.target;
    if (!(t instanceof HTMLElement)) return;
    if (t.closest('#editor')) {
      const field = t.dataset?.k || t.id || 'field';
      sendEditingPing(field);
      sendDraftUpdate();
    }
  });
  $('discordLoginBtn').onclick = () => { window.location.href = '/api/auth/discord/login'; };
  $('logoutBtn').onclick = async () => { try { await api('/api/logout', {method:'POST'}); showStatus('Logged out','ok'); await loadMe(); } catch(e){ showStatus(e.message,'error'); } };
  $('refreshBtn').onclick = async () => { try { await refreshTemplates(); if (isManagement()) await refreshUsers(); showStatus('Refreshed','ok'); } catch(e){ showStatus(e.message,'error'); } };
  $('newTemplateBtn').onclick = () => { current = newTemplateMeta(); dirty=false; canvasBg=null; renderList(); renderEditor(); drawPreview(); };
  $('saveBtn').onclick = saveCurrent;
  $('publishBtn').onclick = publishCurrent;
  $('rollbackBtn').onclick = rollbackCurrent;
  $('deleteBtn').onclick = deleteCurrent;
  $('addWhitelistBtn').onclick = () => { if (!current) return; ensureDocument().whitelist.push({name:'',url:''}); dirty=true; renderWhitelist(); sendDraftUpdate(); };
  $('addTemplateBtn').onclick = () => { if (!current) return; ensureDocument().templates.unshift({name:'',sources:[],x:0,y:0,frameWidth:null,frameHeight:null,frameCount:1,secondsPerFrame:null,startTimestamp:0,looping:null,priority:null,blinkingPeriodMillis:null}); dirty=true; renderTemplateEntries(); drawPreview(); sendDraftUpdate(); };
  $('collapseAllTemplatesBtn').onclick = () => {
    if (!current) return;
    const doc = ensureDocument();
    doc.templates.forEach(t => { ui(t).collapsed = true; });
    renderTemplateEntries();
  };
  $('slug').oninput = (e) => { if (current?.isNew) { current.slug = e.target.value; $('publicUrl').value = current.slug ? (location.origin + '/t/' + encodeURIComponent(current.slug.trim()) + '.json') : ''; dirty=true; renderList(); updatePxlsUi(); } };
  $('title').oninput = (e) => { if (!current) return; current.title = e.target.value; dirty=true; renderList(); updatePxlsUi(); };
  $('faction').oninput = (e) => { if (!current) return; ensureDocument().faction = e.target.value; dirty=true; };
  $('contact').oninput = (e) => { if (!current) return; ensureDocument().contact = e.target.value; dirty=true; };
  $('canvasPageUrl').oninput = (e) => { if (!current) return; current.canvas_page_url = e.target.value.trim() || null; dirty=true; const inferred = inferCanvasImageUrl(current.canvas_page_url, $('canvasImageUrl').value); if (inferred && !$('canvasImageUrl').value.trim()) $('canvasImageUrl').placeholder = inferred; };
  $('canvasImageUrl').oninput = (e) => { if (!current) return; current.canvas_image_url = e.target.value.trim() || null; dirty=true; };
  $('loadCanvasBtn').onclick = async () => {
    if (!current) return;
    const page = $('canvasPageUrl').value.trim();
    let img = $('canvasImageUrl').value.trim();
    if (!img) img = inferCanvasImageUrl(page, '');
    if (!img) return showStatus('Enter a canvas image URL (or a Ludwig /place page URL).', 'error');
    $('canvasImageUrl').value = img;
    current.canvas_page_url = page || null;
    current.canvas_image_url = img;
    dirty = true;
    await loadCanvasBackground(img);
  };
  $('refreshCanvasBtn').onclick = async () => {
    const page = $('canvasPageUrl').value.trim();
    let img = $('canvasImageUrl').value.trim() || inferCanvasImageUrl(page, '') || (canvasBg && canvasBg.url) || '';
    if (!img) return showStatus('No canvas image to refresh.', 'error');
    $('canvasImageUrl').value = img;
    await loadCanvasBackground(img, { refresh: true, keepView: true });
  };
  $('clearCanvasBtn').onclick = () => { canvasBg = null; if (current) { current.canvas_page_url = null; current.canvas_image_url = null; $('canvasPageUrl').value=''; $('canvasImageUrl').value=''; dirty=true; } drawPreview(); showStatus('Canvas background cleared', 'ok'); };
  $('pxlsCanvasBase').oninput = () => updatePxlsUi();
  $('copyPxlsLinkBtn').onclick = async () => {
    const v = $('pxlsLink').value.trim();
    if (!v) return showStatus('No pxls link to copy (set pxls canvas URL and load template images for bounds).', 'error');
    try { await navigator.clipboard.writeText(v); showStatus('Pxls link copied', 'ok'); }
    catch { $('pxlsLink').select(); document.execCommand('copy'); showStatus('Pxls link copied', 'ok'); }
  };
  $('openPxlsOverlayBtn').onclick = () => {
    const v = $('pxlsOverlayUrl').value.trim();
    if (!v) return showStatus('No overlay URL (save template first).', 'error');
    window.open(v, '_blank');
  };
  $('metricsBtn').onclick = () => showMetrics();
  $('closeMetricsBtn').onclick = () => closeMetrics();
  $('lockTemplateMove').onchange = (e) => { lockTemplateMove = !!e.target.checked; };
  $('saveAccessBtn').onclick = async () => {
    try {
      const discordId = $('accessDiscordId').value.trim();
      const username = $('accessUsername').value.trim();
      const type = $('accessType').value;
      const access = type === 'template'
        ? { type: 'template', slug: $('accessTemplateSlug').value.trim() }
        : { type };
      await api('/api/users', { method: 'POST', body: { discord_id: discordId, username: username || null, access } });
      $('accessDiscordId').value = '';
      $('accessUsername').value = '';
      $('accessTemplateSlug').value = '';
      showStatus('Access saved', 'ok');
      await refreshUsers();
    } catch (e) { showStatus(e.message, 'error'); }
  };

  $('accessType').onchange = () => {
    $('accessTemplateSlug').style.display = $('accessType').value === 'template' ? '' : 'none';
  };
  $('accessTemplateSlug').style.display = $('accessType').value === 'template' ? '' : 'none';
}

// Canvas preview
const canvas = $('preview');
const wrap = $('canvasWrap');
const ctx = canvas.getContext('2d');
let view = { x: 0, y: 0, zoom: 8 }; // world pixel at center
let dragging = false; let dragStart = null;
let imageCache = new Map(); // url -> {img, ok}
let canvasBg = null; // {img,url,w,h}
const uiState = new WeakMap();
function ui(t){ if(!uiState.has(t)) uiState.set(t,{collapsed:true}); return uiState.get(t); }
let dragTemplateIndex = null;
let lockTemplateMove = false;
let activeCanvasTemplateIndex = null;

async function loadCanvasBackground(url, opts={}) {
  url = (url||'').trim();
  if (!url) { canvasBg = null; drawPreview(); return; }
  try {
    showStatus(opts.refresh ? 'Refreshing canvas background...' : 'Loading canvas background...', '');
    const proxied = '/api/proxy-image?url=' + encodeURIComponent(url) + (opts.refresh ? '&_ts=' + Date.now() : '');
    const img = new Image();
    await new Promise((resolve, reject) => {
      img.onload = resolve;
      img.onerror = () => reject(new Error('Failed to load canvas image'));
      img.src = proxied;
    });
    const keepView = !!opts.keepView && !!canvasBg;
    canvasBg = { img, url, w: img.naturalWidth, h: img.naturalHeight };
    if (!keepView) {
      // Center view on canvas center on first load
      view.x = img.naturalWidth / 2;
      view.y = img.naturalHeight / 2;
      view.zoom = Math.max(0.1, Math.min(40, (wrap.getBoundingClientRect().width * 0.8) / Math.max(1, img.naturalWidth)));
    }
    drawPreview();
    showStatus((opts.refresh ? 'Canvas refreshed' : 'Canvas loaded') + ' (' + img.naturalWidth + 'x' + img.naturalHeight + ')', 'ok');
  } catch (e) {
    showStatus(e.message || String(e), 'error');
  }
}

function resizeCanvas() {
  const r = wrap.getBoundingClientRect();
  const dpr = window.devicePixelRatio || 1;
  canvas.width = Math.max(100, Math.floor(r.width * dpr));
  canvas.height = Math.max(100, Math.floor(r.height * dpr));
  ctx.setTransform(dpr,0,0,dpr,0,0);
  drawPreview();
}
window.addEventListener('resize', resizeCanvas);

function worldToScreen(wx, wy) {
  const r = wrap.getBoundingClientRect();
  return { x: r.width/2 + (wx - view.x) * view.zoom, y: r.height/2 + (wy - view.y) * view.zoom };
}
function screenToWorld(sx, sy) {
  const r = wrap.getBoundingClientRect();
  return { x: view.x + (sx - r.width/2) / view.zoom, y: view.y + (sy - r.height/2) / view.zoom };
}

function getTemplateBounds(t) {
  const x = Number(t.x) || 0;
  const y = Number(t.y) || 0;
  let fw = t.frameWidth ? Number(t.frameWidth) : null;
  let fh = t.frameHeight ? Number(t.frameHeight) : null;
  if (!fw || !fh) {
    const src = (t.sources || []).find(s => s && s.trim());
    const entry = src ? getImage(src) : null;
    if (entry && entry.ok) {
      fw = fw || entry.img.naturalWidth;
      fh = fh || entry.img.naturalHeight;
    }
  }
  return { x, y, w: fw || 0, h: fh || 0 };
}

function hitTestTemplate(worldX, worldY) {
  const doc = current ? ensureDocument() : null;
  const arr = doc?.templates || [];
  // Highest priority is first in list.
  for (let i = 0; i < arr.length; i++) {
    const b = getTemplateBounds(arr[i]);
    if (b.w <= 0 || b.h <= 0) continue;
    if (worldX >= b.x && worldX < b.x + b.w && worldY >= b.y && worldY < b.y + b.h) {
      return { index: i, template: arr[i], bounds: b };
    }
  }
  return null;
}

function getImage(url) {
  url = (url||'').trim();
  if (!url) return null;
  const abs = new URL(url, location.origin).href;
  if (imageCache.has(abs)) return imageCache.get(abs);
  const entry = { img: new Image(), ok:false, loading:true };
  entry.img.onload = () => { entry.ok=true; entry.loading=false; drawPreview(); };
  entry.img.onerror = () => { entry.ok=false; entry.loading=false; drawPreview(); };
  entry.img.src = abs;
  imageCache.set(abs, entry);
  return entry;
}

let progressStats = { totalDone:0, total:0, per: [], ready:false, reason:'' };

function computeProgress() {
  const doc = current ? ensureDocument() : null;
  const templatesArr = doc?.templates || [];
  if (!canvasBg || !canvasBg.img) {
    progressStats = { totalDone:0, total:0, per: templatesArr.map(()=>null), ready:false, reason:'Load canvas background to compute progress' };
    renderProgressUI();
    return;
  }
  if (!computeProgress._bgCanvas || computeProgress._bgKey !== (canvasBg.url + ':' + canvasBg.w + 'x' + canvasBg.h)) {
    const c = document.createElement('canvas'); c.width = canvasBg.w; c.height = canvasBg.h;
    const g = c.getContext('2d', { willReadFrequently: true });
    g.drawImage(canvasBg.img, 0, 0);
    computeProgress._bgCanvas = c;
    computeProgress._bgCtx = g;
    computeProgress._bgData = g.getImageData(0,0,c.width,c.height).data;
    computeProgress._bgKey = canvasBg.url + ':' + canvasBg.w + 'x' + canvasBg.h;
  }
  const bg = computeProgress._bgData;
  const bw = canvasBg.w, bh = canvasBg.h;
  let totalDone=0, total=0;
  const per = templatesArr.map((t) => {
    const src = (t.sources || []).find(s => s && s.trim());
    if (!src) return {done:0,total:0,pct:0,reason:'no source'};
    const entry = getImage(src);
    if (!entry || !entry.ok) return {done:0,total:0,pct:0,reason:'loading'};
    const img = entry.img;
    const x = Number(t.x)||0;
    const y = Number(t.y)||0;
    const fw = t.frameWidth ? Number(t.frameWidth) : img.naturalWidth;
    const fh = t.frameHeight ? Number(t.frameHeight) : img.naturalHeight;
    const key = src + '|' + fw + '|' + fh + '|' + img.naturalWidth + '|' + img.naturalHeight;
    if (!computeProgress._imgCache) computeProgress._imgCache = new Map();
    let data = computeProgress._imgCache.get(key);
    if (!data) {
      try {
        const c = document.createElement('canvas'); c.width = img.naturalWidth; c.height = img.naturalHeight;
        const g = c.getContext('2d', { willReadFrequently: true });
        g.drawImage(img,0,0);
        data = {data: g.getImageData(0,0,c.width,c.height).data, w:c.width, h:c.height};
        computeProgress._imgCache.set(key, data);
      } catch (e) {
        return {done:0,total:0,pct:0,reason:'image not readable (CORS?)'};
      }
    }
    let done=0, count=0;
    for (let py=0; py<fh; py++) {
      for (let px=0; px<fw; px++) {
        const si = (py*data.w + px) * 4;
        const a = data.data[si+3];
        if (a < 128) continue;
        const bx = x + px;
        const by = y + py;
        if (bx < 0 || by < 0 || bx >= bw || by >= bh) { count++; continue; }
        const bi = (by*bw + bx) * 4;
        if (data.data[si] === bg[bi] && data.data[si+1] === bg[bi+1] && data.data[si+2] === bg[bi+2]) done++;
        count++;
      }
    }
    totalDone += done; total += count;
    return {done, total:count, pct: count? (done/count*100):0};
  });
  progressStats = { totalDone, total, per, ready:true };
  renderProgressUI();
}

function renderProgressUI() {
  const g = document.getElementById('globalProgress');
  if (g) {
    if (!progressStats.ready) g.textContent = progressStats.reason || 'No progress data';
    else g.textContent = `Global: ${progressStats.totalDone.toLocaleString()} / ${progressStats.total.toLocaleString()} px (${progressStats.total ? (progressStats.totalDone/progressStats.total*100).toFixed(2) : '0.00'}%)`;
  }
  const per = progressStats.per || [];
  document.querySelectorAll('[data-progress-index]').forEach((el) => {
    const i = Number(el.dataset.progressIndex);
    const st = per[i];
    if (!st) { el.textContent = progressStats.ready ? '' : (progressStats.reason || ''); return; }
    if (st.reason) { el.textContent = st.reason; return; }
    el.textContent = `${st.done.toLocaleString()} / ${st.total.toLocaleString()} px (${st.pct.toFixed(2)}%)`;
  });
}

function scheduleProgressCompute() {
  const now = Date.now();
  if (now - (scheduleProgressCompute._last || 0) < 1500) return;
  scheduleProgressCompute._last = now;
  setTimeout(computeProgress, 0);
}

function drawPreview() {
  const r = wrap.getBoundingClientRect();
  const w = r.width, h = r.height;
  ctx.save();
  ctx.setTransform(window.devicePixelRatio||1,0,0,window.devicePixelRatio||1,0,0);
  ctx.clearRect(0,0,w,h);

  // origin crosshair
  const o = worldToScreen(0,0);
  ctx.strokeStyle = 'rgba(255,255,255,0.25)';
  ctx.lineWidth = 1;
  ctx.beginPath(); ctx.moveTo(o.x, 0); ctx.lineTo(o.x, h); ctx.moveTo(0, o.y); ctx.lineTo(w, o.y); ctx.stroke();

  // grid at 1px world when zoomed in
  if (view.zoom >= 8) {
    const topLeft = screenToWorld(0,0);
    const botRight = screenToWorld(w,h);
    const startX = Math.floor(topLeft.x);
    const endX = Math.ceil(botRight.x);
    const startY = Math.floor(topLeft.y);
    const endY = Math.ceil(botRight.y);
    const maxLines = 400;
    if ((endX-startX) <= maxLines && (endY-startY) <= maxLines) {
      ctx.strokeStyle = 'rgba(255,255,255,0.06)';
      ctx.beginPath();
      for (let x=startX; x<=endX; x++) { const p = worldToScreen(x,0); ctx.moveTo(p.x+0.5, 0); ctx.lineTo(p.x+0.5, h); }
      for (let y=startY; y<=endY; y++) { const p = worldToScreen(0,y); ctx.moveTo(0, p.y+0.5); ctx.lineTo(w, p.y+0.5); }
      ctx.stroke();
    }
  }

  // canvas background image
  if (canvasBg && canvasBg.ok !== false) {
    const pos = worldToScreen(0, 0);
    const dw = canvasBg.w * view.zoom;
    const dh = canvasBg.h * view.zoom;
    ctx.imageSmoothingEnabled = false;
    ctx.fillStyle = '#ffffff';
    ctx.fillRect(pos.x, pos.y, dw, dh);
    ctx.drawImage(canvasBg.img, 0, 0, canvasBg.w, canvasBg.h, pos.x, pos.y, dw, dh);
    ctx.strokeStyle = 'rgba(255,255,255,0.5)';
    ctx.lineWidth = 1;
    ctx.strokeRect(pos.x+0.5, pos.y+0.5, dw, dh);
  }

  const doc = current ? ensureDocument() : null;
  const templatesArr = doc?.templates || [];
  let info = `x=${view.x.toFixed(2)} y=${view.y.toFixed(2)} zoom=${view.zoom.toFixed(2)}px`;
  if (canvasBg) info += ` | canvas ${canvasBg.w}x${canvasBg.h}`;
  // Draw lower-priority (later in list) first, higher-priority (earlier in list) last so top of list appears on top.
  for (let idx = templatesArr.length - 1; idx >= 0; idx--) {
    const t = templatesArr[idx];
    const src = (t.sources || []).find(s => s && s.trim());
    if (!src) continue;
    const entry = getImage(src);
    if (!entry || !entry.ok) continue;
    const img = entry.img;
    const x = Number(t.x)||0;
    const y = Number(t.y)||0;
    const fw = t.frameWidth ? Number(t.frameWidth) : img.naturalWidth;
    const fh = t.frameHeight ? Number(t.frameHeight) : img.naturalHeight;
    const pos = worldToScreen(x, y);
    const dw = fw * view.zoom;
    const dh = fh * view.zoom;
    ctx.imageSmoothingEnabled = false;
    ctx.globalAlpha = 0.9;
    ctx.drawImage(img, 0, 0, fw, fh, pos.x, pos.y, dw, dh);
    ctx.globalAlpha = 1;
    ctx.strokeStyle = idx === 0 ? 'rgba(125,211,167,0.9)' : 'rgba(242,193,78,0.9)';
    ctx.lineWidth = 1;
    ctx.strokeRect(pos.x+0.5, pos.y+0.5, dw, dh);
    ctx.fillStyle = 'rgba(0,0,0,0.7)';
    const label = `${t.name || 'Template '+(idx+1)} (${x},${y})`;
    ctx.font = '12px sans-serif';
    const tw = ctx.measureText(label).width;
    ctx.fillRect(pos.x, pos.y - 18, tw + 8, 18);
    ctx.fillStyle = '#fff';
    ctx.fillText(label, pos.x + 4, pos.y - 5);
  }
  ctx.restore();
  $('previewInfo').textContent = info + (templatesArr.length ? ` | ${templatesArr.length} template(s)` : '');
  scheduleProgressCompute();
  updatePxlsUi();
}

let dragMode = null; // { kind:'pan', ... } | { kind:'template', index, template, offsetX, offsetY }

function setActiveCanvasTemplate(index) {
  activeCanvasTemplateIndex = (index === null || index === undefined) ? null : index;
  document.querySelectorAll('.template-card[data-index]').forEach((card) => {
    const i = Number(card.dataset.index);
    const active = activeCanvasTemplateIndex !== null && i === activeCanvasTemplateIndex;
    card.style.outline = active ? '2px solid #7dd3a7' : '';
    card.style.boxShadow = active ? '0 0 0 2px rgba(125,211,167,0.15)' : '';
  });
}

canvas.addEventListener('mousedown', (e) => {
  if (e.button !== 0 && e.button !== 1) return;
  e.preventDefault();
  const rect = wrap.getBoundingClientRect();
  const sx = e.clientX - rect.left;
  const sy = e.clientY - rect.top;
  const world = screenToWorld(sx, sy);
  const isMiddle = e.button === 1;
  const canMoveTemplate = !isMiddle && !lockTemplateMove;
  const hit = canMoveTemplate ? hitTestTemplate(world.x, world.y) : null;
  if (hit) {
    dragMode = { kind:'template', index: hit.index, template: hit.template, offsetX: world.x - hit.bounds.x, offsetY: world.y - hit.bounds.y };
    setActiveCanvasTemplate(hit.index);
    canvas.classList.add('dragging');
  } else {
    dragMode = { kind:'pan', x:e.clientX, y:e.clientY, vx:view.x, vy:view.y };
    if (!isMiddle) setActiveCanvasTemplate(null);
    canvas.classList.add('dragging');
  }
});
window.addEventListener('mousemove', (e) => {
  if (!dragMode) {
    // hover cursor
    const rect = wrap.getBoundingClientRect();
    const world = screenToWorld(e.clientX - rect.left, e.clientY - rect.top);
    const hit = lockTemplateMove ? null : hitTestTemplate(world.x, world.y);
    canvas.style.cursor = hit ? 'move' : 'grab';
    return;
  }
  if (dragMode.kind === 'pan') {
    const dx = e.clientX - dragMode.x;
    const dy = e.clientY - dragMode.y;
    view.x = dragMode.vx - dx / view.zoom;
    view.y = dragMode.vy - dy / view.zoom;
    drawPreview();
    return;
  }
  if (dragMode.kind === 'template') {
    const rect = wrap.getBoundingClientRect();
    const world = screenToWorld(e.clientX - rect.left, e.clientY - rect.top);
    const nx = Math.round(world.x - dragMode.offsetX);
    const ny = Math.round(world.y - dragMode.offsetY);
    dragMode.template.x = nx;
    dragMode.template.y = ny;
    dirty = true;
    // update inputs without re-rendering whole list
    const card = document.querySelector(`.template-card[data-index="${dragMode.index}"]`);
    if (card) {
      const xInp = card.querySelector('[data-k="x"]');
      const yInp = card.querySelector('[data-k="y"]');
      if (xInp && document.activeElement !== xInp) xInp.value = String(nx);
      if (yInp && document.activeElement !== yInp) yInp.value = String(ny);
    }
    setActiveCanvasTemplate(dragMode.index);
    drawPreview();
  }
});
window.addEventListener('mouseup', () => { dragMode=null; canvas.classList.remove('dragging'); });
canvas.addEventListener('auxclick', (e) => { if (e.button === 1) e.preventDefault(); });
canvas.addEventListener('wheel', (e) => {
  e.preventDefault();
  const rect = wrap.getBoundingClientRect();
  const sx = e.clientX - rect.left;
  const sy = e.clientY - rect.top;
  const before = screenToWorld(sx, sy);
  const factor = Math.exp(-e.deltaY * 0.0015);
  view.zoom = Math.min(100, Math.max(0.1, view.zoom * factor));
  const after = screenToWorld(sx, sy);
  view.x += before.x - after.x;
  view.y += before.y - after.y;
  drawPreview();
}, { passive:false });

bind();
resizeCanvas();
loadMe().catch(e => showStatus(e.message, 'error'));
