// evaTorrent Frontend Client Application

function escapeHtml(str) {
  if (str === null || str === undefined) return '';
  return String(str)
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#039;');
}

let torrents = [];
let selectedTorrentHash = null;
let inspectorFiles = [];
let inspectorFilesHash = null;
let pendingFileSel = null; // {path: bool} unsaved checkbox edits (survives telemetry re-renders)
let currentFilter = 'all';
let searchQuery = '';
let activeInspectorTab = 'overview';
let ws = null;
let reconnectTimer = null;

let authState = {
  setup_required: false,
  is_authenticated: false,
  user_email: null,
  google_enabled: false,
  google_client_id: null,
};

// --- Authentication & Setup ---

async function checkAuth() {
  try {
    const res = await fetch('/api/auth/status');
    if (!res.ok) return false;
    const data = await res.json();
    authState = data;

    const modal = document.getElementById('modal-auth');
    const viewSetup = document.getElementById('view-setup');
    const viewLogin = document.getElementById('view-login');
    const userGroup = document.getElementById('nav-user-group');
    const userDisplay = document.getElementById('user-display');

    if (data.setup_required) {
      modal.classList.remove('hidden');
      viewSetup.classList.remove('hidden');
      viewLogin.classList.add('hidden');
      userGroup.classList.add('hidden');
      document.getElementById('auth-title').textContent = 'Setup Administrator';
      document.getElementById('auth-subtitle').textContent = 'Register your primary email to secure evaTorrent';
      return false;
    } else if (!data.is_authenticated) {
      modal.classList.remove('hidden');
      viewSetup.classList.add('hidden');
      viewLogin.classList.remove('hidden');
      userGroup.classList.add('hidden');
      document.getElementById('auth-title').textContent = 'Sign In to evaTorrent';
      document.getElementById('auth-subtitle').textContent = 'Authorized Administrator Access';

      if (data.admin_email_masked) {
        document.getElementById('login-email').placeholder = `Authorized: ${data.admin_email_masked}`;
      }

      setupGoogleAuth(data.google_client_id);
      return false;
    } else {
      modal.classList.add('hidden');
      viewSetup.classList.add('hidden');
      viewLogin.classList.add('hidden');
      userGroup.classList.remove('hidden');
      userDisplay.textContent = data.user_email;
      document.querySelector('.btn-tokens')?.classList.toggle('hidden', !data.is_admin);
      connectWebSocket();
      loadRecentSearches();
      loadSpeedProfiles();
      if (currentMainView === 'subtitles') loadSubtitleVideos(); // it was empty before the sign-in
      return true;
    }
  } catch (err) {
    console.error('Error checking auth:', err);
    return false;
  }
}

function switchAuthTab(tab) {
  document.querySelectorAll('.auth-tab').forEach(t => t.classList.remove('active'));
  document.querySelectorAll('.auth-tab-content').forEach(c => c.classList.remove('active'));

  if (tab === 'otp') {
    document.getElementById('tab-btn-otp').classList.add('active');
    document.getElementById('auth-tab-otp').classList.add('active');
  } else if (tab === 'google') {
    document.getElementById('tab-btn-google').classList.add('active');
    document.getElementById('auth-tab-google').classList.add('active');
  }
}

async function submitSetup() {
  const email = document.getElementById('setup-email').value.trim();
  const googleId = document.getElementById('setup-google-id').value.trim();

  if (!email) {
    showToast('Please provide an administrator email.', 'error');
    return;
  }

  const btn = document.getElementById('btn-setup-submit');
  btn.disabled = true;
  btn.textContent = 'Saving setup...';

  try {
    const res = await fetch('/api/auth/setup', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ admin_email: email, google_client_id: googleId || null }),
    });
    const data = await res.json();
    if (res.ok) {
      showToast('Setup complete! Welcome to evaTorrent.', 'success');
      await checkAuth();
    } else {
      showToast(data.detail || 'Setup failed.', 'error');
    }
  } catch (err) {
    showToast('Failed to complete setup.', 'error');
  } finally {
    btn.disabled = false;
    btn.textContent = 'Complete Setup & Sign In';
  }
}

async function requestLoginOTP() {
  const email = document.getElementById('login-email').value.trim();
  if (!email) {
    showToast('Please enter your authorized email.', 'error');
    return;
  }

  const btn = document.getElementById('btn-request-otp');
  btn.disabled = true;
  btn.textContent = 'Sending code...';

  try {
    const res = await fetch('/api/auth/otp/request', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ email }),
    });
    const data = await res.json();
    if (res.ok) {
      showToast(data.message || 'OTP sent! Check your inbox.', 'success');
      document.getElementById('otp-code-group').classList.remove('hidden');
      document.getElementById('btn-request-otp').classList.add('hidden');
      document.getElementById('btn-verify-otp').classList.remove('hidden');
      document.getElementById('login-otp').focus();
    } else {
      showToast(data.detail || 'Failed to send OTP code.', 'error');
    }
  } catch (err) {
    showToast('Failed to request OTP code.', 'error');
  } finally {
    btn.disabled = false;
    btn.textContent = 'Send Login Code';
  }
}

async function handleOTPSubmit() {
  const email = document.getElementById('login-email').value.trim();
  const otp = document.getElementById('login-otp').value.trim();

  if (!email || !otp) {
    showToast('Please enter both email and 6-digit code.', 'error');
    return;
  }

  const btn = document.getElementById('btn-verify-otp');
  btn.disabled = true;
  btn.textContent = 'Verifying...';

  try {
    const res = await fetch('/api/auth/otp/verify', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ email, otp }),
    });
    const data = await res.json();
    if (res.ok) {
      showToast('Logged in successfully!', 'success');
      await checkAuth();
    } else {
      showToast(data.detail || 'Invalid verification code.', 'error');
    }
  } catch (err) {
    showToast('Verification failed.', 'error');
  } finally {
    btn.disabled = false;
    btn.textContent = 'Verify & Sign In';
  }
}

function setupGoogleAuth(clientId) {
  const container = document.getElementById('google-btn-container');
  const disabledMsg = document.getElementById('google-disabled-msg');

  if (!clientId) {
    container.style.display = 'none';
    disabledMsg.classList.remove('hidden');
    return;
  }

  container.style.display = 'flex';
  disabledMsg.classList.add('hidden');

  if (window.google && window.google.accounts && window.google.accounts.id) {
    try {
      google.accounts.id.initialize({
        client_id: clientId,
        callback: handleGoogleCredentialResponse,
      });
      google.accounts.id.renderButton(container, {
        theme: 'filled_black',
        size: 'large',
        text: 'signin_with',
        shape: 'rectangular',
        width: 280,
      });
    } catch (e) {
      console.warn('Google Identity initialization error:', e);
    }
  }
}

async function handleGoogleCredentialResponse(response) {
  if (!response || !response.credential) return;

  try {
    const res = await fetch('/api/auth/google', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ credential: response.credential }),
    });
    const data = await res.json();
    if (res.ok) {
      showToast('Google Sign-In successful!', 'success');
      await checkAuth();
    } else {
      showToast(data.detail || 'Google authentication failed.', 'error');
    }
  } catch (err) {
    showToast('Failed to authenticate with Google.', 'error');
  }
}

async function logout() {
  try {
    await fetch('/api/auth/logout', { method: 'POST' });
    if (ws) ws.close();
    showToast('Signed out.', 'info');
    await checkAuth();
  } catch (err) {
    console.error('Logout error:', err);
  }
}

// Format utilities
function formatBytes(bytes, decimals = 2) {
  if (!bytes || bytes === 0) return '0 B';
  const k = 1024;
  const dm = decimals < 0 ? 0 : decimals;
  const sizes = ['B', 'KB', 'MB', 'GB', 'TB'];
  const i = Math.floor(Math.log(bytes) / Math.log(k));
  return parseFloat((bytes / Math.pow(k, i)).toFixed(dm)) + ' ' + sizes[i];
}

function formatSpeed(bytesPerSec) {
  return formatBytes(bytesPerSec) + '/s';
}

function formatDuration(seconds) {
  if (seconds === null || seconds === undefined) return '∞';
  if (seconds <= 0) return '0s';
  const hrs = Math.floor(seconds / 3600);
  const mins = Math.floor((seconds % 3600) / 60);
  const secs = seconds % 60;
  if (hrs > 0) return `${hrs}h ${mins}m`;
  if (mins > 0) return `${mins}m ${secs}s`;
  return `${secs}s`;
}

// Toast Notifications
function showToast(message, type = 'info') {
  const container = document.getElementById('toast-container');
  const toast = document.createElement('div');
  toast.className = `toast ${type}`;
  toast.textContent = message;
  container.appendChild(toast);
  setTimeout(() => {
    toast.style.opacity = '0';
    toast.style.transform = 'translateX(100%)';
    toast.style.transition = 'all 0.3s ease';
    setTimeout(() => toast.remove(), 300);
  }, 3500);
}

// WebSocket Connection
function connectWebSocket() {
  const protocol = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
  const wsUrl = `${protocol}//${window.location.host}/ws`;

  ws = new WebSocket(wsUrl);

  ws.onopen = () => {
    console.log('[evaTorrent] WebSocket connected');
    if (reconnectTimer) clearTimeout(reconnectTimer);
  };

  ws.onmessage = (event) => {
    try {
      const msg = JSON.parse(event.data);
      if (msg.type === 'telemetry') {
        updateGlobalStats(msg.stats);
        updateTorrents(msg.torrents);
      }
    } catch (e) {
      console.error('WebSocket parse error:', e);
    }
  };

  ws.onclose = () => {
    console.log('[evaTorrent] WebSocket disconnected, reconnecting...');
    reconnectTimer = setTimeout(connectWebSocket, 2000);
  };

  ws.onerror = (err) => {
    console.error('WebSocket error:', err);
    ws.close();
  };
}

// Global Stats
function updateGlobalStats(stats) {
  if (!stats) return;
  const dlStr = formatSpeed(stats.total_download_speed);
  const ulStr = formatSpeed(stats.total_upload_speed);
  const countStr = String(stats.active_torrents || 0);

  const dlEl = document.getElementById('global-dl-speed');
  const ulEl = document.getElementById('global-ul-speed');
  const actEl = document.getElementById('global-active-torrents');
  if (dlEl) dlEl.textContent = dlStr;
  if (ulEl) ulEl.textContent = ulStr;
  if (actEl) actEl.textContent = countStr;

  const mDlEl = document.getElementById('mobile-dl-speed');
  const mUlEl = document.getElementById('mobile-ul-speed');
  const mActEl = document.getElementById('mobile-active-torrents');
  if (mDlEl) mDlEl.textContent = dlStr;
  if (mUlEl) mUlEl.textContent = ulStr;
  if (mActEl) mActEl.textContent = countStr;
}

// Update Torrents & Render List
async function loadTorrents() {
  try {
    const res = await fetch('/api/torrents');
    if (res.ok) updateTorrents(await res.json());
  } catch (e) {
    console.error('Failed to load torrents:', e);
  }
}

function updateTorrents(newTorrents) {
  torrents = newTorrents;
  updateCounts();
  renderTorrentList();

  // If inspector is open on a torrent, refresh its values
  if (selectedTorrentHash) {
    const selected = torrents.find(t => t.info_hash === selectedTorrentHash);
    if (selected) {
      refreshInspectorData(selected);
    }
  }
}

function updateCounts() {
  document.getElementById('count-all').textContent = torrents.length;
  document.getElementById('count-dl').textContent = torrents.filter(t => t.status === 'downloading').length;
  document.getElementById('count-done').textContent = torrents.filter(t => t.status === 'completed').length;
  document.getElementById('count-paused').textContent = torrents.filter(t => t.status === 'paused').length;
  const queuedEl = document.getElementById('count-queued');
  if (queuedEl) queuedEl.textContent = torrents.filter(t => t.status === 'queued').length;
  const errEl = document.getElementById('count-err');
  if (errEl) errEl.textContent = torrents.filter(t => t.status === 'error').length;
}

