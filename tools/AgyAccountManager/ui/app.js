'use strict';

window.__lastError = null;
window.addEventListener('error', (e) => {
  window.__lastError = e?.message || String(e);
});
window.addEventListener('unhandledrejection', (e) => {
  window.__lastError = e?.reason ? String(e.reason) : 'unhandledrejection';
});

const PLAN_TIERS = [
  { id: '', label: 'Tự động', tone: 'none' },
  { id: 'free', label: 'Free', tone: 'free' },
  { id: 'plus', label: 'Plus', tone: 'plus' },
  { id: 'pro', label: 'Pro', tone: 'pro' },
  { id: 'ultra-x5', label: 'Ultra x5', tone: 'ultra-x5' },
  { id: 'ultra-x20', label: 'Ultra x20', tone: 'ultra-x20' },
];

const state = {
  accounts: [],
  recentDirs: [],
  prefs: { theme: 'dark', viewMode: 'grid', sortBy: 'default' },
  filter: 'all',
  checkingIds: new Set(),
  checkingAll: false,
  checkAllProgress: { done: 0, total: 0 },
  busyIds: new Set(),
  oauth: null,
  activeMenuAccountId: null,
  tierMenuAccountId: null,
  renameAccountId: null,
  renameTier: '',
  removeAccountId: null,
  guideText: null,
};

const el = {
  appRoot: document.getElementById('appRoot'),
  accountTotalCount: document.getElementById('accountTotalCount'),
  folderInput: document.getElementById('folderInput'),
  folderDropdownBtn: document.getElementById('folderDropdownBtn'),
  folderPopover: document.getElementById('folderPopover'),
  browseFolderBtn: document.getElementById('browseFolderBtn'),
  viewGridBtn: document.getElementById('viewGridBtn'),
  viewTableBtn: document.getElementById('viewTableBtn'),
  sortToggleBtn: document.getElementById('sortToggleBtn'),
  sortToggleLabel: document.getElementById('sortToggleLabel'),
  incognitoBtn: document.getElementById('incognitoBtn'),
  guideBtn: document.getElementById('guideBtn'),
  themeToggleBtn: document.getElementById('themeToggleBtn'),
  themeIconSun: document.getElementById('themeIconSun'),
  themeIconMoon: document.getElementById('themeIconMoon'),
  checkAllBtn: document.getElementById('checkAllBtn'),
  checkAllLabel: document.getElementById('checkAllLabel'),
  addAccountBtn: document.getElementById('addAccountBtn'),
  metricReady: document.getElementById('metricReady'),
  recommendedBtn: document.getElementById('recommendedBtn'),
  metricEarliest: document.getElementById('metricEarliest'),
  countAll: document.getElementById('countAll'),
  countReady: document.getElementById('countReady'),
  countIncomplete: document.getElementById('countIncomplete'),
  accountsGrid: document.getElementById('accountsGrid'),
  accountsTableWrap: document.getElementById('accountsTableWrap'),
  accountsTableBody: document.getElementById('accountsTableBody'),
  emptyState: document.getElementById('emptyState'),
  resetFilterBtn: document.getElementById('resetFilterBtn'),
  cardMenu: document.getElementById('cardMenu'),
  tierMenu: document.getElementById('tierMenu'),
  oauthModal: document.getElementById('oauthModal'),
  oauthTitle: document.getElementById('oauthTitle'),
  oauthSubtitle: document.getElementById('oauthSubtitle'),
  oauthAlert: document.getElementById('oauthAlert'),
  oauthMessage: document.getElementById('oauthMessage'),
  oauthUrlBox: document.getElementById('oauthUrlBox'),
  oauthOpenIncognitoBtn: document.getElementById('oauthOpenIncognitoBtn'),
  oauthCopyUrlBtn: document.getElementById('oauthCopyUrlBtn'),
  oauthRefreshLinkBtn: document.getElementById('oauthRefreshLinkBtn'),
  oauthTerminalBtn: document.getElementById('oauthTerminalBtn'),
  oauthCodeInput: document.getElementById('oauthCodeInput'),
  oauthSubmitCodeBtn: document.getElementById('oauthSubmitCodeBtn'),
  oauthCloseBtn: document.getElementById('oauthCloseBtn'),
  guideModal: document.getElementById('guideModal'),
  guideContent: document.getElementById('guideContent'),
  guideCopyBtn: document.getElementById('guideCopyBtn'),
  guideCloseBtn: document.getElementById('guideCloseBtn'),
  guideCloseFootBtn: document.getElementById('guideCloseFootBtn'),
  renameModal: document.getElementById('renameModal'),
  renameAccountId: document.getElementById('renameAccountId'),
  renameInput: document.getElementById('renameInput'),
  renameTierChoices: document.getElementById('renameTierChoices'),
  renameSaveBtn: document.getElementById('renameSaveBtn'),
  renameCancelBtn: document.getElementById('renameCancelBtn'),
  renameCloseBtn: document.getElementById('renameCloseBtn'),
  removeModal: document.getElementById('removeModal'),
  removeAccountMeta: document.getElementById('removeAccountMeta'),
  removeDesc: document.getElementById('removeDesc'),
  removeConfirmBtn: document.getElementById('removeConfirmBtn'),
  removeCancelBtn: document.getElementById('removeCancelBtn'),
  removeCloseBtn: document.getElementById('removeCloseBtn'),
  toastStack: document.getElementById('toastStack'),
};

function postHost(type, payload = {}) {
  const wv = window.chrome && window.chrome.webview;
  if (wv && typeof wv.postMessage === 'function') {
    wv.postMessage({ type, ...payload });
  }
}