function renderTorrentList() {
  const listEl = document.getElementById('torrent-list');
  const emptyEl = document.getElementById('empty-state');

  const filtered = torrents.filter(t => {
    const matchesFilter = (currentFilter === 'all') || (t.status === currentFilter);
    const matchesSearch = !searchQuery || t.name.toLowerCase().includes(searchQuery.toLowerCase()) || t.info_hash.toLowerCase().includes(searchQuery.toLowerCase());
    return matchesFilter && matchesSearch;
  });

  if (filtered.length === 0) {
    listEl.innerHTML = '';
    emptyEl.style.display = 'flex';
    return;
  }

  emptyEl.style.display = 'none';

  // Build card elements efficiently
  listEl.innerHTML = filtered.map(t => `
    <div class="torrent-card" onclick="openInspector('${t.info_hash}')">
      <div class="card-header">
        <div class="card-title-group">
          <span class="status-badge ${t.status}">${t.status}</span>
          ${t.status === 'queued' && t.queue_position ? `<span class="cat-tag" title="Waiting for a download slot">#${t.queue_position} in queue</span>` : ''}
          ${t.source === 'db' ? '<span class="cat-tag" title="Restored from database after restart — press Resume to reactivate">💾 saved</span>' : ''}
          <div class="card-title" title="${escapeHtml(t.name)}">${escapeHtml(t.name)}</div>
        </div>
        <div class="card-actions" onclick="event.stopPropagation()">
          <button class="card-btn" title="Set Speed Limit" onclick="promptSpeedLimit('${t.info_hash}')">
            <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><circle cx="12" cy="12" r="10"></circle><polyline points="12 6 12 12 16 14"></polyline></svg>
          </button>
          ${t.status === 'downloading'
            ? `<button class="card-btn" title="Pause" onclick="pauseTorrent('${t.info_hash}')">
                <svg width="14" height="14" viewBox="0 0 24 24" fill="currentColor"><rect x="6" y="4" width="4" height="16"></rect><rect x="14" y="4" width="4" height="16"></rect></svg>
               </button>`
            : `<button class="card-btn" title="Resume / Retry" onclick="resumeTorrent('${t.info_hash}')">
                <svg width="14" height="14" viewBox="0 0 24 24" fill="currentColor"><polygon points="5 3 19 12 5 21 5 3"></polygon></svg>
               </button>`
          }
          <button class="card-btn delete" title="Delete Torrent" onclick="deleteTorrent('${t.info_hash}')">
            <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><polyline points="3 6 5 6 21 6"></polyline><path d="M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6m3 0V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2"></path></svg>
          </button>
        </div>
      </div>

      <div class="progress-bar-container">
        <div class="progress-fill ${t.status === 'error' ? 'error' : ''}" style="width: ${t.progress}%"></div>
      </div>

      <div class="card-meta">
        <div class="meta-group">
          <div class="meta-item">Progress: <strong>${t.progress}%</strong></div>
          <div class="meta-item">Size: <strong>${formatBytes(t.downloaded)} / ${formatBytes(t.total_size)}</strong></div>
          <div class="meta-item">Peers: <strong>${t.peers_connected} / ${t.peers_total}</strong></div>
          ${t.download_limit ? `<div class="meta-item purple-text">Limit: <strong>${formatSpeed(t.download_limit)}</strong></div>` : ''}
        </div>
        <div class="meta-group">
          ${t.status === 'error' && t.error_message
            ? `<div class="meta-item" style="color: var(--accent-danger); font-weight: 600;">⚠️ ${t.error_message}</div>`
            : `
              <div class="meta-item">DL: <strong class="cyan-text">${formatSpeed(t.download_speed)}</strong></div>
              <div class="meta-item">UL: <strong class="purple-text">${formatSpeed(t.upload_speed)}</strong></div>
              <div class="meta-item">ETA: <strong>${formatDuration(t.eta)}</strong></div>
            `
          }
        </div>
      </div>
    </div>
  `).join('');
}

// Torrent Actions
async function pauseTorrent(hash) {
  try {
    const res = await fetch(`/api/torrents/${hash}/pause`, { method: 'POST' });
    if (res.ok) {
      showToast('Torrent paused', 'info');
    }
  } catch (e) {
    showToast('Failed to pause torrent', 'error');
  }
}

async function resumeTorrent(hash) {
  try {
    const res = await fetch(`/api/torrents/${hash}/resume`, { method: 'POST' });
    if (res.ok) {
      showToast('Torrent resumed', 'success');
    }
  } catch (e) {
    showToast('Failed to resume torrent', 'error');
  }
}

async function promptSpeedLimit(hash) {
  if (!hash) return;
  const current = torrents.find(t => t.info_hash === hash);
  const currentKb = current && current.download_limit ? Math.round(current.download_limit / 1024) : 0;
  const input = prompt(`Enter max download speed limit in KB/s (0 for unlimited):`, currentKb > 0 ? currentKb : '');
  if (input === null) return;

  const kb = parseInt(input.trim(), 10);
  const bytesLimit = (isNaN(kb) || kb <= 0) ? null : kb * 1024;

  try {
    const res = await fetch(`/api/torrents/${hash}/speed_limit`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ download_limit: bytesLimit }),
    });
    if (res.ok) {
      showToast(bytesLimit ? `Speed limit set to ${kb} KB/s` : 'Speed limit removed (Unlimited)', 'success');
    }
  } catch (e) {
    showToast('Failed to update speed limit', 'error');
  }
}

async function deleteTorrent(hash) {
  if (!confirm('Are you sure you want to remove this torrent?')) return;
  try {
    const res = await fetch(`/api/torrents/${hash}`, { method: 'DELETE' });
    if (res.ok) {
      showToast('Torrent removed', 'info');
      if (selectedTorrentHash === hash) {
        closeInspector();
      }
    } else {
      const data = await res.json().catch(() => ({}));
      showToast(data.detail || 'Failed to delete torrent', 'error');
    }
  } catch (e) {
    showToast('Failed to delete torrent', 'error');
  }
}

// Inspector Drawer
function openInspector(hash) {
  selectedTorrentHash = hash;
  const t = torrents.find(item => item.info_hash === hash);
  if (!t) return;

  document.getElementById('inspector-overlay').classList.remove('hidden');
  document.getElementById('inspector-drawer').classList.remove('hidden');
  inspectorFilesHash = null;
  inspectorFiles = [];
  pendingFileSel = null;
  loadInspectorFiles(hash);
  refreshInspectorData(t);
  switchInspectorTab(activeInspectorTab);
}

function closeInspector() {
  selectedTorrentHash = null;
  inspectorFiles = [];
  inspectorFilesHash = null;
  pendingFileSel = null;
  document.getElementById('inspector-overlay').classList.add('hidden');
  document.getElementById('inspector-drawer').classList.add('hidden');
}

// --- Per-file download selection ---

async function loadInspectorFiles(hash) {
  if (inspectorFilesHash === hash && inspectorFiles.length) {
    const t = torrents.find(item => item.info_hash === hash);
    if (t) renderInspectorFiles(t);
    return;
  }
  try {
    const res = await fetch(`/api/torrents/${hash}/files`);
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    const data = await res.json();
    inspectorFiles = data.files || [];
    inspectorFilesHash = hash;
    pendingFileSel = null;
  } catch (e) {
    inspectorFiles = [];
    inspectorFilesHash = hash;
  }
  const t = torrents.find(item => item.info_hash === hash);
  if (t && hash === selectedTorrentHash) renderInspectorFiles(t);
}

function filePendingPriority(f) {
  if (pendingFileSel && f.path in pendingFileSel) return pendingFileSel[f.path];
  return (f.priority !== undefined && f.priority !== null) ? f.priority : (f.selected === false ? 0 : 1);
}

function isFileChecked(f) {
  return filePendingPriority(f) > 0;
}

const FILE_PRIO_LABELS = { 0: 'Skip', 1: 'Normal', 2: 'High' };

function renderInspectorFiles(t) {
  const filesEl = document.getElementById('files-list');
  const barEl = document.getElementById('files-toolbar');
  if (!filesEl) return;
  // Never rebuild the list while the user is interacting with it: telemetry
  // re-renders every tick and would destroy an open priority dropdown,
  // silently swallowing the change. Just refresh the counts line instead.
  const active = document.activeElement;
  if (active && active.closest && active.closest('#tab-files')) {
    const list = (inspectorFilesHash === t.info_hash && inspectorFiles.length) ? inspectorFiles : (t.files || []);
    const cnt = document.getElementById('files-sel-count');
    if (cnt && list.length) cnt.textContent = `${list.filter(isFileChecked).length}/${list.length} selected`;
    return;
  }
  const list = (inspectorFilesHash === t.info_hash && inspectorFiles.length)
    ? inspectorFiles
    : (t.files || []);
  if (!list.length) {
    if (barEl) barEl.classList.add('hidden');
    filesEl.innerHTML = `<li>${escapeHtml(t.name)} (${formatBytes(t.total_size)})</li>`;
    return;
  }
  const checkedCount = list.filter(isFileChecked).length;
  if (barEl) {
    barEl.classList.remove('hidden');
    const dirty = pendingFileSel !== null;
    document.getElementById('files-sel-count').textContent = `${checkedCount}/${list.length} selected`;
    document.getElementById('files-apply-bar').classList.toggle('hidden', !dirty);
  }
  filesEl.innerHTML = list.map((f, i) => {
    const prio = filePendingPriority(f);
    const pct = (f.progress !== undefined && f.progress !== null) ? f.progress : null;
    return `
    <li class="file-row${prio > 0 ? '' : ' file-deselected'}">
      <select id="file-prio-${i}" class="prio-select prio-${prio}" onchange="setFilePriority(${i}, this.value)" title="Download priority: Skip / Normal / High">
        <option value="0"${prio === 0 ? ' selected' : ''}>Skip</option>
        <option value="1"${prio === 1 ? ' selected' : ''}>Normal</option>
        <option value="2"${prio === 2 ? ' selected' : ''}>High ⬆</option>
      </select>
      <div class="file-main">
        <label for="file-prio-${i}" class="file-path">${escapeHtml(f.path)}</label>
        ${pct !== null ? `<div class="file-progress-track"><div class="file-progress-fill" style="width:${Math.min(100, pct)}%"></div></div>` : ''}
      </div>
      <strong class="file-size">${pct !== null ? pct.toFixed(1) + '% • ' : ''}${formatBytes(f.length)}</strong>
    </li>`;
  }).join('');
}

function markFilesDirty() {
  const list = inspectorFiles.length ? inspectorFiles : [];
  const checkedCount = list.filter(isFileChecked).length;
  const cnt = document.getElementById('files-sel-count');
  if (cnt) cnt.textContent = `${checkedCount}/${list.length} selected`;
  const applyBar = document.getElementById('files-apply-bar');
  if (applyBar) applyBar.classList.remove('hidden');
}

function setFilePriority(i, value) {
  const f = inspectorFiles[i];
  if (!f) return;
  if (pendingFileSel === null) pendingFileSel = {};
  pendingFileSel[f.path] = parseInt(value, 10);
  const sel = document.getElementById(`file-prio-${i}`);
  if (sel) sel.className = `prio-select prio-${pendingFileSel[f.path]}`;
  const row = sel ? sel.closest('.file-row') : null;
  if (row) row.classList.toggle('file-deselected', pendingFileSel[f.path] === 0);
  markFilesDirty();
}

function toggleFileSelected(i) {
  // Legacy checkbox path (kept for compat): toggles between Skip and Normal.
  const f = inspectorFiles[i];
  if (!f) return;
  setFilePriority(i, isFileChecked(f) ? 0 : 1);
  const t = torrents.find(item => item.info_hash === selectedTorrentHash);
  if (t) renderInspectorFiles(t);
}

function setAllFilesChecked(checked) {
  if (!inspectorFiles.length) return;
  if (document.activeElement && document.activeElement.blur) document.activeElement.blur();
  if (pendingFileSel === null) pendingFileSel = {};
  inspectorFiles.forEach(f => { pendingFileSel[f.path] = checked ? 1 : 0; });
  const t = torrents.find(item => item.info_hash === selectedTorrentHash);
  if (t) renderInspectorFiles(t);
}

function setAllFilesHigh() {
  if (!inspectorFiles.length) return;
  if (document.activeElement && document.activeElement.blur) document.activeElement.blur();
  if (pendingFileSel === null) pendingFileSel = {};
  inspectorFiles.forEach(f => { pendingFileSel[f.path] = 2; });
  const t = torrents.find(item => item.info_hash === selectedTorrentHash);
  if (t) renderInspectorFiles(t);
}

async function applyFileSelection() {
  const hash = selectedTorrentHash;
  if (!hash || !inspectorFiles.length) return;
  const prioMap = {};
  inspectorFiles.forEach(f => { prioMap[f.path] = filePendingPriority(f); });
  const selected = Object.keys(prioMap).filter(p => prioMap[p] > 0);
  const highCount = Object.values(prioMap).filter(p => p === 2).length;
  if (!selected.length) {
    showToast('Keep at least one file selected', 'error');
    return;
  }
  logUIEvent('live', 'file_selection_apply', `${selected.length}/${inspectorFiles.length} files, ${highCount} high priority`);
  try {
    showToast('Applying file selection…', 'info');
    const res = await fetch(`/api/torrents/${hash}/files`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ priorities: prioMap }),
    });
    const data = await res.json().catch(() => ({}));
    if (res.ok && data.success) {
      pendingFileSel = null;
      if (document.activeElement && document.activeElement.blur) document.activeElement.blur();
      inspectorFiles.forEach(f => {
        f.priority = prioMap[f.path];
        f.selected = prioMap[f.path] > 0;
      });
      showToast(`Downloading ${data.selected_count}/${data.total_count} files (${data.high_priority_count || 0} high, ${data.skipped_pieces} pieces skipped)`, 'success');
      loadInspectorFiles(hash);
      loadTorrents();
    } else {
      showToast(data.detail || 'Failed to apply file selection', 'error');
    }
  } catch (err) {
    showToast('Failed to apply file selection: ' + err.message, 'error');
  }
}

function resetFileSelection() {
  pendingFileSel = null;
  if (document.activeElement && document.activeElement.blur) document.activeElement.blur();
  const t = torrents.find(item => item.info_hash === selectedTorrentHash);
  if (t) renderInspectorFiles(t);
}

function refreshInspectorData(t) {
  document.getElementById('insp-name').textContent = t.name;
  document.getElementById('insp-hash').textContent = t.info_hash;
  const badge = document.getElementById('insp-badge');
  badge.textContent = t.status.toUpperCase();
  badge.className = `inspector-badge status-badge ${t.status}`;

  document.getElementById('insp-size').textContent = formatBytes(t.total_size);
  const selBytes = (t.selected_bytes !== undefined && t.selected_bytes !== null) ? t.selected_bytes : t.total_size;
  const selEl = document.getElementById('insp-selected');
  if (selEl) {
    selEl.textContent = (selBytes < t.total_size)
      ? `${formatBytes(selBytes)} of ${formatBytes(t.total_size)}`
      : `${formatBytes(t.total_size)} (all files)`;
  }
  document.getElementById('insp-downloaded').textContent = `${formatBytes(t.downloaded)} (${t.progress}% of selected)`;
  document.getElementById('insp-dl-speed').textContent = formatSpeed(t.download_speed);
  document.getElementById('insp-ul-speed').textContent = formatSpeed(t.upload_speed);
  document.getElementById('insp-eta').textContent = formatDuration(t.eta);
  document.getElementById('insp-peers').textContent = `${t.peers_connected} connected (${t.peers_total} discovered in swarm)`;
  document.getElementById('insp-pieces').textContent = `${t.pieces_completed} / ${t.piece_count}`;
  document.getElementById('insp-piece-len').textContent = formatBytes(t.piece_length);

  const limitEl = document.getElementById('insp-speed-limit');
  if (limitEl) {
    limitEl.textContent = t.download_limit ? formatSpeed(t.download_limit) : 'Unlimited';
  }

  const errBox = document.getElementById('insp-error-box');
  const errMsg = document.getElementById('insp-error-msg');
  if (errBox && errMsg) {
    if (t.status === 'error' && t.error_message) {
      errMsg.textContent = t.error_message;
      errBox.classList.remove('hidden');
    } else {
      errBox.classList.add('hidden');
    }
  }

  // Trackers list
  const trackersEl = document.getElementById('insp-trackers');
  if (t.trackers && t.trackers.length > 0) {
    trackersEl.innerHTML = t.trackers.map(tr => `<li>${tr}</li>`).join('');
  } else {
    trackersEl.innerHTML = `<li>No trackers announced</li>`;
  }

  // Files list (per-file download selection; full list cached separately —
  // t.files may be truncated at 500 for telemetry, never Apply from it)
  renderInspectorFiles(t);

  if (activeInspectorTab === 'pieces') {
    fetchPiecesMap(t.info_hash);
  } else if (activeInspectorTab === 'peers') {
    fetchPeersList(t.info_hash);
  }
}

function switchInspectorTab(tabName) {
  activeInspectorTab = tabName;
  document.querySelectorAll('.tab-btn').forEach(btn => {
    btn.classList.toggle('active', btn.textContent.toLowerCase().includes(tabName.slice(0, 4)));
  });
  document.querySelectorAll('.tab-content').forEach(content => {
    content.classList.toggle('active', content.id === `tab-${tabName}`);
  });

  if (selectedTorrentHash) {
    if (tabName === 'pieces') fetchPiecesMap(selectedTorrentHash);
    if (tabName === 'peers') fetchPeersList(selectedTorrentHash);
    if (tabName === 'files') loadInspectorFiles(selectedTorrentHash);
  }
}

// Fetch Piece Map Grid
async function fetchPiecesMap(hash) {
  try {
    const res = await fetch(`/api/torrents/${hash}/pieces`);
    if (!res.ok) return;
    const data = await res.json();

    document.getElementById('piece-stat-count').textContent = `${data.completed_indices.length} / ${data.total_pieces}`;
    const gridEl = document.getElementById('piece-grid');

    const completedSet = new Set(data.completed_indices);
    const ongoingSet = new Set(data.ongoing_indices);

    let html = '';
    for (let i = 0; i < data.total_pieces; i++) {
      let state = 'missing';
      if (completedSet.has(i)) state = 'completed';
      else if (ongoingSet.has(i)) state = 'ongoing';
      html += `<div class="piece-cell ${state}" title="Piece #${i}: ${state}"></div>`;
    }
    gridEl.innerHTML = html;
  } catch (e) {
    console.error('Failed to load pieces map:', e);
  }
}

// Fetch Peers List
async function fetchPeersList(hash) {
  try {
    const res = await fetch(`/api/torrents/${hash}/peers`);
    if (!res.ok) return;
    const data = await res.json();
    const tbody = document.getElementById('peers-table-body');

    if (!data.peers || data.peers.length === 0) {
      tbody.innerHTML = `<tr><td colspan="5" class="muted">No peers connected</td></tr>`;
      return;
    }

    tbody.innerHTML = data.peers.map(p => `
      <tr>
        <td><strong>${p.ip}</strong>:${p.port}</td>
        <td>${p.connected ? '<span class="mint-text">Connected</span>' : 'Connecting'}</td>
        <td>${p.choked ? 'Choked' : '<span class="cyan-text">Unchoked</span>'}</td>
        <td>${formatSpeed(p.download_speed)}</td>
        <td>${formatBytes(p.bytes_downloaded)}</td>
      </tr>
    `).join('');
  } catch (e) {
    console.error('Failed to load peers:', e);
  }
}

// Add Modal Handling
function openAddModal() {
  document.getElementById('modal-add').classList.remove('hidden');
}

function closeAddModal() {
  document.getElementById('modal-add').classList.add('hidden');
  document.getElementById('magnet-input').value = '';
}

async function uploadFile(file) {
  const formData = new FormData();
  formData.append('file', file);
  logUIEvent('live', 'torrent_upload_submit', file ? file.name : '');

  try {
    const res = await fetch('/api/torrents/upload', {
      method: 'POST',
      body: formData,
    });
    const result = await res.json();
    if (res.ok) {
      showToast(`Added: ${result.name}`, 'success');
      closeAddModal();
    } else {
      showToast(result.detail || 'Upload failed', 'error');
    }
  } catch (e) {
    showToast('Failed to upload torrent', 'error');
  }
}

async function submitMagnet() {
  const input = document.getElementById('magnet-input');
  const uri = input.value.trim();
  if (!uri) return;
  logUIEvent('live', 'torrent_add_submit', uri.slice(0, 120));

  try {
    showToast('Adding torrent / URL to evaTorrent...', 'info');
    const res = await fetch('/api/torrents/add', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ magnet: uri }),
    });
    const result = await res.json();
    if (res.ok && result.success) {
      showToast(`Added: ${result.name || 'Torrent'}`, 'success');
      closeAddModal();
      loadTorrents();
      switchMainView('live');
    } else {
      showToast(result.detail || 'Failed to add torrent', 'error');
    }
  } catch (e) {
    showToast('Failed to add torrent: ' + e.message, 'error');
  }
}

// Event Listeners
document.addEventListener('DOMContentLoaded', () => {
  checkAuth();

  // Add Torrent Button
  document.getElementById('btn-add-torrent').addEventListener('click', openAddModal);

  // Filter Tabs
  document.querySelectorAll('.filter-tab').forEach(tab => {
    tab.addEventListener('click', () => {
      document.querySelectorAll('.filter-tab').forEach(t => t.classList.remove('active'));
      tab.classList.add('active');
      currentFilter = tab.dataset.filter;
      renderTorrentList();
    });
  });

  // Search input
  document.getElementById('search-input').addEventListener('input', (e) => {
    searchQuery = e.target.value;
    renderTorrentList();
  });

  // Dropzone setup
  const dropZone = document.getElementById('drop-zone');
  const fileInput = document.getElementById('file-input');

  dropZone.addEventListener('click', () => fileInput.click());
  fileInput.addEventListener('change', (e) => {
    if (e.target.files.length > 0) uploadFile(e.target.files[0]);
  });

  dropZone.addEventListener('dragover', (e) => {
    e.preventDefault();
    dropZone.classList.add('dragover');
  });

  dropZone.addEventListener('dragleave', () => dropZone.classList.remove('dragover'));

  dropZone.addEventListener('drop', (e) => {
    e.preventDefault();
    dropZone.classList.remove('dragover');
    if (e.dataTransfer.files.length > 0) {
      uploadFile(e.dataTransfer.files[0]);
    }
  });

  // Global window drag & drop for convenience
  window.addEventListener('dragover', (e) => e.preventDefault());
  window.addEventListener('drop', (e) => {
    e.preventDefault();
    if (e.dataTransfer.files.length > 0 && e.dataTransfer.files[0].name.endsWith('.torrent')) {
      uploadFile(e.dataTransfer.files[0]);
    }
  });

  // Initialize view routing based on URL path (/home, /search, /report)
  const initialView = getTabFromPath(window.location.pathname);
  switchMainView(initialView, false);
  const targetCanonical = TAB_ROUTES[initialView] || '/home';
  if (window.location.pathname !== targetCanonical) {
    window.history.replaceState({ view: initialView }, '', targetCanonical);
  }
});

// --- View Switching & URL Routing (/home, /search, /report) ---

const TAB_ROUTES = {
  live: '/home',
  search: '/search',
  discover: '/discover',
  subtitles: '/subtitle',
  analytics: '/report',
};

const TAB_TITLES = {
  live: 'evaTorrent ⚡ | Live Swarm',
  search: 'evaTorrent ⚡ | Torrent Search',
  discover: 'evaTorrent ⚡ | Discover',
  subtitles: 'evaTorrent ⚡ | Subtitles',
  analytics: 'evaTorrent ⚡ | Swarm Analytics & Report',
};

function getTabFromPath(pathname) {
  const p = (pathname || window.location.pathname).replace(/\/+$/, '') || '/';
  if (p === '/search') return 'search';
  if (p === '/discover') return 'discover';
  if (p === '/subtitle') return 'subtitles';
  if (p === '/report') return 'analytics';
  return 'live';
}

let currentMainView = 'live';

// Client-side breadcrumb beacon: reports tab switches and key clicks to the
// server so `docker logs` shows what the user was doing when issues occurred.
function logUIEvent(tab, action, detail) {
  try {
    console.info(`[UI] tab=${tab} action=${action || ''} detail=${detail || ''}`);
    fetch('/api/ui/event', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ tab: tab || currentMainView, action: action || '', detail: (detail || '').slice(0, 200) }),
    }).catch(() => {});
  } catch (_) {}
}

function switchMainView(view, updateHistory = true) {
  currentMainView = view;
  logUIEvent(view, 'tab_switch', '');

  // Desktop navigation tab buttons
  const btnLive = document.getElementById('nav-btn-live');
  const btnSearch = document.getElementById('nav-btn-search');
  const btnDiscover = document.getElementById('nav-btn-discover');
  const btnSubtitles = document.getElementById('nav-btn-subtitles');
  const btnAnalytics = document.getElementById('nav-btn-analytics');

  // Mobile bottom navigation tab buttons
  const mBtnLive = document.getElementById('mobile-nav-btn-live');
  const mBtnSearch = document.getElementById('mobile-nav-btn-search');
  const mBtnDiscover = document.getElementById('mobile-nav-btn-discover');
  const mBtnSubtitles = document.getElementById('mobile-nav-btn-subtitles');
  const mBtnAnalytics = document.getElementById('mobile-nav-btn-analytics');

  // View panes
  const paneLive = document.getElementById('view-pane-live');
  const paneSearch = document.getElementById('view-pane-search');
  const paneDiscover = document.getElementById('view-pane-discover');
  const paneSubtitles = document.getElementById('view-pane-subtitles');
  const paneAnalytics = document.getElementById('view-pane-analytics');

  if (btnLive) btnLive.classList.toggle('active', view === 'live');
  if (btnSearch) btnSearch.classList.toggle('active', view === 'search');
  if (btnDiscover) btnDiscover.classList.toggle('active', view === 'discover');
  if (btnSubtitles) btnSubtitles.classList.toggle('active', view === 'subtitles');
  if (btnAnalytics) btnAnalytics.classList.toggle('active', view === 'analytics');

  if (mBtnLive) mBtnLive.classList.toggle('active', view === 'live');
  if (mBtnSearch) mBtnSearch.classList.toggle('active', view === 'search');
  if (mBtnDiscover) mBtnDiscover.classList.toggle('active', view === 'discover');
  if (mBtnSubtitles) mBtnSubtitles.classList.toggle('active', view === 'subtitles');
  if (mBtnAnalytics) mBtnAnalytics.classList.toggle('active', view === 'analytics');

  if (paneLive) paneLive.classList.toggle('hidden', view !== 'live');
  if (paneSearch) paneSearch.classList.toggle('hidden', view !== 'search');
  if (paneDiscover) paneDiscover.classList.toggle('hidden', view !== 'discover');
  if (paneSubtitles) paneSubtitles.classList.toggle('hidden', view !== 'subtitles');
  if (paneAnalytics) paneAnalytics.classList.toggle('hidden', view !== 'analytics');

  const targetPath = TAB_ROUTES[view] || '/home';
  if (updateHistory && window.location.pathname !== targetPath) {
    window.history.pushState({ view }, '', targetPath);
  }

  if (TAB_TITLES[view]) {
    document.title = TAB_TITLES[view];
  }

  if (view === 'analytics') {
    loadAnalyticsData();
  } else if (view === 'search') {
    loadRecentSearches();
    setTimeout(() => document.getElementById('indexer-search-query')?.focus(), 50);
  } else if (view === 'subtitles') {
    loadSubtitleVideos();
  } else if (view === 'discover') {
    refreshDiscoverKeyHint();
    loadDiscoverRecent();
    updateSavedCount();
    setTimeout(() => document.getElementById('discover-search-query')?.focus(), 50);
  }
}

// Window popstate event for native browser Back/Forward buttons
window.addEventListener('popstate', (event) => {
  const view = (event.state && event.state.view) || getTabFromPath(window.location.pathname);
  switchMainView(view, false);
});

// --- Swarm Analytics Archive & Reporting ---

let analyticsRecords = [];
let analyticsFilterTimeout = null;

async function loadAnalyticsData() {
  const status = document.getElementById('analytics-status-filter')?.value || 'all';
  const search = document.getElementById('analytics-search-input')?.value.trim() || '';

  const tbody = document.getElementById('analytics-table-body');
  if (tbody) {
    tbody.innerHTML = `<tr><td colspan="8" class="text-center py-6" style="color: var(--text-muted);">Fetching analytics data from SQLite archive...</td></tr>`;
  }

  try {
    const params = new URLSearchParams();
    if (status) params.set('status', status);
    if (search) params.set('search', search);

    const res = await fetch(`/api/analysis/torrents?${params.toString()}`);
    if (!res.ok) {
      if (res.status === 401) {
        checkAuth();
        return;
      }
      throw new Error(`Failed to load: ${res.statusText}`);
    }

    const data = await res.json();
    analyticsRecords = data.torrents || [];
    renderAnalyticsSummary(data.summary || {});
    renderAnalyticsTable(analyticsRecords);
  } catch (err) {
    console.error('Error loading analytics:', err);
    if (tbody) {
      tbody.innerHTML = `<tr><td colspan="8" class="text-center py-6" style="color: var(--accent-red);">Failed to load analytics: ${err.message}</td></tr>`;
    }
  }
}

function renderAnalyticsSummary(summary) {
  const totalEl = document.getElementById('kpi-total-torrents');
  const rateEl = document.getElementById('kpi-success-rate');
  const completedEl = document.getElementById('kpi-completed-count');
  const dlEl = document.getElementById('kpi-total-downloaded');
  const sizeEl = document.getElementById('kpi-total-size');
  const ulEl = document.getElementById('kpi-total-uploaded');
  const avgEl = document.getElementById('kpi-avg-time');

  if (totalEl) totalEl.textContent = (summary.total_torrents || 0).toLocaleString();
  if (rateEl) rateEl.textContent = `${summary.success_rate || 0}%`;
  if (completedEl) completedEl.textContent = `${summary.completed_torrents || 0} completed successfully`;
  if (dlEl) dlEl.textContent = formatBytes(summary.total_downloaded_bytes || 0);
  if (sizeEl) sizeEl.textContent = `Total dataset size: ${formatBytes(summary.total_size || 0)}`;
  if (ulEl) ulEl.textContent = formatBytes(summary.total_uploaded_bytes || 0);

  const avgSec = summary.avg_completion_time_seconds || 0;
  let avgText = '--';
  if (avgSec > 0) {
    if (avgSec < 60) avgText = `${Math.round(avgSec)}s`;
    else if (avgSec < 3600) avgText = `${Math.round(avgSec / 60)}m`;
    else avgText = `${(avgSec / 3600).toFixed(1)}h`;
  }
  if (avgEl) avgEl.textContent = avgText;
}

function renderAnalyticsTable(records) {
  const tbody = document.getElementById('analytics-table-body');
  if (!tbody) return;

  if (!records || records.length === 0) {
    tbody.innerHTML = `
      <tr>
        <td colspan="8" class="text-center py-6" style="color: var(--text-muted);">
          No historical records found matching current criteria.
        </td>
      </tr>
    `;
    return;
  }

  tbody.innerHTML = records.map(r => {
    const statusClass = `badge-${r.status || 'unknown'}`;
    const addedStr = r.added_at ? new Date(r.added_at * 1000).toISOString().replace('T', ' ').slice(0, 19) : '--';
    let endStr = '--';
    if (r.completed_at) {
      endStr = `Done: ${new Date(r.completed_at * 1000).toISOString().replace('T', ' ').slice(0, 19)}`;
    } else if (r.removed_at) {
      endStr = `Removed: ${new Date(r.removed_at * 1000).toISOString().replace('T', ' ').slice(0, 19)}`;
    }

    const safeName = escapeHtml(r.name || 'Unnamed Torrent');
    const safeHash = escapeHtml(r.info_hash || '');
    const shortHash = safeHash.slice(0, 12) + '...';

    return `
      <tr>
        <td class="torrent-title-cell">
          <span class="torrent-title-name" title="${safeName}">${safeName}</span>
          <span class="torrent-hash-sub" title="${safeHash}">${shortHash}</span>
        </td>
        <td><strong>${formatBytes(r.total_size || 0)}</strong></td>
        <td>${formatBytes(r.downloaded_bytes || 0)}</td>
        <td>${formatBytes(r.uploaded_bytes || 0)}</td>
        <td><span class="badge-status ${statusClass}">${r.status}</span></td>
        <td><small style="font-family: var(--font-mono);">${addedStr}</small></td>
        <td><small style="font-family: var(--font-mono);">${endStr}</small></td>
        <td>
          <button class="btn btn-secondary btn-sm" onclick="viewTorrentEvents('${safeHash}', '${encodeURIComponent(safeName)}')">
            Lifecycle Log
          </button>
        </td>
      </tr>
    `;
  }).join('');
}

function handleAnalyticsFilter() {
  clearTimeout(analyticsFilterTimeout);
  analyticsFilterTimeout = setTimeout(() => {
    loadAnalyticsData();
  }, 250);
}

async function viewTorrentEvents(infoHash, encodedName) {
  const modal = document.getElementById('modal-events');
  const title = document.getElementById('events-modal-title');
  const subtitle = document.getElementById('events-modal-subtitle');
  const timeline = document.getElementById('events-timeline');

  const name = decodeURIComponent(encodedName);
  if (title) title.textContent = `Lifecycle Log: ${name}`;
  if (subtitle) subtitle.textContent = `Info Hash: ${infoHash}`;
  if (timeline) timeline.innerHTML = '<p class="text-center" style="color: var(--text-muted); padding: 20px;">Loading event history...</p>';
  modal.classList.remove('hidden');

  try {
    const res = await fetch(`/api/torrents/${infoHash}/events`);
    if (!res.ok) throw new Error('Failed to load events');
    const data = await res.json();
    const events = data.events || [];

    if (events.length === 0) {
      timeline.innerHTML = '<p class="text-center" style="color: var(--text-muted); padding: 20px;">No events recorded for this torrent.</p>';
      return;
    }

    timeline.innerHTML = events.map(ev => {
      const timeStr = new Date(ev.timestamp * 1000).toISOString().replace('T', ' ').slice(0, 19);
      let badgeStyle = 'background: rgba(6, 182, 212, 0.2); color: #06b6d4;';
      if (ev.event_type === 'COMPLETED') badgeStyle = 'background: rgba(16, 185, 129, 0.2); color: #10b981;';
      if (ev.event_type === 'ERROR') badgeStyle = 'background: rgba(239, 68, 68, 0.2); color: #ef4444;';
      if (ev.event_type === 'REMOVED') badgeStyle = 'background: rgba(100, 116, 139, 0.2); color: #94a3b8;';

      return `
        <div class="timeline-entry">
          <span class="timeline-type-pill" style="${badgeStyle}">${escapeHtml(ev.event_type)}</span>
          <div class="timeline-entry-content">
            <div class="timeline-entry-details">${escapeHtml(ev.details || '')}</div>
            <div class="timeline-entry-time">${timeStr} UTC</div>
          </div>
        </div>
      `;
    }).join('');
  } catch (err) {
    if (timeline) timeline.innerHTML = `<p class="text-center" style="color: var(--accent-red); padding: 20px;">Error: ${err.message}</p>`;
  }
}

function closeEventsModal() {
  document.getElementById('modal-events').classList.add('hidden');
}

// --- Torrent Search & Aggregator Engine ---

let currentSearchCategory = 'all';
let lastSearchQuery = '';

function selectSearchCategory(category) {
  currentSearchCategory = category;
  document.querySelectorAll('.cat-pill').forEach(pill => {
    pill.classList.toggle('active', pill.dataset.cat === category);
  });
  const query = document.getElementById('indexer-search-query')?.value.trim();
  if (query) {
    executeTorrentSearch();
  }
}

function triggerSearchFilterChange() {
  const query = document.getElementById('indexer-search-query')?.value.trim();
  if (query) {
    executeTorrentSearch();
  }
}

function handleSearchSubmit(event) {
  if (event) event.preventDefault();
  executeTorrentSearch();
}

let activeSearchController = null;
let searchTimerInterval = null;

function cancelActiveSearch() {
  if (activeSearchController) {
    activeSearchController.abort();
    activeSearchController = null;
  }
  if (searchTimerInterval) {
    clearInterval(searchTimerInterval);
    searchTimerInterval = null;
  }
  document.getElementById('search-progress-box')?.classList.add('hidden');
  showToast('Search canceled', 'info');
}

function applySuggestionSearch() {
  const suggested = document.getElementById('search-suggested-query')?.textContent;
  if (suggested) {
    const input = document.getElementById('indexer-search-query');
    if (input) input.value = suggested;
    executeTorrentSearch();
  }
}

async function loadRecentSearches() {
  try {
    const res = await fetch('/api/search/recent');
    if (!res.ok) return;
    const data = await res.json();
    const recent = data.recent_searches || [];
    renderRecentSearches(recent);
  } catch (e) {
    console.debug('Failed to load recent searches:', e);
  }
}

function renderRecentSearches(items) {
  const container = document.getElementById('search-recent-chips');
  const box = document.getElementById('search-recent-box');
  if (!container || !box) return;

  if (!items || items.length === 0) {
    box.classList.add('hidden');
    container.innerHTML = '';
    return;
  }

  box.classList.remove('hidden');
  container.innerHTML = items.map(item => {
    const safeQ = escapeHtml(item.query);
    const catLabel = item.category && item.category !== 'all' ? `<span class="recent-chip-cat">${escapeHtml(item.category)}</span>` : '';
    const ageLabel = item.cache_age_human ? `<span class="recent-chip-age">• ${escapeHtml(item.cache_age_human)}</span>` : '';
    const escapedQueryArg = escapeHtml(item.query.replace(/\\/g, '\\\\').replace(/'/g, "\\'"));
    const escapedCatArg = escapeHtml((item.category || 'all').replace(/'/g, "\\'"));

    return `
      <button type="button" class="recent-chip" onclick="applyRecentSearch('${escapedQueryArg}', '${escapedCatArg}')" title="Search for '${safeQ}' (${item.total_results || 0} cached results)">
        <span>${safeQ}</span>
        ${catLabel}
        ${ageLabel}
      </button>
    `;
  }).join('');
}

function applyRecentSearch(query, category) {
  const input = document.getElementById('indexer-search-query');
  if (input) input.value = query;
  if (category) {
    currentSearchCategory = category;
    document.querySelectorAll('.cat-pill').forEach(pill => {
      pill.classList.toggle('active', pill.dataset.cat === category);
    });
  }
  executeTorrentSearch(false);
}

async function executeTorrentSearch(forceRefresh = false) {
  const input = document.getElementById('indexer-search-query');
  const query = input?.value.trim() || '';
  if (!query) {
    showToast('Please enter a search query', 'info');
    input?.focus();
    return;
  }

  // Cancel any ongoing search before starting a new one
  if (activeSearchController) {
    activeSearchController.abort();
  }
  activeSearchController = new AbortController();

  lastSearchQuery = query;
  const activeOnly = document.getElementById('search-active-only')?.checked !== false;
  const hindiOnly = document.getElementById('search-hindi-only')?.checked === true;
  const englishOnly = document.getElementById('search-english-only')?.checked === true;
  const timeoutSec = parseFloat(document.getElementById('search-timeout-select')?.value || '30');
  logUIEvent('search', 'torrent_search_submit', `${query} [cat=${currentSearchCategory} hindi=${hindiOnly} eng=${englishOnly} timeout=${timeoutSec}s refresh=${forceRefresh}]`);

  const progressBox = document.getElementById('search-progress-box');
  const progressFill = document.getElementById('search-progress-fill');
  const percentLabel = document.getElementById('search-percent-label');
  const stageLabel = document.getElementById('search-stage-label');
  const timerLabel = document.getElementById('search-timer-label');
  const suggestionBox = document.getElementById('search-suggestion-box');
  const cacheBanner = document.getElementById('search-cache-banner');
  const cacheText = document.getElementById('search-cache-text');
  const emptyEl = document.getElementById('search-empty-state');
  const resultsContainer = document.getElementById('search-results-container');
  const statusBar = document.getElementById('search-status-bar');
  const statusText = document.getElementById('search-status-text');
  const fallbackBadge = document.getElementById('search-fallback-badge');
  const tbody = document.getElementById('search-results-body');

  // Reset UI states
  resultsContainer?.classList.add('hidden');
  emptyEl?.classList.add('hidden');
  statusBar?.classList.add('hidden');
  fallbackBadge?.classList.add('hidden');
  suggestionBox?.classList.add('hidden');
  cacheBanner?.classList.add('hidden');

  // Start animated progress and timer
  progressBox?.classList.remove('hidden');
  if (progressFill) progressFill.style.width = '10%';
  if (percentLabel) percentLabel.textContent = '10%';
  if (stageLabel) stageLabel.textContent = forceRefresh ? 'Refreshing indexer swarms (bypassing cache)...' : 'Connecting to indexer swarms...';

  const startTime = Date.now();
  if (searchTimerInterval) clearInterval(searchTimerInterval);

  searchTimerInterval = setInterval(() => {
    const elapsed = (Date.now() - startTime) / 1000;
    if (timerLabel) timerLabel.textContent = `${elapsed.toFixed(1)}s elapsed`;

    // Dynamic simulated percentage curve based on timeout
    const fraction = Math.min(0.92, elapsed / Math.max(3.0, timeoutSec * 0.4));
    const pct = Math.min(92, Math.floor(15 + fraction * 77));

    if (progressFill) progressFill.style.width = `${pct}%`;
    if (percentLabel) percentLabel.textContent = `${pct}%`;

    if (pct < 35 && stageLabel) {
      stageLabel.textContent = 'Connecting to indexer swarms...';
    } else if (pct < 65 && stageLabel) {
      stageLabel.textContent = 'Querying torrent indexers & metadata...';
    } else if (pct < 85 && stageLabel) {
      stageLabel.textContent = 'Filtering active seeders & health...';
    } else if (stageLabel) {
      stageLabel.textContent = 'Formatting & verifying torrent links...';
    }
  }, 100);

  try {
    const params = new URLSearchParams({
      q: query,
      category: currentSearchCategory,
      hide_dead: activeOnly ? 'true' : 'false',
      timeout: timeoutSec.toString(),
    });
    if (forceRefresh) {
      params.append('refresh', 'true');
    }
    if (hindiOnly) params.append('hindi', 'true');
    if (englishOnly) params.append('english', 'true');

    const res = await fetch(`/api/search?${params.toString()}`, {
      signal: activeSearchController.signal,
    });

    if (!res.ok) {
      if (res.status === 401) {
        checkAuth();
        return;
      }
      const err = await res.json().catch(() => ({}));
      throw new Error(err.detail || 'Search request failed');
    }

    const data = await res.json();
    const elapsedTotal = ((Date.now() - startTime) / 1000).toFixed(1);

    // Complete progress bar
    if (searchTimerInterval) clearInterval(searchTimerInterval);
    if (progressFill) progressFill.style.width = '100%';
    if (percentLabel) percentLabel.textContent = '100%';
    if (stageLabel) stageLabel.textContent = `Completed in ${elapsedTotal}s`;
    setTimeout(() => {
      progressBox?.classList.add('hidden');
    }, 400);

    const results = data.results || [];

    // Check if results are from cache and show banner
    if (data.is_cached && cacheBanner && cacheText) {
      let cachedDateStr = '';
      if (data.cached_at) {
        try {
          const d = new Date(data.cached_at);
          cachedDateStr = ` • ${d.toLocaleDateString()} ${d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })}`;
        } catch (_) {}
      }
      cacheText.textContent = `Results loaded from cache (${data.cache_age_human || 'saved'}${cachedDateStr})`;
      cacheBanner.classList.remove('hidden');
    } else {
      cacheBanner?.classList.add('hidden');
    }

    // Check if a spelling/keyword suggestion was used
    if (data.suggestion && data.suggestion.toLowerCase() !== query.toLowerCase()) {
      const suggestedEl = document.getElementById('search-suggested-query');
      const originalEl = document.getElementById('search-original-query');
      if (suggestedEl) suggestedEl.textContent = data.suggestion;
      if (originalEl) originalEl.textContent = query;
      suggestionBox?.classList.remove('hidden');
    }

    // Refresh recent searches list if results found
    if (data.total_found > 0) {
      loadRecentSearches();
    }

    if (results.length === 0) {
      resultsContainer?.classList.add('hidden');
      if (emptyEl) {
        emptyEl.innerHTML = `
          <div class="empty-icon">
            <svg viewBox="0 0 24 24" width="48" height="48" fill="none" stroke="currentColor" stroke-width="1.5">
              <circle cx="11" cy="11" r="8"/><line x1="21" y1="21" x2="16.65" y2="16.65"/>
            </svg>
          </div>
          <h3>No torrents found for "${escapeHtml(query)}"</h3>
          <p>Try just the title (e.g. <em>Mr Nobody</em> instead of a full sentence), switch the category to "All", or look the title up in
            <a href="#" class="highlight-cyan" onclick="event.preventDefault(); openDiscoverFor(${JSON.stringify(query).replace(/"/g, '&quot;')})">Discover</a> to get its exact name and year.</p>
        `;
        emptyEl.classList.remove('hidden');
      }
      if (statusText) {
        statusText.textContent = `Found 0 results in ${elapsedTotal}s`;
      }
      statusBar?.classList.remove('hidden');
      return;
    }

    // Results found: hide empty state and show results table
    emptyEl?.classList.add('hidden');

    if (statusText) {
      const sourceNote = data.is_cached ? ' [Cached]' : '';
      const audio = data.audio_filter || {};
      let langNote = '';
      if (audio.hindi && audio.english) langNote = ' • Hindi + English (dual-audio first)';
      else if (audio.hindi) langNote = ' • 🇮🇳 Hindi / Dual-Audio only';
      else if (audio.english) langNote = ' • 🇬🇧 English preferred';
      const interp = data.interpreted_as && data.interpreted_as.toLowerCase() !== query.trim().toLowerCase()
        ? ` • searched as "${data.interpreted_as}"` : '';
      statusText.textContent = `Found ${data.total_found} torrents (showing ${results.length}) in ${elapsedTotal}s${sourceNote}${interp}${langNote}`;
    }
    statusBar?.classList.remove('hidden');

    if (data.fallback_applied && fallbackBadge) {
      fallbackBadge.classList.remove('hidden');
    } else {
      fallbackBadge?.classList.add('hidden');
    }

    if (tbody) {
      tbody.innerHTML = results.map(item => {
        const seedersClass = item.seeders > 0 ? 'badge-seeders' : 'badge-seeders badge-zero-seeds';
        const dateStr = item.added_date ? ` • ${escapeHtml(item.added_date)}` : '';
        const encodedMagnet = encodeURIComponent(item.magnet_uri);
        const encodedTitle = encodeURIComponent(item.title);
        let sourceHost = '';
        try { sourceHost = item.source_url ? new URL(item.source_url).hostname.replace(/^www\./, '') : ''; } catch (_) { sourceHost = ''; }
        const sourceHtml = item.source_url
          ? `<div class="search-source-row"><span class="search-source-label">Source:</span> <a href="${escapeHtml(item.source_url)}" target="_blank" rel="noopener noreferrer" class="search-source-link" title="${escapeHtml(item.source_url)}">${escapeHtml(sourceHost || item.source_url)} ↗</a></div>`
          : '';

        // Health score badge
        const hs = item.health_score || 0;
        let healthColor, healthLabel;
        if (hs >= 0.7) { healthColor = '#4ade80'; healthLabel = 'Healthy'; }
        else if (hs >= 0.3) { healthColor = '#facc15'; healthLabel = 'Moderate'; }
        else { healthColor = '#f87171'; healthLabel = 'Low'; }
        const healthBadge = `<span title="Health: ${(hs * 100).toFixed(0)}% (${healthLabel})" style="display:inline-flex;align-items:center;gap:3px;font-size:0.7rem;color:${healthColor};margin-left:6px;"><span style="width:7px;height:7px;border-radius:50%;background:${healthColor};display:inline-block;"></span>${(hs * 100).toFixed(0)}%</span>`;

        return `
          <tr class="search-row">
            <td class="td-title">
              <div class="search-title-cell">
                <span class="search-title-text" title="${escapeHtml(item.title)}">${escapeHtml(item.title)}</span>
                <div class="search-meta-row">
                  <span class="cat-tag">${escapeHtml(item.category || 'General')}</span>
                  <span class="cat-tag" style="background:rgba(99,102,241,0.15);color:#818cf8;">${escapeHtml(item.provider || 'Indexer')}</span>${healthBadge}
                  <span style="color:var(--text-muted);font-size:0.75rem;">${dateStr}</span>
                </div>
                ${sourceHtml}
              </div>
            </td>
            <td class="td-size" data-label="Size"><strong>${escapeHtml(item.size_formatted)}</strong></td>
            <td class="td-seeds" data-label="Seeds">
              <span class="${seedersClass}">
                <svg viewBox="0 0 24 24" width="13" height="13" fill="none" stroke="currentColor" stroke-width="2.5"><polyline points="18 15 12 9 6 15"/></svg>
                ${item.seeders}
              </span>
            </td>
            <td class="td-peers" data-label="Peers">
              <span class="badge-leechers">
                <svg viewBox="0 0 24 24" width="13" height="13" fill="none" stroke="currentColor" stroke-width="2.5"><polyline points="6 9 12 15 18 9"/></svg>
                ${item.leechers}
              </span>
            </td>
            <td class="td-source"><span style="color: var(--text-muted); font-size: 0.8rem;">${escapeHtml(item.provider)}</span></td>
            <td class="td-actions" style="text-align: right;">
              <div class="search-actions-group">
                <button class="btn-download-action" onclick="downloadSearchResult('${encodedMagnet}', '${encodedTitle}')" title="Add to evaTorrent and start download">
                  <svg viewBox="0 0 24 24" width="13" height="13" fill="none" stroke="currentColor" stroke-width="2.5"><polygon points="13 2 3 14 12 14 11 22 21 10 12 10 13 2"/></svg>
                  Download
                </button>
                <button class="btn-action-outline" onclick="downloadTorrentFile('${item.info_hash}', '${encodedTitle}')" title="Download .torrent file to your device">
                  <svg viewBox="0 0 24 24" width="13" height="13" fill="none" stroke="currentColor" stroke-width="2"><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="7 10 12 15 17 10"/><line x1="12" y1="15" x2="12" y2="3"/></svg>
                  .torrent
                </button>
                <button class="btn-action-outline btn-copy-link" onclick="copyTorrentLink('${encodedMagnet}')" title="Copy Magnet link to clipboard">
                  <svg viewBox="0 0 24 24" width="13" height="13" fill="none" stroke="currentColor" stroke-width="2"><rect x="9" y="9" width="13" height="13" rx="2" ry="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/></svg>
                  Copy Link
                </button>
              </div>
            </td>
          </tr>
        `;
      }).join('');
    }

    resultsContainer?.classList.remove('hidden');
  } catch (err) {
    if (searchTimerInterval) clearInterval(searchTimerInterval);
    progressBox?.classList.add('hidden');

    if (err.name === 'AbortError') {
      return;
    }

    showToast(err.message || 'Error occurred while searching', 'error');
    resultsContainer?.classList.add('hidden');
    if (emptyEl) {
      emptyEl.innerHTML = `
        <div class="empty-icon" style="color: var(--accent-danger);">
          <svg viewBox="0 0 24 24" width="48" height="48" fill="none" stroke="currentColor" stroke-width="1.5">
            <circle cx="12" cy="12" r="10"/><line x1="12" y1="8" x2="12" y2="12"/><line x1="12" y1="16" x2="12.01" y2="16"/>
          </svg>
        </div>
        <h3>Search Error</h3>
        <p>${escapeHtml(err.message || 'Could not query torrent indexers.')}</p>
      `;
      emptyEl.classList.remove('hidden');
    }
  } finally {
    activeSearchController = null;
  }
}

async function downloadSearchResult(encodedMagnet, encodedTitle) {
  const magnet = decodeURIComponent(encodedMagnet);
  const title = decodeURIComponent(encodedTitle);
  logUIEvent('search', 'search_result_download_click', title);

  try {
    showToast(`Adding "${title}" to evaTorrent...`, 'info');
    const res = await fetch('/api/torrents/add', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ magnet: magnet }),
    });

    const result = await res.json();
    if (res.ok && result.success) {
      showToast(`Started download: ${result.name || title}`, 'success');
      // Switch immediately to Live Swarm view so user sees it in action
      switchMainView('live');
    } else {
      showToast(result.detail || 'Failed to add torrent', 'error');
    }
  } catch (err) {
    showToast('Network error adding torrent: ' + err.message, 'error');
  }
}

async function copyTorrentLink(encodedMagnet) {
  const magnet = decodeURIComponent(encodedMagnet);
  try {
    if (navigator.clipboard && navigator.clipboard.writeText) {
      await navigator.clipboard.writeText(magnet);
    } else {
      const ta = document.createElement('textarea');
      ta.value = magnet;
      document.body.appendChild(ta);
      ta.select();
      document.execCommand('copy');
      document.body.removeChild(ta);
    }
    showToast('Magnet link copied to clipboard!', 'success');
  } catch (err) {
    showToast('Failed to copy magnet link: ' + err.message, 'error');
  }
}

async function downloadTorrentFile(infoHash, encodedTitle) {
  const title = decodeURIComponent(encodedTitle);
  showToast(`Retrieving .torrent for "${title}"...`, 'info');
  try {
    const safeName = encodeURIComponent(title);
    const url = `/api/torrents/download_file?info_hash=${encodeURIComponent(infoHash)}&name=${safeName}`;
    const res = await fetch(url);
    if (res.ok) {
      const blob = await res.blob();
      const blobUrl = window.URL.createObjectURL(blob);
      const a = document.createElement('a');
      a.href = blobUrl;
      const cleanFilename = title.replace(/[/\\?%*:|"<>]+/g, '_').trim();
      a.download = cleanFilename.toLowerCase().endsWith('.torrent') ? cleanFilename : `${cleanFilename}.torrent`;
      document.body.appendChild(a);
      a.click();
      window.URL.revokeObjectURL(blobUrl);
      document.body.removeChild(a);
      showToast('Downloaded .torrent file', 'success');
    } else {
      const data = await res.json().catch(() => ({}));
      showToast(data.detail || 'Could not retrieve .torrent file from caches', 'error');
    }
  } catch (err) {
    showToast('Error retrieving .torrent file: ' + err.message, 'error');
  }
}

// --- Discover (Just Search) — media info: movies / TV / books / games ---

let currentDiscoverType = 'all';
let currentDiscoverSubView = 'search';
let lastDiscoverResults = [];
let lastDiscoverQuery = '';

function getDiscoverYear() {
  const raw = document.getElementById('discover-year')?.value.trim() || '';
  const y = parseInt(raw, 10);
  return (!isNaN(y) && y >= 1900 && y <= 2100) ? y : null;
}

function selectDiscoverType(dtype) {
  currentDiscoverType = dtype;
  document.querySelectorAll('[data-dtype]').forEach(pill => {
    pill.classList.toggle('active', pill.dataset.dtype === dtype);
  });
  const query = document.getElementById('discover-search-query')?.value.trim();
  if (query) executeDiscoverSearch();
}

function triggerDiscoverFilterChange() {
  const query = document.getElementById('discover-search-query')?.value.trim();
  if (query) executeDiscoverSearch();
}

function handleDiscoverSubmit(event) {
  if (event) event.preventDefault();
  switchDiscoverSubView('search');
  executeDiscoverSearch();
}

function switchDiscoverSubView(sub) {
  currentDiscoverSubView = sub;
  document.getElementById('discover-sub-search')?.classList.toggle('active', sub === 'search');
  document.getElementById('discover-sub-saved')?.classList.toggle('active', sub === 'saved');
  const showSearch = sub === 'search';
  ['discover-results-container', 'discover-empty-state', 'discover-status-bar', 'discover-cache-banner'].forEach(id => {
    document.getElementById(id)?.classList.toggle('hidden', !showSearch);
  });
  document.getElementById('discover-saved-container')?.classList.toggle('hidden', showSearch);
  document.getElementById('discover-saved-empty-state')?.classList.toggle('hidden', showSearch);
  if (sub === 'saved') loadSavedDiscover();
}

async function executeDiscoverSearch(forceRefresh = false) {
  const input = document.getElementById('discover-search-query');
  const query = input?.value.trim() || '';
  if (!query) {
    showToast('Type a movie, show, book or game name', 'info');
    input?.focus();
    return;
  }
  switchDiscoverSubView('search');
  lastDiscoverQuery = query;
  const year = getDiscoverYear();
  logUIEvent('discover', 'discover_search_submit', `${query} [type=${currentDiscoverType} year=${year || 'any'} refresh=${forceRefresh}]`);
  const statusBar = document.getElementById('discover-status-bar');
  const statusText = document.getElementById('discover-status-text');
  const emptyEl = document.getElementById('discover-empty-state');
  const container = document.getElementById('discover-results-container');
  const cacheBanner = document.getElementById('discover-cache-banner');
  const cacheText = document.getElementById('discover-cache-text');
  const btn = document.getElementById('btn-discover-exec');

  if (btn) { btn.disabled = true; btn.textContent = 'Searching...'; }
  if (statusBar) statusBar.classList.add('hidden');
  if (cacheBanner) cacheBanner.classList.add('hidden');
  if (container) { container.classList.add('hidden'); container.innerHTML = ''; }
  if (emptyEl) {
    emptyEl.classList.remove('hidden');
    emptyEl.innerHTML = '<div class="spinner-sm" style="margin:0 auto;"></div><h3>Looking up...</h3><p>Querying TMDB, YTS, TVMaze, Steam, OpenLibrary & Wikipedia.</p>';
  }

  try {
    const params = new URLSearchParams({ q: query, type: currentDiscoverType, limit: '8' });
    if (year) params.append('year', String(year));
    if (forceRefresh) params.append('refresh', 'true');
    const res = await fetch(`/api/discover?${params.toString()}`);
    if (!res.ok) {
      if (res.status === 401) { checkAuth(); return; }
      const err = await res.json().catch(() => ({}));
      throw new Error(err.detail || 'Discover lookup failed');
    }
    const data = await res.json();
    if (data.is_cached && cacheBanner && cacheText) {
      cacheText.textContent = `Results loaded from cache (${data.cache_age_human || 'saved'})`;
      cacheBanner.classList.remove('hidden');
    }
    renderDiscoverResults(data);
    loadDiscoverRecent();
  } catch (err) {
    if (emptyEl) emptyEl.innerHTML = `<h3>Discover failed</h3><p>${escapeHtml(err.message || 'Could not fetch metadata.')}</p>`;
    showToast(err.message || 'Discover failed', 'error');
  } finally {
    if (btn) { btn.disabled = false; btn.textContent = 'Discover'; }
  }
}

async function loadDiscoverRecent() {
  try {
    const res = await fetch('/api/discover/recent');
    if (!res.ok) return;
    const data = await res.json();
    renderDiscoverRecent(data.recent_searches || []);
  } catch (_) { /* non-fatal */ }
}

function renderDiscoverRecent(items) {
  const box = document.getElementById('discover-recent-box');
  const chips = document.getElementById('discover-recent-chips');
  if (!box || !chips) return;
  if (!items.length) { box.classList.add('hidden'); chips.innerHTML = ''; return; }
  box.classList.remove('hidden');
  chips.innerHTML = items.map((item, i) => {
    const q = escapeHtml(item.query || '');
    const typeLabel = item.type && item.type !== 'all' ? ` <span class="recent-chip-cat">${escapeHtml(item.type)}</span>` : '';
    const yearLabel = item.year ? ` <span class="recent-chip-cat">${escapeHtml(String(item.year))}</span>` : '';
    const age = item.cache_age_human ? ` <span class="recent-chip-age">• ${escapeHtml(item.cache_age_human)}</span>` : '';
    return `<button type="button" class="recent-chip" data-recent-idx="${i}" title="Discover '${q}'">${q}${typeLabel}${yearLabel}${age}</button>`;
  }).join('');
  chips.querySelectorAll('[data-recent-idx]').forEach(btn => {
    btn.addEventListener('click', () => {
      const item = items[parseInt(btn.dataset.recentIdx, 10)];
      if (!item) return;
      const input = document.getElementById('discover-search-query');
      if (input) input.value = item.query || '';
      if (item.type) selectDiscoverTypeSilent(item.type);
      const yearInput = document.getElementById('discover-year');
      if (yearInput) yearInput.value = item.year || '';
      executeDiscoverSearch(false);
    });
  });
}

function selectDiscoverTypeSilent(dtype) {
  currentDiscoverType = dtype;
  document.querySelectorAll('[data-dtype]').forEach(pill => {
    pill.classList.toggle('active', pill.dataset.dtype === dtype);
  });
}

function discoverField(label, value) {
  if (value === null || value === undefined || value === '') return '';
  return `<div class="discover-field"><span class="discover-label">${label}</span><span class="discover-value">${value}</span></div>`;
}

function applyDiscoverKeyHint(keys) {
  const keyHint = document.getElementById('discover-key-hint');
  if (!keyHint) return;
  const missing = [];
  if (!keys.tmdb) missing.push('<code>TMDB_API_KEY</code>');
  if (!keys.omdb) missing.push('<code>OMDB_API_KEY</code>');
  if (missing.length === 0) {
    keyHint.classList.add('hidden');
  } else {
    keyHint.classList.remove('hidden');
    keyHint.innerHTML = `No API key needed. Set ${missing.join(' / ')} on the server for accurate budget, box-office & India OTT providers.`;
  }
}

async function refreshDiscoverKeyHint() {
  try {
    const res = await fetch('/api/discover/keys');
    if (!res.ok) return;
    const data = await res.json();
    applyDiscoverKeyHint(data.keys_configured || {});
  } catch (_) {
    // Leave the static hint visible when the check itself fails.
  }
}

function renderDiscoverCard(item, idx, saved) {
  const title = escapeHtml(item.title || 'Untitled');
  const typeTag = escapeHtml((item.type || 'info').toUpperCase());
  const yearEnd = item.year_end ? `–${escapeHtml(String(item.year_end))}` : '';
  const year = item.year ? escapeHtml(String(item.year)) + yearEnd : '—';
  const rel = item.release_date ? escapeHtml(String(item.release_date)) : year;
  const runtime = item.runtime ? escapeHtml(String(item.runtime)) : '—';
  const genres = (item.genres || []).map(g => `<span class="cat-tag">${escapeHtml(g)}</span>`).join(' ');
  const langs = (item.languages || []).length ? escapeHtml(item.languages.join(', ')) : '—';
  const overview = item.overview ? escapeHtml(String(item.overview).slice(0, 600)) : '<em>No summary available.</em>';
  const poster = item.poster_url ? `<img src="${escapeHtml(item.poster_url)}" alt="poster" class="discover-poster" loading="lazy" onerror="this.style.display='none'"/>` : '<div class="discover-poster discover-poster-fallback">🎬</div>';
  const imdb = item.imdb_rating !== null && item.imdb_rating !== undefined
    ? `⭐ ${escapeHtml(String(item.imdb_rating))}`
    : (item.tmdb_rating ? `⭐ ${escapeHtml(Number(item.tmdb_rating).toFixed(1))} (TMDB)` : (item.metascore ? `Ⓜ️ ${escapeHtml(String(item.metascore))}` : '—'));
  const rt = item.rotten_tomatoes ? escapeHtml(String(item.rotten_tomatoes)) : '—';
  const imdbLink = item.imdb_url ? `<a href="${escapeHtml(item.imdb_url)}" target="_blank" rel="noopener">IMDb ↗</a>` : '';
  const rtLink = item.rottentomatoes_url || item.rotten_tomatoes_url ? `<a href="${escapeHtml(item.rottentomatoes_url || item.rotten_tomatoes_url)}" target="_blank" rel="noopener">Rotten Tomatoes ↗</a>` : '';
  const wikiLink = item.wiki_url ? `<a href="${escapeHtml(item.wiki_url)}" target="_blank" rel="noopener">Wikipedia ↗</a>` : '';
  const steamLink = item.steam_appid ? `<a href="https://store.steampowered.com/app/${escapeHtml(String(item.steam_appid))}/" target="_blank" rel="noopener">Steam ↗</a>` : '';
  const budget = item.budget_formatted || (item.budget ? '$' + Number(item.budget).toLocaleString() : '—');
  const box = item.box_office_formatted || (item.revenue_box_office ? escapeHtml(String(item.revenue_box_office)) : '—');
  const price = item.price ? discoverField('Price (IN)', escapeHtml(String(item.price))) : '';
  const ottList = (item.ott_india || []).length
    ? (item.ott_india || []).map(o => `<span class="cat-tag">${escapeHtml(o)}</span>`).join(' ')
    : (item.type === 'game' || item.type === 'book' ? '<em>Not on OTT — check stores/libraries.</em>' : '<em>Not confirmed — check JustWatch 🇮🇳</em>');
  const jwLink = item.justwatch_in_url ? `<a href="${escapeHtml(item.justwatch_in_url)}" target="_blank" rel="noopener">JustWatch India ↗</a>` : '';
  const trailerUrl = item.youtube_trailer_url ? escapeHtml(item.youtube_trailer_url) : '';
  const trailerEmbed = item.youtube_trailer_embed ? escapeHtml(item.youtube_trailer_embed) : '';
  const trailerBlock = trailerEmbed
    ? `<div class="discover-trailer"><iframe src="${trailerEmbed}" title="Trailer" loading="lazy" allow="accelerometer; autoplay; clipboard-write; encrypted-media; gyroscope; picture-in-picture" allowfullscreen></iframe><div><a href="${trailerUrl}" target="_blank" rel="noopener">▶ Watch on YouTube ↗</a></div></div>`
    : '';

  let actionRow;
  if (saved) {
    const remarks = escapeHtml(saved.remarks || '');
    actionRow = `
      <div class="discover-remarks">
        <span class="discover-label">My remarks (editable):</span>
        <textarea id="remarks-${saved.id}" class="remarks-input" rows="2" placeholder="Add your notes...">${remarks}</textarea>
        <div class="discover-actions">
          <button class="btn-download-action" onclick="saveSavedRemarks(${saved.id})">✏️ Save remarks</button>
          <button class="btn-action-outline" onclick="discoverSavedToTorrentSearch(${saved.id})">🔍 Find torrents</button>
          <button class="btn-action-outline" onclick="removeSavedDiscover(${saved.id})">🗑 Remove</button>
        </div>
      </div>`;
  } else {
    actionRow = `
      <div class="discover-actions">
        <button class="btn-download-action" onclick="discoverToTorrentSearch(${idx})" title="Search torrents for this title">🔍 Find torrents</button>
        <button class="btn-action-outline" onclick="saveDiscoverResult(${idx})" title="Save to your Discover library">💾 Save</button>
      </div>`;
  }

  return `
  <article class="discover-card">
    <div class="discover-card-main">
      ${poster}
      <div class="discover-info">
        <div class="discover-title-row"><h3>${title}</h3><span class="cat-tag">${typeTag}</span></div>
        <div class="discover-meta">${genres}</div>
        <p class="discover-overview">${overview}</p>
        <div class="discover-fields">
          ${discoverField('Released', rel)}
          ${discoverField('Runtime', runtime)}
          ${discoverField('Languages', langs)}
          ${discoverField('IMDb', imdb)}
          ${discoverField('Rotten Tomatoes', rt)}
          ${discoverField('Budget', escapeHtml(String(budget)))}
          ${discoverField('Box office', escapeHtml(String(box)))}
          ${price}
        </div>
        <div class="discover-links">${[imdbLink, rtLink, wikiLink, steamLink, jwLink].filter(Boolean).join(' • ')}</div>
        <div class="discover-ott"><span class="discover-label">India OTT:</span> ${ottList}</div>
        ${actionRow}
      </div>
    </div>
    ${trailerBlock}
  </article>`;
}

function renderDiscoverResults(data) {
  const statusBar = document.getElementById('discover-status-bar');
  const statusText = document.getElementById('discover-status-text');
  const emptyEl = document.getElementById('discover-empty-state');
  const container = document.getElementById('discover-results-container');
  const results = data.results || [];
  lastDiscoverResults = results;

  // Key hint: hide when both enrichment keys are live server-side.
  applyDiscoverKeyHint(data.keys_configured || {});

  const yearNote = data.year ? ` • year ${escapeHtml(String(data.year))}` : '';
  const cacheNote = data.is_cached ? ' [Cached]' : '';
  const interpNote = data.interpreted_as && data.interpreted_as.toLowerCase() !== String(data.query || '').toLowerCase()
    ? ` • searched as "${data.interpreted_as}"` : '';
  if (statusText) statusText.textContent = `Found ${data.total_found || 0} result(s) for "${data.query}"${yearNote}${interpNote} in ${data.elapsed_seconds || '?'}s${cacheNote}`;
  if (statusBar) statusBar.classList.remove('hidden');

  if (!results.length) {
    if (container) container.classList.add('hidden');
    if (emptyEl) {
      emptyEl.classList.remove('hidden');
      emptyEl.innerHTML = `<h3>No info found for "${escapeHtml(data.query)}"</h3><p>Try a different spelling${data.year ? ' or clear the year filter' : ''}, or pick a media type.</p>`;
    }
    return;
  }
  if (emptyEl) { emptyEl.innerHTML = ''; emptyEl.classList.add('hidden'); }

  if (container) {
    container.innerHTML = results.map((item, i) => renderDiscoverCard(item, i, null)).join('');
    container.classList.remove('hidden');
  }
}

function discoverToTorrentSearch(idx) {
  const item = lastDiscoverResults[idx];
  if (!item) return;
  const input = document.getElementById('indexer-search-query');
  // Movies are released once, so the year pins the right film ("Hostel 2005"
  // vs "Hostel Part II"); TV releases are tagged by season instead.
  const withYear = item.type === 'movie' && item.year ? `${item.title} ${item.year}` : (item.title || '');
  if (input) input.value = withYear;
  switchMainView('search');
  executeTorrentSearch(false);
  showToast(`Searching torrents for "${withYear}"`, 'info');
}

function openDiscoverFor(query) {
  const input = document.getElementById('discover-search-query');
  if (input) input.value = query || '';
  switchMainView('discover');
  executeDiscoverSearch(false);
}

async function saveDiscoverResult(idx) {
  const item = lastDiscoverResults[idx];
  if (!item) return;
  logUIEvent('discover', 'discover_save_click', item.title || '');
  try {
    const res = await fetch('/api/discover/saved', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ item }),
    });
    const data = await res.json().catch(() => ({}));
    if (res.ok) {
      showToast(`Saved "${item.title}" to your library`, 'success');
      updateSavedCount();
    } else {
      showToast(data.detail || 'Failed to save', 'error');
    }
  } catch (err) {
    showToast('Failed to save: ' + err.message, 'error');
  }
}

// --- Discover Saved Library ---

let savedDiscoverItems = [];

async function loadSavedDiscover() {
  const container = document.getElementById('discover-saved-container');
  const emptyEl = document.getElementById('discover-saved-empty-state');
  try {
    const res = await fetch('/api/discover/saved');
    if (!res.ok) throw new Error('Failed to load library');
    const data = await res.json();
    savedDiscoverItems = data.saved || [];
    updateSavedCount(savedDiscoverItems.length);
    if (!savedDiscoverItems.length) {
      if (container) { container.classList.add('hidden'); container.innerHTML = ''; }
      if (emptyEl) emptyEl.classList.remove('hidden');
      return;
    }
    if (emptyEl) emptyEl.classList.add('hidden');
    if (container) {
      container.innerHTML = savedDiscoverItems.map(saved => {
        let item = {};
        try { item = JSON.parse(saved.item_json || '{}'); } catch (_) { item = { title: saved.title, type: saved.media_type }; }
        return renderDiscoverCard(item, -1, saved);
      }).join('');
      container.classList.remove('hidden');
    }
  } catch (err) {
    showToast(err.message || 'Failed to load library', 'error');
  }
}

async function updateSavedCount(n) {
  try {
    if (n === undefined) {
      const res = await fetch('/api/discover/saved');
      if (res.ok) n = (await res.json()).saved?.length || 0;
    }
    const el = document.getElementById('discover-saved-count');
    if (el && n !== undefined) el.textContent = n;
  } catch (_) { /* non-fatal */ }
}

async function saveSavedRemarks(savedId) {
  const ta = document.getElementById(`remarks-${savedId}`);
  const remarks = ta ? ta.value : '';
  try {
    const res = await fetch(`/api/discover/saved/${savedId}`, {
      method: 'PUT',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ remarks }),
    });
    if (res.ok) showToast('Remarks saved', 'success');
    else showToast('Failed to save remarks', 'error');
  } catch (err) {
    showToast('Failed to save remarks: ' + err.message, 'error');
  }
}

async function removeSavedDiscover(savedId) {
  if (!confirm('Remove this title from your library?')) return;
  try {
    const res = await fetch(`/api/discover/saved/${savedId}`, { method: 'DELETE' });
    if (res.ok) {
      showToast('Removed from library', 'info');
      loadSavedDiscover();
    } else {
      showToast('Failed to remove', 'error');
    }
  } catch (err) {
    showToast('Failed to remove: ' + err.message, 'error');
  }
}

function discoverSavedToTorrentSearch(savedId) {
  const saved = savedDiscoverItems.find(s => s.id === savedId);
  if (!saved) return;
  const input = document.getElementById('indexer-search-query');
  if (input) input.value = saved.title || '';
  switchMainView('search');
  executeTorrentSearch(false);
}

// --- Global speed profiles ---

let speedProfilesCache = [];

async function loadSpeedProfiles() {
  const sel = document.getElementById('speed-profile-select');
  if (!sel) return;
  try {
    const res = await fetch('/api/speed');
    if (!res.ok) return;
    const data = await res.json();
    speedProfilesCache = data.profiles || [];
    const current = data.manual_override || 'auto';
    sel.innerHTML = `<option value="auto">🚀 Speed: Auto${data.active_profile ? ` (${escapeHtml(data.active_profile)})` : ''}</option>` +
      speedProfilesCache.map(p => {
        const cap = (p.limit && p.limit > 0) ? ` (${formatBytes(p.limit)}/s)` : ' (unlimited)';
        return `<option value="${escapeHtml(p.name)}">${escapeHtml(p.name)}${cap}</option>`;
      }).join('');
    sel.value = speedProfilesCache.some(p => p.name === current) ? current : 'auto';
    sel.title = `Global download cap: ${data.global_limit ? formatBytes(data.global_limit) + '/s' : 'unlimited'} • server time ${data.server_time || ''}`;
  } catch (_) {}
}

async function applySpeedOverride() {
  const sel = document.getElementById('speed-profile-select');
  if (!sel) return;
  const profile = sel.value === 'auto' ? null : sel.value;
  logUIEvent('live', 'speed_override', profile || 'auto');
  try {
    const res = await fetch('/api/speed/override', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ profile }),
    });
    const data = await res.json().catch(() => ({}));
    if (res.ok) {
      showToast(profile ? `Speed profile: ${profile}` : 'Speed: auto (schedule)', 'success');
      loadSpeedProfiles();
    } else {
      showToast(data.detail || 'Failed to set speed profile', 'error');
    }
  } catch (err) {
    showToast('Failed to set speed profile: ' + err.message, 'error');
  }
}

// --- Subtitles (English subs for Downloads) ---

let subtitleVideos = [];
let subtitleResults = [];

async function loadSubtitleVideos() {
  const sel = document.getElementById('subtitle-video-select');
  const meta = document.getElementById('subtitle-video-meta');
  const missingOnly = document.getElementById('subtitle-missing-only')?.checked;
  try {
    const res = await fetch('/api/subtitles/videos' + (missingOnly ? '?missing=true' : ''));
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    const data = await res.json();
    // A video that has just got its subtitle stays selected, so that another one can be tried.
    const current = subtitleVideos.find(v => sel && v.path === sel.value);
    subtitleVideos = data.videos || [];
    if (current && !subtitleVideos.some(v => v.path === current.path)) {
      subtitleVideos.unshift({ ...current, has_subtitle: true });
    }
    if (sel) {
      const folders = [...new Set(subtitleVideos.map(v => v.path.split('/')[0]))].sort();
      sel.innerHTML = '<option value="">Select a movie / episode…</option>' + folders.map(folder => {
        const options = subtitleVideos.filter(v => v.path.startsWith(folder + '/')).map(v => {
          const tag = v.has_subtitle ? ' ✅' : '';
          return `<option value="${escapeHtml(v.path)}">${escapeHtml(v.name)}${tag} (${formatBytes(v.size)})</option>`;
        });
        return `<optgroup label="${escapeHtml(folder)}">${options.join('')}</optgroup>`;
      }).join('');
      if (current) sel.value = current.path;
    }
    if (meta) {
      meta.textContent = !data.total ? 'No video files found yet.'
        : `${data.missing} of ${data.total} videos have no English subtitle file.` +
          (missingOnly ? ' Untick "Only without subtitles" to see all.' : ' ✅ = has one.');
    }
  } catch (err) {
    if (meta) meta.textContent = 'Failed to list videos: ' + err.message;
  }
}

function handleSubtitleVideoChange() {
  const sel = document.getElementById('subtitle-video-select');
  const meta = document.getElementById('subtitle-video-meta');
  const v = subtitleVideos.find(x => x.path === (sel ? sel.value : ''));
  if (meta) {
    meta.textContent = v
      ? `${v.path} • ${formatBytes(v.size)}${v.has_subtitle ? ' • ✅ subtitle present' : ''}`
      : 'No video selected.';
  }
}

async function executeSubtitleSearch() {
  const sel = document.getElementById('subtitle-video-select');
  const override = document.getElementById('subtitle-query-override');
  const video = sel ? sel.value : '';
  const q = override ? override.value.trim() : '';
  const statusBar = document.getElementById('subtitle-status-bar');
  const statusText = document.getElementById('subtitle-status-text');
  const emptyState = document.getElementById('subtitle-empty-state');
  const container = document.getElementById('subtitle-results-container');
  const tbody = document.getElementById('subtitle-results-body');
  const btn = document.getElementById('btn-subtitle-search');
  if (!video && !q) {
    showToast('Select a video or enter a title override', 'error');
    return;
  }
  logUIEvent('subtitles', 'subtitle_search_submit', `video=${video} override=${q}`);
  if (btn) { btn.disabled = true; btn.textContent = 'Searching…'; }
  if (statusBar) statusBar.classList.add('hidden');
  try {
    const params = new URLSearchParams();
    if (video) params.set('video', video);
    if (q) params.set('q', q);
    const res = await fetch(`/api/subtitles/search?${params.toString()}`);
    const data = await res.json();
    if (!res.ok) throw new Error(data.detail || `HTTP ${res.status}`);
    subtitleResults = data.results || [];
    const derived = data.meta && (data.meta.derived_title || data.query);
    if (statusText) statusText.textContent = `Found ${subtitleResults.length} English subtitle(s) for "${data.query}"`;
    if (statusBar) statusBar.classList.remove('hidden');
    if (emptyState) emptyState.classList.add('hidden');
    if (container) container.classList.remove('hidden');
    if (tbody) {
      tbody.innerHTML = subtitleResults.length ? subtitleResults.map((r, i) => `
        <tr>
          <td><strong>${escapeHtml(r.title)}</strong><br/><span class="muted">${escapeHtml(r.release || '')}</span></td>
          <td><span class="badge-source">${escapeHtml(r.provider)}</span></td>
          <td>${r.rating ? escapeHtml(String(r.rating)) : '–'}</td>
          <td>${r.downloads ? escapeHtml(String(r.downloads)) : '–'}</td>
          <td style="text-align:right"><button class="btn btn-primary btn-sm" onclick="downloadSubtitleResult(${i})">Download .srt</button></td>
        </tr>`).join('')
        : '<tr><td colspan="5" class="muted">No English subtitles found. Try the title override (e.g. without year/tags).</td></tr>';
    }
    if (!subtitleResults.length && derived) showToast(`No subs for "${derived}"`, 'info');
  } catch (err) {
    showToast('Subtitle search failed: ' + err.message, 'error');
  } finally {
    if (btn) { btn.disabled = false; btn.textContent = 'Search English subs'; }
  }
}

async function downloadSubtitleResult(i) {
  const r = subtitleResults[i];
  const sel = document.getElementById('subtitle-video-select');
  const video = sel ? sel.value : '';
  if (!r || !video) {
    showToast('Select a video first', 'error');
    return;
  }
  logUIEvent('subtitles', 'subtitle_download_click', `${r.provider}: ${r.title} -> ${video}`);
  try {
    showToast('Downloading subtitle (zip extracted server-side)…', 'info');
    const res = await fetch('/api/subtitles/download', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ video, download_url: r.download_url, provider: r.provider, detail_url: r.detail_url || '' }),
    });
    const data = await res.json();
    if (res.ok && data.success) {
      showToast(`Saved ${data.saved_as} (${formatBytes(data.size_bytes)})`, 'success');
      loadSubtitleVideos();
    } else {
      showToast(data.detail || 'Subtitle download failed', 'error');
    }
  } catch (err) {
    showToast('Subtitle download failed: ' + err.message, 'error');
  }
}


// ---------------------------------------------------------------------------
// API tokens for AI agents
// ---------------------------------------------------------------------------

let lastCreatedToken = '';

function openTokensModal() {
  document.getElementById('modal-tokens')?.classList.remove('hidden');
  document.getElementById('token-reveal')?.classList.add('hidden');
  lastCreatedToken = '';
  loadApiTokens();
  setTimeout(() => document.getElementById('token-name-input')?.focus(), 50);
}

function closeTokensModal() {
  document.getElementById('modal-tokens')?.classList.add('hidden');
  const v = document.getElementById('token-reveal-value');
  if (v) v.textContent = '';
  lastCreatedToken = '';
}

function fmtWhen(ts) {
  if (!ts) return 'never';
  const d = new Date(ts * 1000);
  return `${d.toLocaleDateString()} ${d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })}`;
}

async function loadApiTokens() {
  const list = document.getElementById('tokens-list');
  if (!list) return;
  try {
    const res = await fetch('/api/tokens');
    if (!res.ok) throw new Error('Could not load tokens');
    const data = await res.json();
    const tokens = data.tokens || [];
    const dirEl = document.getElementById('tokens-download-dir');
    if (dirEl && data.download_dir) dirEl.textContent = data.download_dir;
    if (!tokens.length) {
      list.innerHTML = '<p class="tokens-empty">No tokens yet.</p>';
      return;
    }
    list.innerHTML = tokens.map(t => `
      <div class="token-row ${t.active ? '' : 'revoked'}">
        <div class="token-main">
          <div class="token-name">${escapeHtml(t.name)}</div>
          <div class="token-meta"><code>${escapeHtml(t.prefix)}…</code> • created ${fmtWhen(t.created_at)} • last used ${fmtWhen(t.last_used_at)} • ${t.use_count} calls</div>
        </div>
        ${t.active
          ? `<button class="btn btn-secondary btn-sm btn-danger-outline" onclick="revokeApiToken(${t.id}, ${JSON.stringify(t.name).replace(/"/g, '&quot;')})">Revoke</button>`
          : '<span class="token-revoked-tag">Revoked</span>'}
      </div>`).join('');
  } catch (e) {
    list.innerHTML = `<p class="tokens-empty">${escapeHtml(e.message)}</p>`;
  }
}

function agentInstructions(token) {
  const base = window.location.origin;
  return `You can download movies and TV series for me through my evaTorrent server.
Base URL: ${base}
Send this header on every request: Authorization: Bearer ${token}

1. Search: GET ${base}/api/agent/search?q=<title + year for movies, or title + SxxEyy / "season N" for series>&category=movies|series|all
   Results are ranked best first. Prefer many seeders and a sensible size (1-3 GB for a 1080p movie).
2. Download: POST ${base}/api/agent/download with JSON {"info_hash": "<from search>"}
   (or {"query": "Mr Nobody 2009"} to let the server pick the best match).
3. Progress: GET ${base}/api/agent/torrents/<info_hash>
Not sure of the exact title or year? GET ${base}/api/agent/discover?q=<name>
Full reference: GET ${base}/api/agent
Confirm with me before downloading anything larger than 20 GB.`;
}

async function createApiToken() {
  const input = document.getElementById('token-name-input');
  const name = (input?.value || '').trim();
  if (!name) {
    showToast('Give the token a name first', 'info');
    input?.focus();
    return;
  }
  try {
    const res = await fetch('/api/tokens', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name }),
    });
    const data = await res.json();
    if (!res.ok) throw new Error(data.detail || 'Could not create token');
    lastCreatedToken = data.token;
    document.getElementById('token-reveal-value').textContent = data.token;
    document.getElementById('token-howto-text').textContent = agentInstructions(data.token);
    document.getElementById('token-reveal')?.classList.remove('hidden');
    if (input) input.value = '';
    loadApiTokens();
  } catch (e) {
    showToast(e.message, 'error');
  }
}

async function copyText(text, okMsg) {
  try {
    await navigator.clipboard.writeText(text);
    showToast(okMsg, 'success');
  } catch (_) {
    showToast('Copy failed; select the text and copy it manually', 'error');
  }
}

function copyNewToken() {
  if (lastCreatedToken) copyText(lastCreatedToken, 'Token copied');
}

function copyAgentInstructions() {
  if (lastCreatedToken) copyText(agentInstructions(lastCreatedToken), 'Instructions copied');
}

async function revokeApiToken(id, name) {
  if (!window.confirm(`Revoke "${name}"? Any agent using it will lose access immediately.`)) return;
  try {
    const res = await fetch(`/api/tokens/${id}`, { method: 'DELETE' });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) throw new Error(data.detail || 'Could not revoke token');
    showToast(`Revoked "${name}"`, 'success');
    loadApiTokens();
  } catch (e) {
    showToast(e.message, 'error');
  }
}