function esc(value) {
  return String(value ?? '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

function resolveAccountTier(acc) {
  const manual = String(acc && acc.planTier ? acc.planTier : '').toLowerCase();
  const manualMeta = PLAN_TIERS.find((t) => t.id && t.id === manual);
  if (manualMeta) {
    return { id: manualMeta.id, label: manualMeta.label, tone: manualMeta.tone, source: 'manual' };
  }
  const detected = String(acc && acc.quota && acc.quota.detectedPlanTier ? acc.quota.detectedPlanTier : '').toLowerCase();
  if (!detected) return null;
  if (detected === 'ultra') {
    return { id: 'ultra', label: 'Ultra', tone: 'ultra', source: 'auto' };
  }
  const detectedMeta = PLAN_TIERS.find((t) => t.id && t.id === detected);
  if (detectedMeta) {
    return { id: detectedMeta.id, label: detectedMeta.label, tone: detectedMeta.tone, source: 'auto' };
  }
  return null;
}

function renderTierPillHtml(acc) {
  const tier = resolveAccountTier(acc);
  const tone = tier ? tier.tone : 'none';
  const text = tier ? tier.label : '+ Gói';
  const title = tier
    ? (tier.source === 'auto'
      ? `Gói ${tier.label} (tự nhận từ AGY) — bấm để đổi`
      : `Gói ${tier.label} — bấm để đổi bậc`)
    : 'Gắn bậc gói (Free / Plus / Pro / Ultra x5 / Ultra x20)';
  const aria = tier ? `Đổi bậc gói cho ${acc.id}, hiện tại ${tier.label}` : `Chọn bậc gói cho ${acc.id}`;
  return `<button type="button" class="tier-pill" data-action="pickTier" data-id="${esc(acc.id)}" data-tier="${esc(tone)}" title="${esc(title)}" aria-label="${esc(aria)}">${esc(text)}</button>`;
}

function showToast(message, tone = 'neutral') {
  if (!message) return;
  const item = document.createElement('div');
  item.className = 'toast';
  item.dataset.tone = tone;
  const dot = document.createElement('span');
  dot.className = 'dot';
  const text = document.createElement('span');
  text.textContent = message;
  item.append(dot, text);
  el.toastStack.appendChild(item);
  setTimeout(() => {
    item.remove();
  }, 4000);
}

function normalizeGroupTitle(name) {
  const raw = String(name || 'AGY').trim();
  const lower = raw.toLowerCase();
  if (lower.includes('argon')) return 'Gemini 4 Argon';
  if (lower === 'gemini' || lower === 'gemini models') return 'Gemini';
  if (lower.includes('claude') || lower.includes('gpt')) return 'Claude & GPT';
  return raw;
}

function barToneClass(pct) {
  if (pct < 20) return 'bad';
  if (pct <= 50) return 'warn';
  return '';
}

function formatDurationMs(ms) {
  const totalMins = Math.max(1, Math.round(ms / 60000));
  const days = Math.floor(totalMins / 1440);
  const hours = Math.floor((totalMins % 1440) / 60);
  const mins = totalMins % 60;
  if (days > 0) return hours > 0 ? `${days}n ${hours}g` : `${days}n`;
  if (hours > 0) return mins > 0 ? `${hours}g ${mins}p` : `${hours}g`;
  return `${mins}p`;
}

function formatClockLocal(iso, nowDate) {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return '';
  const hh = String(d.getHours()).padStart(2, '0');
  const mm = String(d.getMinutes()).padStart(2, '0');
  if (
    d.getFullYear() === nowDate.getFullYear() &&
    d.getMonth() === nowDate.getMonth() &&
    d.getDate() === nowDate.getDate()
  ) {
    return `${hh}:${mm}`;
  }
  const dd = String(d.getDate()).padStart(2, '0');
  const mo = String(d.getMonth() + 1).padStart(2, '0');
  return `${dd}/${mo} ${hh}:${mm}`;
}

function formatCheckedAgo(iso, nowMs = Date.now()) {
  if (!iso) return null;
  const parsedMs = Date.parse(iso);
  if (!Number.isFinite(parsedMs)) return null;
  const diffMs = Math.max(0, nowMs - parsedMs);
  let shortText;
  if (diffMs < 60000) {
    shortText = 'vừa xong';
  } else if (diffMs < 3600000) {
    shortText = `${Math.floor(diffMs / 60000)}p trước`;
  } else if (diffMs < 86400000) {
    shortText = `${Math.floor(diffMs / 3600000)}g trước`;
  } else {
    shortText = `${Math.floor(diffMs / 86400000)}n trước`;
  }
  return {
    shortText,
    fullText: new Date(parsedMs).toLocaleString('vi-VN'),
  };
}

function formatResetInline(pct, resetIso, nowMs = Date.now()) {
  if (pct >= 99.99) return { text: 'Đầy', due: false, msLeft: Infinity };
  if (!resetIso) return { text: '—', due: false, msLeft: Infinity };
  const targetMs = Date.parse(resetIso);
  if (!Number.isFinite(targetMs)) return { text: '—', due: false, msLeft: Infinity };
  const diff = targetMs - nowMs;
  if (diff <= 0) return { text: 'Đã đến giờ hồi', due: true, msLeft: 0 };
  const rel = formatDurationMs(diff);
  const clock = formatClockLocal(resetIso, new Date(nowMs));
  return { text: `${rel} · ${clock}`, due: false, msLeft: diff };
}

function getGroupedQuota(account) {
  const q = account.quota;
  if (!q || !q.success) return [];
  const buckets = Array.isArray(q.buckets) ? q.buckets : [];
  if (buckets.length > 0) {
    const map = new Map();
    for (const b of buckets) {
      const title = normalizeGroupTitle(b.group);
      if (!map.has(title)) {
        map.set(title, { title, rawGroup: b.group || title, five: null, weekly: null, extras: [] });
      }
      const entry = map.get(title);
      const win = String(b.window || '').toLowerCase();
      if (win.includes('5h')) {
        if (!entry.five || b.remainingPercent < entry.five.pct) {
          entry.five = { pct: b.remainingPercent, resetIso: b.resetAtUtc || null };
        }
      } else if (win.includes('week') || win.includes('7d')) {
        if (!entry.weekly || b.remainingPercent < entry.weekly.pct) {
          entry.weekly = { pct: b.remainingPercent, resetIso: b.resetAtUtc || null };
        }
      } else {
        entry.extras.push({ label: b.window || 'Hạn mức', pct: b.remainingPercent, resetIso: b.resetAtUtc || null });
      }
    }
    const list = [...map.values()];
    list.sort((a, b) => {
      const rank = (t) => (
        t === 'Gemini' ? 0
        : t === 'Gemini 4 Argon' ? 1
        : t === 'Claude & GPT' ? 2
        : 3
      );
      return rank(a.title) - rank(b.title);
    });
    return list;
  }

  if (q.remaining5hPercent != null || q.remainingWeeklyPercent != null) {
    return [{
      title: 'Tổng hợp',
      rawGroup: 'Tổng hợp',
      five: q.remaining5hPercent != null ? { pct: q.remaining5hPercent, resetIso: q.reset5hAtUtc || null } : null,
      weekly: q.remainingWeeklyPercent != null ? { pct: q.remainingWeeklyPercent, resetIso: q.resetWeeklyAtUtc || null } : null,
      extras: [],
    }];
  }
  return [];
}

function minQuotaScore(account) {
  const q = account.quota;
  if (!q || !q.success) return -1;
  const vals = [];
  if (typeof q.remaining5hPercent === 'number') vals.push(q.remaining5hPercent);
  if (typeof q.remainingWeeklyPercent === 'number') vals.push(q.remainingWeeklyPercent);
  return vals.length > 0 ? Math.min(...vals) : -1;
}

function isAccountReady(account) {
  return account.isPrimary ? account.agyInstalled : (account.userCreated && account.agyInstalled);
}

function accountStatusMeta(account) {
  if (state.checkingIds.has(account.id)) {
    return { tone: 'info', badgeTone: 'info', label: 'Đang kiểm tra…', readyToUse: false };
  }
  if (!isAccountReady(account)) {
    const step = account.isPrimary ? 1 : (!account.userCreated ? 1 : 2);
    return {
      tone: 'warn',
      badgeTone: 'warn',
      label: account.isPrimary ? 'Chưa có AGY' : `Bước ${step}/3`,
      readyToUse: false,
    };
  }
  const q = account.quota;
  if (q && q.authRequired) {
    return { tone: 'warn', badgeTone: 'warn', label: 'Cần đăng nhập', readyToUse: false };
  }
  if (q && q.success) {
    const score = minQuotaScore(account);
    if (score >= 0 && score < 20) return { tone: 'bad', badgeTone: 'bad', label: 'Sắp hết', readyToUse: true };
    if (score >= 0 && score <= 50) return { tone: 'warn', badgeTone: 'warn', label: 'Đang dùng', readyToUse: true };
    return { tone: 'ok', badgeTone: 'ok', label: 'Sẵn sàng', readyToUse: true };
  }
  if (q && q.summaryText && q.summaryText !== 'Chưa kiểm tra') {
    return { tone: 'bad', badgeTone: 'bad', label: 'Lỗi check', readyToUse: true };
  }
  return { tone: 'neutral', badgeTone: 'neutral', label: 'Chưa kiểm tra', readyToUse: true };
}

function earliestResetForAccount(account, nowMs = Date.now()) {
  const q = account.quota;
  if (!q || !q.success) return null;
  const candidates = [];
  const collect = (pct, resetIso) => {
    if (typeof pct !== 'number' || pct >= 99.99 || !resetIso) return;
    const ms = Date.parse(resetIso);
    if (!Number.isFinite(ms)) return;
    candidates.push({ ms, iso: resetIso });
  };
  if (Array.isArray(q.buckets) && q.buckets.length > 0) {
    for (const b of q.buckets) collect(b.remainingPercent, b.resetAtUtc);
  } else {
    collect(q.remaining5hPercent, q.reset5hAtUtc);
    collect(q.remainingWeeklyPercent, q.resetWeeklyAtUtc);
  }
  if (candidates.length === 0) return null;
  candidates.sort((a, b) => a.ms - b.ms);
  const first = candidates[0];
  const diff = first.ms - nowMs;
  if (diff <= 0) return { ms: first.ms, text: 'Đã đến giờ hồi', due: true };
  return { ms: first.ms, text: `${formatDurationMs(diff)} · ${formatClockLocal(first.iso, new Date(nowMs))}`, due: false };
}

function getVisibleAccounts() {
  let list = [...state.accounts];
  if (state.filter === 'ready') {
    list = list.filter((a) => isAccountReady(a) && !(a.quota && a.quota.authRequired));
  } else if (state.filter === 'incomplete') {
    list = list.filter((a) => !isAccountReady(a) || (a.quota && a.quota.authRequired));
  }

  if (state.prefs.sortBy === 'quota') {
    list.sort((a, b) => {
      const diff = minQuotaScore(b) - minQuotaScore(a);
      if (diff !== 0) return diff;
      return a.isPrimary === b.isPrimary ? a.id.localeCompare(b.id) : (a.isPrimary ? -1 : 1);
    });
  }
  return list;
}

function applyTheme(theme) {
  const normalized = theme === 'light' ? 'light' : 'dark';
  state.prefs.theme = normalized;
  document.documentElement.setAttribute('data-theme', normalized);
  el.themeIconSun.hidden = normalized !== 'dark';
  el.themeIconMoon.hidden = normalized !== 'light';
}

function renderSummary() {
  const total = state.accounts.length;
  const readyAccounts = state.accounts.filter((a) => isAccountReady(a) && !(a.quota && a.quota.authRequired));
  const incompleteCount = total - readyAccounts.length;

  el.accountTotalCount.textContent = String(total);
  el.metricReady.textContent = `${readyAccounts.length}/${total}`;
  el.countAll.textContent = String(total);
  el.countReady.textContent = String(readyAccounts.length);
  el.countIncomplete.textContent = String(incompleteCount);

  const scored = readyAccounts
    .map((a) => ({ account: a, score: minQuotaScore(a) }))
    .filter((item) => item.score >= 0)
    .sort((a, b) => b.score - a.score);

  if (scored.length > 0) {
    const best = scored[0];
    el.recommendedBtn.textContent = `${best.account.id} · ${Math.round(best.score)}%`;
    el.recommendedBtn.disabled = false;
    el.recommendedBtn.dataset.accountId = best.account.id;
  } else {
    el.recommendedBtn.textContent = 'Chưa có dữ liệu';
    el.recommendedBtn.disabled = true;
    delete el.recommendedBtn.dataset.accountId;
  }

  const nowMs = Date.now();
  const resets = state.accounts
    .map((a) => ({ id: a.id, info: earliestResetForAccount(a, nowMs) }))
    .filter((x) => x.info !== null)
    .sort((a, b) => a.info.ms - b.info.ms);

  if (resets.length > 0) {
    const first = resets[0];
    el.metricEarliest.textContent = `${first.id} · ${first.info.text}`;
  } else {
    el.metricEarliest.textContent = '—';
  }
}

function renderQuotaRowHtml(winLabel, item, nowMs) {
  if (!item) {
    return `<div class="quota-row"><span class="q-win">${esc(winLabel)}</span><div class="q-track"></div><span class="q-pct mono num">—</span><span class="q-reset mono num">—</span></div>`;
  }
  const pct = Math.max(0, Math.min(100, item.pct));
  const fillClass = barToneClass(pct);
  const reset = formatResetInline(pct, item.resetIso, nowMs);
  const titleAttr = item.resetIso ? ` title="${esc(new Date(item.resetIso).toLocaleString('vi-VN'))}"` : '';
  return `<div class="quota-row"${titleAttr}>
    <span class="q-win">${esc(winLabel)}</span>
    <div class="q-track"><div class="q-fill ${fillClass}" style="width:${pct.toFixed(1)}%"></div></div>
    <span class="q-pct mono num">${Math.round(pct)}%</span>
    <span class="q-reset mono num${reset.due ? ' due' : ''}">${esc(reset.text)}</span>
  </div>`;
}

function renderCardBodyHtml(account, nowMs) {
  if (state.checkingIds.has(account.id)) {
    return `<div class="skeleton-group" aria-label="Đang kiểm tra quota">
      <div class="skeleton-line short"></div>
      <div class="skeleton-line"></div>
      <div class="skeleton-line short"></div>
      <div class="skeleton-line"></div>
    </div>`;
  }

  if (!isAccountReady(account)) {
    if (account.isPrimary) {
      return `<div class="state-panel" data-tone="warn">
        <div class="state-title">Chưa tìm thấy AGY chính</div>
        <p class="state-desc">Cài đặt Antigravity CLI vào hệ thống rồi làm mới.</p>
      </div>`;
    }
    const s1 = account.userCreated ? 'done' : 'current';
    const s2 = account.userCreated && !account.agyInstalled ? 'current' : (account.agyInstalled ? 'done' : '');
    const actionLabel = !account.userCreated ? '1. Tạo User Windows' : '2. Cài shim AGY';
    const actionName = !account.userCreated ? 'createUser' : 'installShim';
    const busy = state.busyIds.has(account.id);
    return `<div class="state-panel">
      <div class="setup-stepper">
        <span class="setup-step ${s1}">1. User</span>
        <span aria-hidden="true">→</span>
        <span class="setup-step ${s2}">2. Shim AGY</span>
        <span aria-hidden="true">→</span>
        <span class="setup-step">3. Đăng nhập</span>
      </div>
      <p class="state-desc">${!account.userCreated ? 'Tạo user Windows cách ly (hiện UAC) để lưu cấu hình AGY riêng.' : 'Cài cầu nối AgyBridge và kiểm tra đăng nhập user.'}</p>
      <div>
        <button type="button" class="btn btn-primary btn-xs" data-action="${actionName}" data-id="${esc(account.id)}" ${busy ? 'disabled' : ''}>${esc(busy ? 'Đang xử lý…' : actionLabel)}</button>
      </div>
    </div>`;
  }

  const q = account.quota;
  if (q && q.authRequired) {
    return `<div class="state-panel" data-tone="warn">
      <div class="state-title">Cần đăng nhập Google OAuth</div>
      <p class="state-desc">Phiên OAuth của tài khoản này chưa kích hoạt hoặc đã hết hạn.</p>
      <div>
        <button type="button" class="btn btn-primary btn-xs" data-action="login" data-id="${esc(account.id)}">3. Đăng nhập ngay</button>
      </div>
    </div>`;
  }

  const groups = getGroupedQuota(account);
  if (groups.length > 0) {
    return groups.map((g) => {
      const rows = [];
      if (g.five) rows.push(renderQuotaRowHtml('5h', g.five, nowMs));
      if (g.weekly) rows.push(renderQuotaRowHtml('Tuần', g.weekly, nowMs));
      for (const ex of g.extras || []) {
        rows.push(renderQuotaRowHtml(ex.label, ex, nowMs));
      }
      if (rows.length === 0) {
        rows.push(renderQuotaRowHtml('5h', null, nowMs));
        rows.push(renderQuotaRowHtml('Tuần', null, nowMs));
      }
      return `<div class="quota-group">
      <div class="quota-group-head" title="${esc(g.rawGroup)}">
        <span>${esc(g.title)}</span>
      </div>
      ${rows.join('')}
    </div>`;
    }).join('');
  }

  if (q && !q.success && q.summaryText) {
    return `<div class="state-panel" data-tone="bad">
      <div class="state-title">Không đọc được quota</div>
      <p class="state-desc">${esc(q.summaryText)}</p>
      <div>
        <button type="button" class="btn btn-secondary btn-xs" data-action="check" data-id="${esc(account.id)}">Thử lại</button>
      </div>
    </div>`;
  }

  return `<div class="state-panel">
    <div class="state-title">Sẵn sàng kiểm tra</div>
    <p class="state-desc">Bấm Kiểm tra để đọc hạn mức từng nhóm model và giờ hồi từ AGY.</p>
    <div>
      <button type="button" class="btn btn-secondary btn-xs" data-action="check" data-id="${esc(account.id)}">Kiểm tra ngay</button>
    </div>
  </div>`;
}

function renderGrid(visibleAccounts, nowMs) {
  el.accountsGrid.innerHTML = visibleAccounts.map((acc) => {
    const meta = accountStatusMeta(acc);
    const checking = state.checkingIds.has(acc.id);
    const canCheck = isAccountReady(acc) && !checking;
    const canOpen = isAccountReady(acc) && !(acc.quota && acc.quota.authRequired);
    const showBadge = meta.label !== 'Sẵn sàng';
    const displayLabel = acc.isPrimary ? 'Tài khoản chính' : (acc.label || acc.id);
    const footerMeta = acc.isPrimary ? `User: ${acc.windowsUser}` : `${acc.windowsUser}`;
    const checked = acc.quota && acc.quota.checkedAtUtc ? formatCheckedAgo(acc.quota.checkedAtUtc, nowMs) : null;
    const footerTitle = checked ? `${acc.binPath}\nKiểm tra lúc ${checked.fullText}` : acc.binPath;

    return `<article class="account-card" data-account-id="${esc(acc.id)}">
      <div class="card-head">
        <div class="card-identity">
          <span class="dot dot-${meta.tone}" aria-hidden="true"></span>
          <span class="account-id mono">${esc(acc.id)}</span>
          ${renderTierPillHtml(acc)}
          <span class="account-label" title="${esc(displayLabel)}">${esc(displayLabel)}</span>
        </div>
        <div class="card-head-right">
          ${showBadge ? `<span class="state-badge" data-tone="${meta.badgeTone}">${esc(meta.label)}</span>` : ''}
          <button type="button" class="icon-btn icon-btn-flat" data-action="menu" data-id="${esc(acc.id)}" aria-label="Thao tác khác cho ${esc(acc.id)}" title="Thao tác khác">
            <svg width="14" height="14" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
              <circle cx="5" cy="12" r="1.8"></circle>
              <circle cx="12" cy="12" r="1.8"></circle>
              <circle cx="19" cy="12" r="1.8"></circle>
            </svg>
          </button>
        </div>
      </div>
      <div class="card-body">
        ${renderCardBodyHtml(acc, nowMs)}
      </div>
      <div class="card-foot">
        <span class="card-meta mono" title="${esc(footerTitle)}">${esc(footerMeta)}${checked ? `<span class="meta-checked" title="Kiểm tra lúc ${esc(checked.fullText)}"> · ${esc(checked.shortText)}</span>` : ''}</span>
        <div class="card-actions">
          <button type="button" class="btn btn-ghost btn-xs" data-action="check" data-id="${esc(acc.id)}" ${canCheck ? '' : 'disabled'}>
            <svg class="${checking ? 'spin' : ''}" width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
              <path d="M21 12a9 9 0 1 1-9-9c2.52 0 4.93 1 6.74 2.74L21 8"></path>
              <path d="M21 3v5h-5"></path>
            </svg>
            <span>${checking ? 'Đang check…' : 'Kiểm tra'}</span>
          </button>
          <button type="button" class="btn btn-secondary btn-xs" data-action="openAgy" data-id="${esc(acc.id)}" ${canOpen ? '' : 'disabled'}>Mở AGY</button>
        </div>
      </div>
    </article>`;
  }).join('');
}

function renderTableCellGroup(group, nowMs) {
  if (!group) return '<span class="table-sub">—</span>';
  const rows = [];
  if (group.five) rows.push({ key: '5h', item: group.five });
  if (group.weekly) rows.push({ key: 'Tuần', item: group.weekly });
  for (const ex of group.extras || []) {
    rows.push({ key: ex.label, item: ex });
  }
  if (rows.length === 0) {
    rows.push({ key: '5h', item: null }, { key: 'Tuần', item: null });
  }
  return `<div class="table-quota-cell">${rows.map(({ key, item }) => {
    if (!item) return `<div class="table-quota-line"><span class="q-win">${esc(key)}</span><span class="mono num">—</span></div>`;
    const pct = Math.max(0, Math.min(100, item.pct));
    const reset = formatResetInline(pct, item.resetIso, nowMs);
    const titleAttr = item.resetIso ? ` title="${esc(new Date(item.resetIso).toLocaleString('vi-VN'))}"` : '';
    return `<div class="table-quota-line"${titleAttr}>
      <span class="q-win">${esc(key)}</span>
      <div class="table-bar"><div class="q-fill ${barToneClass(pct)}" style="width:${pct.toFixed(1)}%"></div></div>
      <span class="q-pct mono num">${Math.round(pct)}%</span>
      <span class="q-reset mono num${reset.due ? ' due' : ''}">${esc(reset.text)}</span>
    </div>`;
  }).join('')}</div>`;
}

function renderTableCellSingleGroup(group, nowMs) {
  if (!group) return '<span class="table-sub">—</span>';
  const item = group.weekly || group.five || (group.extras && group.extras[0]) || null;
  if (!item) return '<span class="table-sub">—</span>';
  const pct = Math.max(0, Math.min(100, item.pct));
  const reset = formatResetInline(pct, item.resetIso, nowMs);
  const titleAttr = item.resetIso ? ` title="${esc(new Date(item.resetIso).toLocaleString('vi-VN'))}"` : '';
  return `<div class="table-quota-cell"><div class="table-quota-line single-win"${titleAttr}>
    <div class="table-bar"><div class="q-fill ${barToneClass(pct)}" style="width:${pct.toFixed(1)}%"></div></div>
    <span class="q-pct mono num">${Math.round(pct)}%</span>
    <span class="q-reset mono num${reset.due ? ' due' : ''}">${esc(reset.text)}</span>
  </div></div>`;
}

function renderTable(visibleAccounts, nowMs) {
  el.accountsTableBody.innerHTML = visibleAccounts.map((acc) => {
    const meta = accountStatusMeta(acc);
    const groups = getGroupedQuota(acc);
    const gemini = groups.find((g) => g.title === 'Gemini') || (groups.length === 1 && groups[0].title === 'Tổng hợp' ? groups[0] : null);
    const argon = groups.find((g) => g.title === 'Gemini 4 Argon') || null;
    const claude = groups.find((g) => g.title === 'Claude & GPT') || null;
    const canCheck = isAccountReady(acc) && !state.checkingIds.has(acc.id);
    const canOpen = isAccountReady(acc) && !(acc.quota && acc.quota.authRequired);
    const displayLabel = acc.isPrimary ? 'Tài khoản chính' : (acc.label || acc.id);
    const checked = acc.quota && acc.quota.checkedAtUtc ? formatCheckedAgo(acc.quota.checkedAtUtc, nowMs) : null;

    return `<tr data-account-id="${esc(acc.id)}">
      <td>
        <div class="table-id-cell">
          <span class="dot dot-${meta.tone}" aria-hidden="true"></span>
          <div>
            <div class="table-id-top">
              <span class="account-id mono">${esc(acc.id)}</span>
              ${renderTierPillHtml(acc)}
            </div>
            <span class="table-sub">${esc(displayLabel)} · <span class="mono">${esc(acc.windowsUser)}</span></span>
          </div>
        </div>
      </td>
      <td>
        <div class="table-status-cell">
          <span class="state-badge" data-tone="${meta.badgeTone}">${esc(meta.label)}</span>
          ${checked ? `<span class="table-checked mono num" title="Kiểm tra lúc ${esc(checked.fullText)}">${esc(checked.shortText)}</span>` : ''}
        </div>
      </td>
      <td>${renderTableCellGroup(gemini, nowMs)}</td>
      <td data-col="argon">${renderTableCellSingleGroup(argon, nowMs)}</td>
      <td>${renderTableCellGroup(claude, nowMs)}</td>
      <td class="col-actions">
        <button type="button" class="btn btn-ghost btn-xs" data-action="check" data-id="${esc(acc.id)}" ${canCheck ? '' : 'disabled'}>Kiểm tra</button>
        <button type="button" class="btn btn-secondary btn-xs" data-action="openAgy" data-id="${esc(acc.id)}" ${canOpen ? '' : 'disabled'}>Mở AGY</button>
        <button type="button" class="icon-btn icon-btn-flat" data-action="menu" data-id="${esc(acc.id)}" aria-label="Thao tác khác cho ${esc(acc.id)}">
          <svg width="14" height="14" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
            <circle cx="5" cy="12" r="1.8"></circle>
            <circle cx="12" cy="12" r="1.8"></circle>
            <circle cx="19" cy="12" r="1.8"></circle>
          </svg>
        </button>
      </td>
    </tr>`;
  }).join('');
}

function renderAccounts() {
  renderSummary();
  const visible = getVisibleAccounts();
  const nowMs = Date.now();
  const isTable = state.prefs.viewMode === 'table';

  el.viewGridBtn.classList.toggle('active', !isTable);
  el.viewGridBtn.setAttribute('aria-pressed', String(!isTable));
  el.viewTableBtn.classList.toggle('active', isTable);
  el.viewTableBtn.setAttribute('aria-pressed', String(isTable));
  el.sortToggleLabel.textContent = state.prefs.sortBy === 'quota' ? 'Quota ↓' : 'Mặc định';

  for (const tab of document.querySelectorAll('.filter-tab')) {
    const active = tab.dataset.filter === state.filter;
    tab.classList.toggle('active', active);
    tab.setAttribute('aria-selected', String(active));
  }

  if (state.checkingAll) {
    const { done, total } = state.checkAllProgress;
    el.checkAllBtn.disabled = true;
    el.checkAllLabel.textContent = total > 0 ? `Đang kiểm tra ${done}/${total}…` : 'Đang kiểm tra…';
  } else {
    el.checkAllBtn.disabled = false;
    el.checkAllLabel.textContent = 'Kiểm tra tất cả';
  }

  if (visible.length === 0) {
    el.accountsGrid.hidden = true;
    el.accountsTableWrap.hidden = true;
    el.emptyState.hidden = false;
    return;
  }

  el.emptyState.hidden = true;
  el.accountsGrid.hidden = isTable;
  el.accountsTableWrap.hidden = !isTable;

  if (isTable) {
    renderTable(visible, nowMs);
  } else {
    renderGrid(visible, nowMs);
  }
}

function renderRecentDirs() {
  const dirs = state.recentDirs || [];
  if (!el.folderInput.value && dirs.length > 0) {
    el.folderInput.value = dirs[0];
  }
  el.folderPopover.innerHTML = dirs.length === 0
    ? '<div class="combo-option"><span class="combo-option-text">Chưa có thư mục gần đây</span></div>'
    : dirs.map((d) => {
      const active = d.toLowerCase() === el.folderInput.value.trim().toLowerCase();
      return `<button type="button" class="combo-option mono${active ? ' active' : ''}" role="option" data-dir="${esc(d)}">
        <span class="combo-option-text">${esc(d)}</span>
      </button>`;
    }).join('');
}

function renderOAuthModal() {
  const s = state.oauth;
  if (!s) {
    el.oauthModal.hidden = true;
    return;
  }
  el.oauthModal.hidden = false;
  const acc = state.accounts.find((a) => a.id === s.accountId);
  el.oauthTitle.textContent = `Đăng nhập Google — ${s.accountId}`;
  el.oauthSubtitle.textContent = acc ? `${acc.label} · ${acc.windowsUser}` : s.accountId;

  const hasUrl = Boolean(s.url);
  const stepNum = !hasUrl ? 1 : (s.submitting || el.oauthCodeInput.value.trim().length > 0 ? 3 : 2);
  for (const stepEl of el.oauthModal.querySelectorAll('.oauth-step')) {
    const n = Number(stepEl.dataset.step);
    stepEl.classList.toggle('done', n < stepNum || s.succeeded);
    stepEl.classList.toggle('active', n === stepNum && !s.succeeded);
  }

  el.oauthAlert.dataset.tone = s.tone || 'info';
  el.oauthMessage.textContent = s.message || '';
  el.oauthUrlBox.textContent = s.url || 'Đang chờ link từ AGY…';
  el.oauthOpenIncognitoBtn.disabled = !hasUrl;
  el.oauthCopyUrlBtn.disabled = !hasUrl;
  el.oauthSubmitCodeBtn.disabled = s.submitting || el.oauthCodeInput.value.trim().length === 0;
  el.oauthSubmitCodeBtn.textContent = s.submitting ? 'Đang xác nhận…' : 'Xác nhận';
}

function openCardMenu(accountId, anchor) {
  const acc = state.accounts.find((a) => a.id === accountId);
  if (!acc) return;
  closeTierMenu();
  state.activeMenuAccountId = accountId;

  const items = [];
  items.push({ action: 'pickTierMenu', label: 'Chọn bậc gói' });
  if (!acc.isPrimary) {
    items.push({ action: 'rename', label: 'Đổi tên hiển thị' });
  }
  if (isAccountReady(acc)) {
    if (!acc.isPrimary) {
      items.push({ action: 'login', label: 'Đăng nhập lại Google' });
    }
    items.push({ action: 'openCmd', label: 'Mở CMD tại thư mục' });
  }
  items.push({ action: 'copyUser', label: 'Sao chép User Windows' });
  items.push({ action: 'copyPath', label: acc.isPrimary ? 'Sao chép đường dẫn agy.exe' : 'Sao chép đường dẫn shim' });
  if (!acc.isPrimary && acc.userCreated) {
    items.push({ action: 'installShim', label: acc.agyInstalled ? 'Cài lại shim AGY' : 'Cài shim AGY' });
  }
  if (!acc.isPrimary) {
    items.push({ sep: true });
    items.push({ action: 'remove', label: 'Gỡ tài khoản', danger: true });
  }

  el.cardMenu.innerHTML = items.map((it) => it.sep
    ? '<div class="menu-sep" role="separator"></div>'
    : `<button type="button" class="menu-item${it.danger ? ' danger' : ''}" role="menuitem" data-menu-action="${esc(it.action)}">${esc(it.label)}</button>`
  ).join('');

  el.cardMenu.hidden = false;
  const rect = anchor.getBoundingClientRect();
  const menuW = 200;
  const left = Math.min(window.innerWidth - menuW - 12, Math.max(12, rect.right - menuW));
  const top = Math.min(window.innerHeight - el.cardMenu.offsetHeight - 12, rect.bottom + 6);
  el.cardMenu.style.left = `${left}px`;
  el.cardMenu.style.top = `${top}px`;
}

function closeCardMenu() {
  state.activeMenuAccountId = null;
  el.cardMenu.hidden = true;
}

function findVisibleTierTrigger(accountId) {
  const scope = el.accountsTableWrap.hidden ? el.accountsGrid : el.accountsTableBody;
  return [...scope.querySelectorAll('button[data-action="pickTier"]')].find((b) => b.dataset.id === accountId) || null;
}

function openTierMenu(accountId, anchor) {
  const acc = state.accounts.find((a) => a.id === accountId);
  if (!acc) return;
  closeCardMenu();
  state.tierMenuAccountId = accountId;

  const currentManual = String(acc.planTier || '').toLowerCase();
  el.tierMenu.innerHTML = PLAN_TIERS.map((t) => {
    const active = currentManual === t.id;
    return `<button type="button" class="menu-item tier-option${active ? ' active' : ''}" role="menuitemradio" aria-checked="${active}" data-tier-id="${esc(t.id)}">
      <span class="tier-option-left">
        <span class="tier-dot" data-tier="${esc(t.tone)}" aria-hidden="true"></span>
        <span>${esc(t.label)}</span>
      </span>
      ${active ? '<span class="tier-check" aria-hidden="true">✓</span>' : ''}
    </button>`;
  }).join('');

  el.tierMenu.hidden = false;
  const rect = anchor.getBoundingClientRect();
  const menuW = 176;
  const left = Math.min(window.innerWidth - menuW - 12, Math.max(12, rect.left));
  const top = Math.min(window.innerHeight - el.tierMenu.offsetHeight - 12, rect.bottom + 6);
  el.tierMenu.style.left = `${left}px`;
  el.tierMenu.style.top = `${top}px`;
}

function closeTierMenu() {
  state.tierMenuAccountId = null;
  el.tierMenu.hidden = true;
}

function renderRenameTierChoices() {
  el.renameTierChoices.innerHTML = PLAN_TIERS.map((t) => {
    const active = state.renameTier === t.id;
    return `<button type="button" class="tier-choice${active ? ' active' : ''}" role="radio" aria-checked="${active}" data-tier-id="${esc(t.id)}" data-tier="${esc(t.tone)}">${esc(t.label)}</button>`;
  }).join('');
}

function handleAccountAction(action, accountId, triggerEl) {
  const acc = state.accounts.find((a) => a.id === accountId);
  if (!acc) return;

  switch (action) {
    case 'check':
      state.checkingIds.add(accountId);
      renderAccounts();
      postHost('quota:check', { accountId });
      break;
    case 'openAgy':
      postHost('launch:open', { accountId, folder: el.folderInput.value.trim(), startAgy: true });
      break;
    case 'openCmd':
      postHost('launch:open', { accountId, folder: el.folderInput.value.trim(), startAgy: false });
      break;
    case 'createUser':
      state.busyIds.add(accountId);
      renderAccounts();
      postHost('account:createUser', { accountId });
      break;
    case 'installShim':
      state.busyIds.add(accountId);
      renderAccounts();
      postHost('account:installShim', { accountId });
      break;
    case 'login':
      el.oauthCodeInput.value = '';
      state.oauth = {
        accountId,
        phase: 'waiting',
        tone: 'info',
        message: `Đang khởi chạy AGY (${accountId}) và lấy link OAuth…`,
        url: null,
        submitting: false,
        succeeded: false,
      };
      renderOAuthModal();
      postHost('oauth:start', { accountId });
      break;
    case 'pickTier':
      if (state.tierMenuAccountId === accountId) closeTierMenu();
      else openTierMenu(accountId, triggerEl);
      break;
    case 'pickTierMenu': {
      const pill = findVisibleTierTrigger(accountId);
      if (pill) openTierMenu(accountId, pill);
      break;
    }
    case 'menu':
      if (state.activeMenuAccountId === accountId) closeCardMenu();
      else openCardMenu(accountId, triggerEl);
      break;
    case 'rename':
      state.renameAccountId = accountId;
      state.renameTier = String(acc.planTier || '').toLowerCase();
      el.renameAccountId.textContent = accountId;
      el.renameInput.value = acc.label || '';
      renderRenameTierChoices();
      el.renameModal.hidden = false;
      el.renameInput.focus();
      el.renameInput.select();
      break;
    case 'copyUser':
      postHost('clipboard:copy', { text: acc.windowsUser, message: `Đã sao chép user ${acc.windowsUser}` });
      break;
    case 'copyPath':
      postHost('clipboard:copy', { text: acc.binPath, message: 'Đã sao chép đường dẫn' });
      break;
    case 'remove':
      state.removeAccountId = accountId;
      el.removeAccountMeta.textContent = `${acc.id} · ${acc.label}`;
      el.removeDesc.textContent = `Gỡ tài khoản "${acc.id}" khỏi cấu hình và xóa file shim ${acc.binPath}? Tài khoản Windows "${acc.windowsUser}" không tự động bị xóa.`;
      el.removeModal.hidden = false;
      break;
  }
}

/* Host -> Web message handler */
function handleHostMessage(msg) {
  if (!msg || typeof msg !== 'object') return;
  switch (msg.type) {
    case 'state:sync':
      if (Array.isArray(msg.accounts)) state.accounts = msg.accounts;
      if (Array.isArray(msg.recentDirs)) state.recentDirs = msg.recentDirs;
      if (msg.prefs) {
        state.prefs = { ...state.prefs, ...msg.prefs };
        applyTheme(state.prefs.theme);
      }
      renderRecentDirs();
      renderAccounts();
      break;
    case 'account:busy':
      if (msg.busy) state.busyIds.add(msg.accountId);
      else state.busyIds.delete(msg.accountId);
      renderAccounts();
      break;
    case 'quota:progress':
      if (msg.accountId) {
        if (msg.checking) state.checkingIds.add(msg.accountId);
        else state.checkingIds.delete(msg.accountId);
      }
      if (typeof msg.checkAllDone === 'number' && typeof msg.checkAllTotal === 'number') {
        state.checkAllProgress = { done: msg.checkAllDone, total: msg.checkAllTotal };
        state.checkingAll = Boolean(msg.checkingAll);
      } else if (typeof msg.checkingAll === 'boolean') {
        state.checkingAll = msg.checkingAll;
      }
      if (msg.account) {
        const idx = state.accounts.findIndex((a) => a.id === msg.account.id);
        if (idx >= 0) state.accounts[idx] = msg.account;
      }
      renderAccounts();
      break;
    case 'folder:selected':
      if (msg.folder) {
        el.folderInput.value = msg.folder;
        renderRecentDirs();
      }
      break;
    case 'oauth:state':
      if (msg.snapshot) {
        state.oauth = msg.snapshot;
        renderOAuthModal();
        if (msg.snapshot.succeeded) {
          setTimeout(() => {
            state.oauth = null;
            renderOAuthModal();
            handleAccountAction('check', msg.snapshot.accountId, null);
          }, 450);
        }
      }
      break;
    case 'guide:content':
      state.guideText = msg.text || '';
      el.guideContent.textContent = state.guideText;
      el.guideModal.hidden = false;
      break;
    case 'ui:openModal':
      if (msg.modal === 'guide') {
        postHost('guide:get');
      } else if (msg.modal === 'oauth') {
        state.oauth = msg.snapshot || {
          accountId: msg.accountId || 'agy2',
          phase: 'link',
          tone: 'success',
          message: 'Đã có link đăng nhập. Mở trong trình duyệt ẩn danh rồi dán mã xác thực.',
          url: 'https://accounts.google.com/o/oauth2/v2/auth?client_id=preview&state=cockpit',
          submitting: false,
          succeeded: false,
        };
        renderOAuthModal();
      }
      break;
    case 'toast':
      showToast(msg.message, msg.tone || 'neutral');
      break;
  }
}

if (window.chrome && window.chrome.webview) {
  window.chrome.webview.addEventListener('message', (event) => {
    const data = typeof event.data === 'string' ? JSON.parse(event.data) : event.data;
    handleHostMessage(data);
  });
}

/* Events */
el.accountsGrid.addEventListener('click', (e) => {
  const btn = e.target.closest('button[data-action]');
  if (!btn) return;
  handleAccountAction(btn.dataset.action, btn.dataset.id, btn);
});

el.accountsTableBody.addEventListener('click', (e) => {
  const btn = e.target.closest('button[data-action]');
  if (!btn) return;
  handleAccountAction(btn.dataset.action, btn.dataset.id, btn);
});

el.cardMenu.addEventListener('click', (e) => {
  e.stopPropagation();
  const btn = e.target.closest('button[data-menu-action]');
  if (!btn || !state.activeMenuAccountId) return;
  const id = state.activeMenuAccountId;
  const action = btn.dataset.menuAction;
  closeCardMenu();
  handleAccountAction(action, id, null);
});

el.tierMenu.addEventListener('click', (e) => {
  e.stopPropagation();
  const btn = e.target.closest('button[data-tier-id]');
  if (!btn || !state.tierMenuAccountId) return;
  const accountId = state.tierMenuAccountId;
  const planTier = btn.dataset.tierId || '';
  const acc = state.accounts.find((a) => a.id === accountId);
  if (acc) acc.planTier = planTier || null;
  closeTierMenu();
  renderAccounts();
  postHost('account:setTier', { accountId, planTier });
});

document.addEventListener('click', (e) => {
  if (!el.cardMenu.hidden && !e.target.closest('#cardMenu') && !e.target.closest('button[data-action="menu"]')) {
    closeCardMenu();
  }
  if (!el.tierMenu.hidden && !e.target.closest('#tierMenu') && !e.target.closest('button[data-action="pickTier"]')) {
    closeTierMenu();
  }
  if (!el.folderPopover.hidden && !e.target.closest('#folderComboWrap')) {
    el.folderPopover.hidden = true;
    el.folderDropdownBtn.setAttribute('aria-expanded', 'false');
  }
});

document.addEventListener('keydown', (e) => {
  if (e.key === 'Escape') {
    closeCardMenu();
    closeTierMenu();
    el.folderPopover.hidden = true;
    el.folderDropdownBtn.setAttribute('aria-expanded', 'false');
    if (!el.renameModal.hidden) el.renameModal.hidden = true;
    else if (!el.removeModal.hidden) el.removeModal.hidden = true;
    else if (!el.guideModal.hidden) el.guideModal.hidden = true;
    else if (!el.oauthModal.hidden) {
      postHost('oauth:close');
      state.oauth = null;
      renderOAuthModal();
    }
  }
});

el.folderDropdownBtn.addEventListener('click', () => {
  const opening = el.folderPopover.hidden;
  el.folderPopover.hidden = !opening;
  el.folderDropdownBtn.setAttribute('aria-expanded', String(opening));
});

el.folderPopover.addEventListener('click', (e) => {
  const opt = e.target.closest('.combo-option[data-dir]');
  if (!opt) return;
  el.folderInput.value = opt.dataset.dir;
  el.folderPopover.hidden = true;
  el.folderDropdownBtn.setAttribute('aria-expanded', 'false');
  renderRecentDirs();
});

el.browseFolderBtn.addEventListener('click', () => {
  postHost('folder:browse', { current: el.folderInput.value.trim() });
});

el.viewGridBtn.addEventListener('click', () => {
  state.prefs.viewMode = 'grid';
  renderAccounts();
  postHost('prefs:update', { viewMode: 'grid' });
});

el.viewTableBtn.addEventListener('click', () => {
  state.prefs.viewMode = 'table';
  renderAccounts();
  postHost('prefs:update', { viewMode: 'table' });
});

el.sortToggleBtn.addEventListener('click', () => {
  const next = state.prefs.sortBy === 'quota' ? 'default' : 'quota';
  state.prefs.sortBy = next;
  renderAccounts();
  postHost('prefs:update', { sortBy: next });
});

el.themeToggleBtn.addEventListener('click', () => {
  const next = state.prefs.theme === 'dark' ? 'light' : 'dark';
  applyTheme(next);
  postHost('prefs:update', { theme: next });
});

for (const tab of document.querySelectorAll('.filter-tab')) {
  tab.addEventListener('click', () => {
    state.filter = tab.dataset.filter || 'all';
    renderAccounts();
  });
}

el.resetFilterBtn.addEventListener('click', () => {
  state.filter = 'all';
  renderAccounts();
});

el.recommendedBtn.addEventListener('click', () => {
  const id = el.recommendedBtn.dataset.accountId;
  if (id) handleAccountAction('openAgy', id, el.recommendedBtn);
});

el.incognitoBtn.addEventListener('click', () => postHost('browser:incognito', {}));
el.guideBtn.addEventListener('click', () => postHost('guide:get'));
el.checkAllBtn.addEventListener('click', () => {
  state.checkingAll = true;
  renderAccounts();
  postHost('quota:checkAll');
});
el.addAccountBtn.addEventListener('click', () => postHost('account:add'));

/* OAuth modal */
el.oauthCloseBtn.addEventListener('click', () => {
  postHost('oauth:close');
  state.oauth = null;
  renderOAuthModal();
});
el.oauthOpenIncognitoBtn.addEventListener('click', () => {
  if (state.oauth && state.oauth.url) {
    postHost('browser:incognito', { url: state.oauth.url });
  }
});
el.oauthCopyUrlBtn.addEventListener('click', () => {
  if (state.oauth && state.oauth.url) {
    postHost('clipboard:copy', { text: state.oauth.url, message: 'Đã sao chép link đăng nhập' });
  }
});
el.oauthRefreshLinkBtn.addEventListener('click', () => {
  if (state.oauth) postHost('oauth:start', { accountId: state.oauth.accountId });
});
el.oauthTerminalBtn.addEventListener('click', () => {
  if (state.oauth) {
    postHost('oauth:fallbackTerminal', { accountId: state.oauth.accountId });
    state.oauth = null;
    renderOAuthModal();
  }
});
el.oauthCodeInput.addEventListener('input', renderOAuthModal);
el.oauthCodeInput.addEventListener('keydown', (e) => {
  if (e.key === 'Enter' && !el.oauthSubmitCodeBtn.disabled) {
    e.preventDefault();
    el.oauthSubmitCodeBtn.click();
  }
});
el.oauthSubmitCodeBtn.addEventListener('click', () => {
  if (!state.oauth) return;
  postHost('oauth:submitCode', { code: el.oauthCodeInput.value.trim() });
});

/* Guide modal */
el.guideCloseBtn.addEventListener('click', () => { el.guideModal.hidden = true; });
el.guideCloseFootBtn.addEventListener('click', () => { el.guideModal.hidden = true; });
el.guideCopyBtn.addEventListener('click', () => {
  if (state.guideText) {
    postHost('clipboard:copy', { text: state.guideText, message: 'Đã sao chép hướng dẫn agent' });
  }
});

/* Rename modal */
el.renameCloseBtn.addEventListener('click', () => { el.renameModal.hidden = true; });
el.renameCancelBtn.addEventListener('click', () => { el.renameModal.hidden = true; });
el.renameTierChoices.addEventListener('click', (e) => {
  const btn = e.target.closest('button[data-tier-id]');
  if (!btn) return;
  state.renameTier = btn.dataset.tierId || '';
  renderRenameTierChoices();
});
el.renameSaveBtn.addEventListener('click', () => {
  if (!state.renameAccountId) return;
  postHost('account:rename', { accountId: state.renameAccountId, label: el.renameInput.value.trim(), planTier: state.renameTier });
  el.renameModal.hidden = true;
});
el.renameInput.addEventListener('keydown', (e) => {
  if (e.key === 'Enter') {
    e.preventDefault();
    el.renameSaveBtn.click();
  }
});

/* Remove modal */
el.removeCloseBtn.addEventListener('click', () => { el.removeModal.hidden = true; });
el.removeCancelBtn.addEventListener('click', () => { el.removeModal.hidden = true; });
el.removeConfirmBtn.addEventListener('click', () => {
  if (!state.removeAccountId) return;
  postHost('account:remove', { accountId: state.removeAccountId });
  el.removeModal.hidden = true;
});

// Self-refresh reset countdowns and freshness labels smoothly without spawning any process.
setInterval(() => {
  if (state.accounts.some((a) => a.quota && (a.quota.success || a.quota.checkedAtUtc))) {
    renderAccounts();
  }
}, 30000);

window.__cockpitTest = {
  setTheme: (theme) => { applyTheme(theme); },
  setView: (mode) => { state.prefs.viewMode = mode; renderAccounts(); },
  openGuidePreview: (text) => {
    state.guideText = text || '# Hướng dẫn test';
    el.guideContent.textContent = state.guideText;
    el.guideModal.hidden = false;
  },
  openTierPicker: (accountId) => {
    const pill = findVisibleTierTrigger(accountId);
    if (pill) openTierMenu(accountId, pill);
  },
  closeModals: () => {
    closeCardMenu();
    closeTierMenu();
    el.guideModal.hidden = true;
    el.renameModal.hidden = true;
    el.removeModal.hidden = true;
    state.oauth = null;
    renderOAuthModal();
  },
  getStateSummary: () => {
    const argonGroups = [...el.accountsGrid.querySelectorAll('.quota-group')].filter((g) => {
      const head = g.querySelector('.quota-group-head');
      return head && head.textContent.trim() === 'Gemini 4 Argon';
    });
    return {
      theme: document.documentElement.getAttribute('data-theme'),
      viewMode: state.prefs.viewMode,
      gridCards: el.accountsGrid.querySelectorAll('.account-card').length,
      tableRows: el.accountsTableBody.querySelectorAll('tr').length,
      argonGridGroups: argonGroups.length,
      argonSingleRowGroups: argonGroups.filter((g) => g.querySelectorAll('.quota-row').length === 1).length,
      argonTableCells: el.accountsTableBody.querySelectorAll('td[data-col="argon"] .table-quota-line').length,
      checkedMetaCount: el.accountsGrid.querySelectorAll('.meta-checked').length,
      tableCheckedCount: el.accountsTableBody.querySelectorAll('.table-checked').length,
      tierGridPills: el.accountsGrid.querySelectorAll('.tier-pill').length,
      tierGridFilled: el.accountsGrid.querySelectorAll('.tier-pill:not([data-tier="none"])').length,
      tierTablePills: el.accountsTableBody.querySelectorAll('.tier-pill').length,
      tierTableFilled: el.accountsTableBody.querySelectorAll('.tier-pill:not([data-tier="none"])').length,
      tierMenuVisible: !el.tierMenu.hidden,
      tierMenuOptions: el.tierMenu.querySelectorAll('.tier-option').length,
      tableWrapOverflow: el.accountsTableWrap.hidden ? false : el.accountsTableWrap.scrollWidth > el.accountsTableWrap.clientWidth,
      guideVisible: !el.guideModal.hidden,
      oauthVisible: !el.oauthModal.hidden,
      horizontalOverflow: document.documentElement.scrollWidth > window.innerWidth,
      lastError: window.__lastError,
    };
  },
};

postHost('ui:ready');
