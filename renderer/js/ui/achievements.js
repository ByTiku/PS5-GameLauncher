// Steam achievements, shown the PS5's trophy way (main/achievements.js reads
// them from Steam on this PC, or Steam's Web API):
// - Home: the PS5's trophy box at the bottom right of a game (its trophy
//   glyph, "Progress" and "Earned"), measured from a video of a PS5;
// - the hub's Achievements card (progress, the latest ones unlocked);
// - the list (openAchievements), the newest unlocks pop up as the PS5's
//   trophy notification while the game runs (toast.js, kind 'trophy').

import { h, escapeHtml, fmtDate } from '../util.js';
import { icon, trophyImg } from '../icons.js';
import { api, state, emit, artUrl, findGame, platformForGame } from '../state.js';
import { sfx } from '../sound.js';
import { mouseActive } from '../input.js';
import { mountOverlay, FocusList } from './overlay.js';
import { optionsMenu, filterPanel } from './dialogs.js';
import { renderHints } from './glyphs.js';
import { t, language } from '../i18n.js';
import { overlayLight } from './ps5light.js';

const cache = new Map(); // appId -> the last answer
const pending = new Map();
let summaryCache = null;
let summaryPending = null;
let listening = false;

function listen() {
  if (listening || !api.on) return;
  listening = true;
  // A game unlocked some while it ran: shown again wherever they are.
  api.on('achievements:changed', (e) => {
    if (!e || !e.appId) return;
    cache.delete(String(e.appId));
    summaryCache = null;
    emit('achievements', e);
  });
}

export function cachedTrophySummary() {
  return summaryCache;
}

export function trophySummary({ refresh = false } = {}) {
  listen();
  if (!api.achievementsSummary) return Promise.resolve(null);
  if (!refresh && summaryPending) return summaryPending;
  const p = api
    .achievementsSummary({ lang: language(), refresh })
    .then((d) => {
      if (d) {
        summaryCache = d;
        emit('trophies-summary', d);
      }
      return d || null;
    })
    .catch(() => summaryCache)
    .finally(() => {
      summaryPending = null;
    });
  if (!refresh) summaryPending = p;
  return p;
}

const EMU_ACH = new Set(['rpcs3', 'shadps4', 'duckstation', 'pcsx2', 'dolphin']);
const iconSrc = (src) => (src ? (window.appUrl ? window.appUrl(src) : src) : null);

/** Clear cached achievements (e.g. after RetroAchievements credentials change). */
export function clearAchievementsCache() {
  cache.clear();
  summaryCache = null;
  emit('achievements', {});
}

/** The game's Steam app id, when it has one. */
export function steamAppOf(g) {
  const id = g && g.steamAppId;
  return id && /^\d+$/.test(String(id)) ? String(id) : null;
}

/** Whether the game is an emulated title with local trophies (RPCS3/shadPS4) or RetroAchievements support. */
export function isEmuAchievementGame(g) {
  return !!(g && g.source === 'emulator' && EMU_ACH.has(g.emu) && g.id);
}

/** Backend lookup key: `"game:<id>"` for supported emulators, else Steam app id. */
function keyOf(g) {
  if (isEmuAchievementGame(g)) {
    return state.settings.emulatorAchievements === false ? null : `game:${g.id}`;
  }
  if (state.settings.steamAchievements === false) return null;
  return steamAppOf(g);
}

/**
 * A game that isn't from Steam (imported from a folder, Epic, Xbox…) is tied
 * to a Steam app only for its artwork. Steam's achievements go with it only
 * when Steam has your progress for that app (you own it and played it
 * there): otherwise nothing would ever unlock. Emulated games show whenever
 * local trophies or RetroAchievements data were found.
 */
function forGame(g, d) {
  if (!d) return null;
  if (isEmuAchievementGame(g)) return d.total > 0 || d.error ? d : null;
  return g.source === 'steam' || d.known ? d : null;
}

/** What's known already (no waiting): null until loaded once. */
export function cachedAchievements(g) {
  const id = keyOf(g);
  return id ? forGame(g, cache.get(id) || null) : null;
}

/** The game's achievements (null when unsupported or unavailable). */
export function achievementsFor(g, { refresh = false, rarity = false } = {}) {
  listen();
  const id = keyOf(g);
  if (!id || !api.achievements) return Promise.resolve(null);
  const k = `${id}|${refresh ? 1 : 0}|${rarity ? 1 : 0}`;
  if (pending.has(k)) return pending.get(k).then((d) => forGame(g, d));
  const p = api
    .achievements(id, { lang: language(), refresh, rarity })
    .then((d) => {
      if (d) cache.set(id, d);
      return d || null;
    })
    .catch(() => cache.get(id) || null)
    .finally(() => pending.delete(k));
  pending.set(k, p);
  return p.then((d) => forGame(g, d));
}

/** Home's compact progress pill beside the playtime pill: expands to show label on Play focus. */
export function trophyBoxHtml(d) {
  const known = !!(d && d.known);
  return `${icon('progress')}<span class="pill-lbl">${escapeHtml(t('Game Progress'))}</span><span class="pill-val">${known ? `${d.percent}%` : '–'}</span>`;
}

const TIER_COLORS = {
  platinum: ['#e0f2fe', '#38bdf8'],
  gold: ['#fde68a', '#d97706'],
  silver: ['#f1f5f9', '#94a3b8'],
  bronze: ['#fed7aa', '#b45309'],
};

export function trophyGrade(a) {
  const g = a && a.grade ? String(a.grade).toLowerCase() : '';
  if (g === 'platinum' || g === 'gold' || g === 'silver' || g === 'bronze') return g;
  if (typeof a?.rarity === 'number') {
    if (a.rarity < 15) return 'gold';
    if (a.rarity < 45) return 'silver';
  }
  return 'bronze';
}

export function trophyCupSvg(grade) {
  const [c1, c2] = TIER_COLORS[grade] || TIER_COLORS.bronze;
  return `<svg class="tr-cup tr-${grade}" viewBox="0 0 24 24" fill="none"><path d="M7 4h10v6a5 5 0 0 1-10 0V4Z" fill="${c1}" stroke="${c2}" stroke-width="1.5"/><path d="M7 6H4.5a2 2 0 0 0 0 4H7M17 6h2.5a2 2 0 0 1 0 4H17M12 15v4M8.5 21h7" stroke="${c2}" stroke-width="1.6" stroke-linecap="round"/></svg>`;
}

export function trophyCounts(d) {
  const counts = { platinum: 0, gold: 0, silver: 0, bronze: 0 };
  if (!d || !Array.isArray(d.list)) return counts;
  for (const a of d.list) {
    if (!a.achieved) continue;
    counts[trophyGrade(a)]++;
  }
  if (d.known && d.total > 0 && d.unlocked >= d.total) counts.platinum = 1;
  return counts;
}

/** The hub Row 1 Trophies card (1:1 PS5 / Playnite layout with real PNG trophy cups and bottom progress bar). */
export function trophyCardHtml(d) {
  const known = !!(d && d.known);
  const counts = trophyCounts(d);
  const pct = known ? d.percent : 0;
  return `
    <div class="tc-top">
      <span class="tc-tier"><img src="assets/trophies/Platinum.png" alt="" decoding="async"><b>${counts.platinum}</b></span>
      <span class="tc-tier"><img src="assets/trophies/Gold.png" alt="" decoding="async"><b>${counts.gold}</b></span>
      <span class="tc-tier"><img src="assets/trophies/Silver.png" alt="" decoding="async"><b>${counts.silver}</b></span>
      <span class="tc-tier"><img src="assets/trophies/Bronze.png" alt="" decoding="async"><b>${counts.bronze}</b></span>
    </div>
    <div class="tc-title">${escapeHtml(t('Trophies'))}</div>
    <div class="tc-foot">
      <div class="tc-nums">
        <span>${known ? `${d.unlocked}/${d.total}` : `${d.total}`}</span>
        <b>${known ? `${pct}%` : '–'}</b>
      </div>
      <div class="tc-bar"><i style="width:${pct}%"></i></div>
    </div>`;
}

const SORTS = [
  { value: 'default', label: 'Default' },
  { value: 'recent', label: 'Recently Unlocked' },
  { value: 'rarity', label: 'Rarest First' },
];

/**
 * The list of a game's achievements, as a full screen: the game and how far
 * along on the left, the achievements on the right (unlocked ones in colour
 * with the date, the rest grey; hidden ones stay hidden until unlocked), each
 * with how many Steam players have it.
 */
const FILTERS = [
  { value: 'all', label: 'All' },
  { value: 'unlocked', label: 'Unlocked' },
  { value: 'locked', label: 'Locked' },
];

const TIER_LABEL = {
  platinum: 'Platinum',
  gold: 'Gold',
  silver: 'Silver',
  bronze: 'Bronze',
};

export function rarityInfo(r) {
  if (typeof r !== 'number' || Number.isNaN(r)) return null;
  const pct = Number(r.toFixed(2));
  if (r < 5) return { label: 'Ultra Rare', icon: 'rarity-gold.png', pct };
  if (r < 15) return { label: 'Very Rare', icon: 'rarity-gold.png', pct };
  if (r < 50) return { label: 'Rare', icon: 'rarity-silver.png', pct };
  return { label: 'Common', icon: 'rarity-bronze.png', pct };
}

function fmtTrophyTime(ts) {
  if (!ts) return '';
  try {
    return new Date(ts).toLocaleString(language(), {
      year: 'numeric',
      month: '2-digit',
      day: '2-digit',
      hour: '2-digit',
      minute: '2-digit',
    });
  } catch {
    return fmtDate(ts);
  }
}

/**
 * Windowed virtual vertical list for Trophies views (mounts only rows around the viewport
 * and scrolls via pure rem math with zero forced DOM layout reads).
 */
function createVirtualList({ listEl, listWrap, rowRem, pitchRem, topPadRem = 0.8, makeEl }) {
  let items = [];
  const mounted = new Map();
  let index = 0;
  let focused = true;
  let scrollRem = 0;
  let viewRem = 60;
  let timer = 0;
  let lastWheel = 0;

  const remPx = () => parseFloat(getComputedStyle(document.documentElement).fontSize) || 10;
  const measureView = () => {
    const hPx = listWrap.clientHeight;
    if (hPx > 0) viewRem = hPx / remPx();
  };
  const ro = new ResizeObserver(() => {
    const prev = viewRem;
    measureView();
    if (Math.abs(viewRem - prev) > 0.1) scroll(true);
  });
  ro.observe(listWrap);

  function dropOutside(start = 0, end = 0) {
    clearTimeout(timer);
    for (const [i, el] of mounted) {
      if (i >= start && i < end) continue;
      el.remove();
      mounted.delete(i);
    }
  }

  function mountWindow(instant = false) {
    if (!items.length) {
      dropOutside(0, 0);
      return;
    }
    const firstVis = Math.max(0, Math.floor((scrollRem - topPadRem) / pitchRem));
    const visCount = Math.max(1, Math.ceil(viewRem / pitchRem));
    const start = Math.max(0, firstVis - 2);
    const end = Math.min(items.length, firstVis + visCount + 3);
    const runway = instant ? 0 : 4;
    dropOutside(start - runway, end + runway);
    for (let i = start; i < end; i++) {
      if (mounted.has(i)) continue;
      const el = makeEl(items[i], i, instant);
      el.style.top = `${topPadRem + i * pitchRem}rem`;
      mounted.set(i, el);
      listEl.append(el);
    }
    if (!instant) timer = setTimeout(() => dropOutside(start, end), 450);
  }

  function scroll(instant = false) {
    if (!items.length) {
      scrollRem = 0;
      listEl.style.transform = '';
      dropOutside(0, 0);
      return;
    }
    measureView();
    const top = topPadRem + index * pitchRem;
    const bottom = top + rowRem;
    const pad = viewRem * 0.14;
    const maxScroll = Math.max(0, topPadRem + Math.max(0, items.length - 1) * pitchRem + rowRem + 6 - viewRem);
    let next = scrollRem;
    if (bottom - next > viewRem - pad) next = bottom - viewRem + pad;
    if (top - next < pad * 0.5) next = Math.max(0, top - pad * 0.5);
    next = Math.max(0, Math.min(maxScroll, next));
    scrollRem = next;
    mountWindow(instant);
    const tx = next ? `translateY(${-next}rem)` : '';
    if (instant) {
      if (listEl.style.transform !== tx) {
        listEl.style.transition = 'none';
        listEl.style.transform = tx;
        void listEl.offsetWidth;
        listEl.style.transition = '';
      }
    } else if (listEl.style.transform !== tx) {
      listEl.style.transform = tx;
    }
  }

  function applyFocus() {
    for (const [i, el] of mounted) {
      el.classList.toggle('focused', focused && i === index);
    }
  }

  return {
    get index() { return index; },
    get length() { return items.length; },
    get currentItem() { return items[index] || null; },
    setItems(nextItems, nextIndex = 0, { focus = focused } = {}) {
      dropOutside(0, 0);
      items = nextItems;
      scrollRem = 0;
      focused = focus;
      index = items.length ? Math.max(0, Math.min(items.length - 1, nextIndex)) : -1;
      if (index >= 0) scroll(true);
      else listEl.style.transform = '';
      applyFocus();
    },
    set(nextIndex, { instant = false } = {}) {
      if (!items.length) return false;
      const clamped = Math.max(0, Math.min(items.length - 1, nextIndex));
      if (clamped === index && focused) return false;
      const prevEl = mounted.get(index);
      if (prevEl) prevEl.classList.remove('focused');
      index = clamped;
      focused = true;
      scroll(instant);
      const curEl = mounted.get(index);
      if (curEl) curEl.classList.add('focused');
      return true;
    },
    move(delta) {
      if (!items.length || index < 0) return false;
      const next = index + delta;
      if (next < 0 || next >= items.length) return false;
      return this.set(next);
    },
    setFocused(val) {
      focused = val;
      applyFocus();
    },
    onWheel(e) {
      if (!items.length) return;
      const now = performance.now();
      if (now - lastWheel < 50) return;
      lastWheel = now;
      this.set((index >= 0 ? index : 0) + (e.deltaY > 0 ? 1 : -1));
    },
    dispose() {
      clearTimeout(timer);
      ro.disconnect();
      dropOutside(0, 0);
    },
  };
}

export function openAchievements(g, opts = {}) {
  let sort = 'default';
  let filter = ['all', 'unlocked', 'locked'].includes(opts.filter) ? opts.filter : 'all';
  let data = cachedAchievements(g);
  let sideZone = false;
  let done = false;

  const art =
    artUrl(g, 'icon') ||
    artUrl(g, 'grid') ||
    artUrl(g, 'capsule') ||
    artUrl(g, 'hero') ||
    artUrl(g, 'banner');

  const header = h('div', { class: 'ach-header' });
  const subbar = h('div', { class: 'ach-subbar' });
  const toolBtn = h('button', {
    class: 'ach-circle-btn fx',
    html: icon('sort'),
    title: t('Sort by'),
  });
  const sideBtns = h('div', { class: 'ach-side-btns' }, toolBtn);
  const list = h('div', { class: 'ach-list' });
  const listWrap = h('div', { class: 'ach-list-wrap' }, list);
  const empty = h('div', { class: 'ach-empty' });
  const hints = h('div', { class: 'gal-hints ach-hints' });
  renderHints(hints, [
    ['l1', 'Filter'],
    ['options', 'Sort'],
    ['back', 'Back'],
  ]);
  const root = h(
    'div',
    { class: 'overlay sel-overlay ach-overlay' },
    header,
    subbar,
    sideBtns,
    listWrap,
    empty,
    hints
  );
  overlayLight.use(root);
  document.body.classList.remove('ach-back');
  document.body.classList.add('ach-open');

  const vlist = createVirtualList({
    listEl: list,
    listWrap,
    rowRem: 15.2,
    pitchRem: 17.4,
    makeEl: (a, i, instant) => {
      const el = row(a, instant);
      el.addEventListener('mouseenter', () => {
        if (!mouseActive()) return;
        if (sideZone) leaveSide(i);
        else vlist.set(i);
      });
      return el;
    },
  });
  const sideNav = new FocusList([toolBtn]);

  function clearListFocus(fl) {
    if (fl.current) fl.current.classList.remove('focused');
    fl.index = -1;
  }
  clearListFocus(sideNav);

  toolBtn.addEventListener('mouseenter', () => {
    if (!mouseActive()) return;
    enterSide(0);
  });
  toolBtn.addEventListener('click', () => openToolMenu());
  listWrap.addEventListener('wheel', (e) => {
    if (!vlist.length) return;
    if (sideZone) {
      sideZone = false;
      clearListFocus(sideNav);
    }
    vlist.onWheel(e);
  }, { passive: true });

  function enterSide(idx = 0) {
    sideZone = true;
    vlist.setFocused(false);
    sideNav.set(idx);
  }

  function leaveSide(idx = 0) {
    sideZone = false;
    clearListFocus(sideNav);
    if (vlist.length) vlist.set(Math.max(0, Math.min(vlist.length - 1, idx >= 0 ? idx : 0)));
  }

  function setFilter(next) {
    if (filter === next) return;
    filter = next;
    sideZone = false;
    clearListFocus(sideNav);
    sfx.tab ? sfx.tab() : sfx.move();
    build(0);
  }

  function sorted(all) {
    let items = [...all];
    if (filter === 'unlocked') items = items.filter((a) => a.achieved);
    else if (filter === 'locked') items = items.filter((a) => !a.achieved);
    if (sort === 'recent') items.sort((a, b) => Number(b.achieved) - Number(a.achieved) || (b.time || 0) - (a.time || 0));
    else if (sort === 'rarity') items.sort((a, b) => (a.rarity ?? 101) - (b.rarity ?? 101));
    return items;
  }

  function paintHeader(shownCount) {
    const d = data;
    const known = d && d.known;
    const pct = known ? d.percent : 0;
    const earnedText = d && d.total ? `${known ? d.unlocked : 0}/${d.total}` : '0/0';
    const counts = trophyCounts(d);

    header.innerHTML = `
      <div class="ach-head-left">
        <div class="ach-game-icon">${art ? `<img src="${escapeHtml(art)}" alt="" decoding="async">` : icon('gamepad')}</div>
        <div class="ach-game-name">${escapeHtml(g.name || '')}</div>
      </div>
      <div class="ach-stats">
        ${counts.platinum ? `<div class="ach-plat-cup"><img src="media/trophies/platinum.png" alt="" decoding="async"></div>` : ''}
        <div class="ach-stat">
          <span class="ach-stat-lbl">${escapeHtml(t('Progress'))}</span>
          <span class="ach-stat-val">${known ? `${pct}%` : '–'}</span>
          <span class="ach-bar"><i style="width:${pct}%"></i></span>
        </div>
        <div class="ach-stat">
          <span class="ach-stat-lbl">${escapeHtml(t('Earned'))}</span>
          <span class="ach-stat-val ach-stat-earned">${escapeHtml(earnedText)}</span>
        </div>
        ${d && d.total ? `
          <div class="ach-tiers">
            <span class="ach-tier"><img src="media/trophies/gold.png" alt="" decoding="async"><b>${counts.gold}</b></span>
            <span class="ach-tier"><img src="media/trophies/silver.png" alt="" decoding="async"><b>${counts.silver}</b></span>
            <span class="ach-tier"><img src="media/trophies/bronze.png" alt="" decoding="async"><b>${counts.bronze}</b></span>
          </div>` : ''}
      </div>`;

    const countKey = filter === 'unlocked' ? 'Unlocked: {n}' : filter === 'locked' ? 'Locked: {n}' : 'All trophies: {n}';
    const sortLabel = SORTS.find((s) => s.value === sort).label;
    subbar.innerHTML = d && d.total
      ? `<span class="ach-sub-count">${escapeHtml(t(countKey, { n: shownCount }))}</span>
         <span class="ach-sub-sort">${escapeHtml(t('Sorted by: {sort}', { sort: t(sortLabel) }))}</span>`
      : '';

    const hasList = !!(d && d.total);
    sideBtns.style.display = hasList ? '' : 'none';
  }

  function row(a, instant = true) {
    const locked = !a.achieved;
    const secret = locked && a.hidden;
    const src = secret ? null : iconSrc(locked ? a.iconGray || a.icon : a.icon);
    const name = secret ? t('Hidden Achievement') : a.name;
    const desc = secret ? t('Unlock it to see what it is.') : a.desc;
    const when = a.achieved ? (a.time ? fmtTrophyTime(a.time) : t('Unlocked')) : t('Locked');
    const grade = trophyGrade(a);
    const r = rarityInfo(a.rarity);
    const rarityHtml = r
      ? `<div class="ach-rarity-line">
          <img class="ach-rarity-png" src="media/trophies/${r.icon}" alt="" decoding="async">
          <span>${escapeHtml(t(r.label))}</span>
          <span class="ach-sep">|</span>
          <span>${escapeHtml(t('{p}% of players earned', { p: r.pct }))}</span>
        </div>`
      : '';

    return h('div', {
      class: `ach-row fx${instant ? ' fx-in' : ''} grade-${grade}${locked ? ' locked' : ''}`,
      html: `
        <span class="ach-icon">${src ? `<img src="${escapeHtml(src)}" alt="" decoding="async" loading="lazy">` : icon(secret ? 'eyeOff' : 'trophy')}</span>
        <div class="ach-col-main">
          <div class="ach-name">${escapeHtml(name)}</div>
          <div class="ach-tier-line">
            <img class="ach-tier-png" src="media/trophies/${grade}.png" alt="" decoding="async">
            <span>${escapeHtml(t(TIER_LABEL[grade]))}</span>
          </div>
          ${rarityHtml}
        </div>
        <div class="ach-col-date">${a.achieved && a.time ? `<span class="ach-date-ic">${icon('trophy')}</span><span>${escapeHtml(when)}</span>` : escapeHtml(when)}</div>
        <div class="ach-col-desc">${desc ? escapeHtml(desc) : ''}</div>`,
    });
  }

  function build(forceIndex = null) {
    const keep = forceIndex == null && vlist.currentItem ? vlist.currentItem.id : null;
    const all = data ? sorted(data.list) : [];
    paintHeader(all.length);
    const fallbackErr = !data
      ? t('Loading…')
      : data.total
        ? ''
        : (data.error && t(data.error)) || t(isEmuAchievementGame(g) ? 'No achievements found for this game.' : 'This game has no Steam achievements.');
    empty.textContent = fallbackErr;
    if (!all.length && data && data.total) {
      sideZone = true;
      vlist.setItems([], -1, { focus: false });
      sideNav.set(0);
    } else if (sideZone) {
      clearListFocus(sideNav);
      vlist.setItems(all, -1, { focus: false });
    } else {
      clearListFocus(sideNav);
      const at = forceIndex != null ? forceIndex : Math.max(0, all.findIndex((a) => a.id === keep));
      vlist.setItems(all, at, { focus: true });
    }
  }

  async function openToolMenu() {
    if (!data || !data.total) return sfx.bump();
    sfx.optionsOpen ? sfx.optionsOpen() : sfx.select();
    await filterPanel({
      anchor: toolBtn,
      rows: () => [
        {
          type: 'value',
          label: 'Sort by',
          value: () => SORTS.find((s) => s.value === sort).label,
          run: async (el) => {
            const choice = await optionsMenu({
              anchor: el,
              index: Math.max(0, SORTS.findIndex((s) => s.value === sort)),
              items: SORTS.map((s) => ({ label: t(s.label), value: s.value, checked: s.value === sort })),
            });
            if (!done && choice && choice.value !== sort) {
              sort = choice.value;
              build(0);
            }
          },
        },
        {
          type: 'value',
          label: 'Filter',
          value: () => FILTERS.find((f) => f.value === filter).label,
          run: async (el) => {
            const choice = await optionsMenu({
              anchor: el,
              index: Math.max(0, FILTERS.findIndex((f) => f.value === filter)),
              items: FILTERS.map((f) => ({ label: t(f.label), value: f.value, checked: f.value === filter })),
            });
            if (!done && choice && choice.value !== filter) {
              filter = choice.value;
              build(0);
            }
          },
        },
        {
          type: 'button',
          label: 'Reset Filters',
          disabled: () => filter === 'all' && sort === 'default',
          run: () => {
            filter = 'all';
            sort = 'default';
            build(0);
          },
        },
      ],
    });
    if (done) return;
    if (vlist.length) leaveSide(0);
  }

  async function pickSort() {
    if (!data || !data.total) return sfx.bump();
    sfx.optionsOpen ? sfx.optionsOpen() : sfx.select();
    const choice = await optionsMenu({
      title: t('Sort by'),
      anchor: toolBtn,
      side: 'right',
      index: Math.max(0, SORTS.findIndex((s) => s.value === sort)),
      items: SORTS.map((s) => ({ label: t(s.label), value: s.value, checked: s.value === sort })),
    });
    if (done || !choice) return;
    sort = choice.value;
    sideZone = false;
    clearListFocus(sideNav);
    build(0);
  }

  function close() {
    if (done) return;
    done = true;
    ctl.close();
  }

  const ctl = mountOverlay(root, (action) => {
    if (action === 'back') {
      sfx.back();
      close();
    } else if (sideZone) {
      if (action === 'right') {
        if (vlist.length) {
          sfx.move();
          leaveSide(0);
        } else sfx.bump();
      } else if (action === 'confirm') {
        openToolMenu();
      } else if (action === 'l1' || action === 'r1') {
        const idx = FILTERS.findIndex((f) => f.value === filter);
        setFilter(FILTERS[(idx + (action === 'r1' ? 1 : -1) + FILTERS.length) % FILTERS.length].value);
      } else if (action === 'options') {
        pickSort();
      } else {
        sfx.bump();
      }
    } else if (action === 'up' || action === 'down') {
      if (vlist.move(action === 'up' ? -1 : 1)) sfx.move();
      else sfx.bump();
    } else if (action === 'left') {
      if (data && data.total) {
        sfx.move();
        enterSide(0);
      } else sfx.bump();
    } else if (action === 'l1' || action === 'r1') {
      const idx = FILTERS.findIndex((f) => f.value === filter);
      setFilter(FILTERS[(idx + (action === 'r1' ? 1 : -1) + FILTERS.length) % FILTERS.length].value);
    } else if (action === 'options') {
      pickSort();
    } else if (action === 'confirm') {
      // PS5 trophy rows display full detail inline without a sub-view.
    } else {
      sfx.bump();
    }
    return true;
  }, {
    closeDelay: 340,
    onClose: () => {
      done = true;
      vlist.dispose();
      const under = [...document.querySelectorAll('.ach-overlay:not(.closing)')].filter((x) => x !== root).pop();
      if (under) {
        overlayLight.use(under);
      } else {
        document.body.classList.remove('ach-open');
        document.body.classList.add('ach-back');
        setTimeout(() => {
          if (!document.body.classList.contains('ach-open')) document.body.classList.remove('ach-back');
          overlayLight.release(root);
        }, 460);
      }
      if (typeof opts.onClose === 'function') opts.onClose();
    },
  });

  sfx.open();
  build();
  achievementsFor(g, { refresh: true, rarity: true }).then((d) => {
    if (done) return;
    if (d) data = d;
    else if (!data) {
      data = {
        total: 0,
        list: [],
        known: false,
        error: t(isEmuAchievementGame(g) ? 'No achievements found for this game.' : 'Steam couldn’t be asked about this game’s achievements.'),
      };
    }
    build();
  });
  return ctl;
}

/**
 * All Trophies screen (from Explore › Trophies): total counts across the library
 * and only games with >0% unlocked (>0 trophies), clicking a game opens its detail list.
 */
export function ps5TrophyLevel(summary) {
  const plat = summary?.platinum || 0;
  const gold = summary?.gold || 0;
  const silver = summary?.silver || 0;
  const bronze = summary?.bronze || 0;
  const pts = plat * 300 + gold * 90 + silver * 30 + bronze * 15;
  const brackets = [
    [1, 99, 60],
    [100, 199, 90],
    [200, 299, 450],
    [300, 399, 900],
    [400, 499, 1350],
    [500, 599, 1800],
    [600, 699, 2250],
    [700, 799, 2700],
    [800, 899, 3150],
    [900, 998, 3600],
  ];
  let level = 1;
  let rem = pts;
  let step = 60;
  for (const [start, end, cost] of brackets) {
    const span = (end - start + 1) * cost;
    if (rem < span) {
      level = start + Math.floor(rem / cost);
      rem = rem % cost;
      step = cost;
      break;
    }
    rem -= span;
    level = end + 1;
    step = cost;
  }
  if (level >= 999) {
    level = 999;
    rem = 1;
    step = 1;
  }
  const pct = level >= 999 ? 100 : Math.min(99, Math.floor((rem / step) * 100));
  let badge = 'Bronze1';
  if (level >= 999) badge = 'Plat';
  else if (level >= 900) badge = 'Plat1';
  else if (level >= 800) badge = 'Gold3';
  else if (level >= 700) badge = 'Gold2';
  else if (level >= 600) badge = 'Gold1';
  else if (level >= 500) badge = 'Silver3';
  else if (level >= 400) badge = 'Silver2';
  else if (level >= 300) badge = 'Silver1';
  else if (level >= 200) badge = 'Bronze3';
  else if (level >= 100) badge = 'Bronze2';
  return { level, pct, badge, pts };
}

export function openAllTrophies() {
  let sort = 'recent';
  let data = summaryCache;
  let done = false;
  let loading = !data;

  const SORTS = [
    { value: 'recent', label: 'Recently Earned' },
    { value: 'progress', label: 'Most Progress' },
    { value: 'name', label: 'Name' },
  ];

  const header = h('div', { class: 'ach-header all-tr-header' });
  const listEl = h('div', { class: 'ach-list all-tr-list' });
  const listWrap = h('div', { class: 'ach-list-wrap all-tr-wrap' }, listEl);
  const empty = h('div', { class: 'ach-empty' });
  const hints = h('div', { class: 'gal-hints ach-hints' });
  const el = h('div', { class: 'overlay sel-overlay ach-overlay all-tr-overlay' }, header, listWrap, empty, hints);
  overlayLight.use(el);

  const vlist = createVirtualList({
    listEl,
    listWrap,
    rowRem: 11.4,
    pitchRem: 11.4,
    makeEl: (entry, i) => {
      const g = findGame(entry.gameId);
      const art = g ? (artUrl(g, 'icon') || artUrl(g, 'grid') || artUrl(g, 'capsule') || artUrl(g, 'hero') || artUrl(g, 'banner')) : null;
      const platLabel = g ? (platformForGame(g)?.label || 'PC') : 'PC';
      const row = h('div', {
        class: 'ach-row all-tr-row fx',
        role: 'button',
        html: `
          <span class="ach-icon all-tr-art">${art ? `<img src="${escapeHtml(art)}" alt="" decoding="async" loading="lazy">` : icon('trophy')}</span>
          <span class="ach-col-main">
            <span class="ach-name">${escapeHtml(g ? g.name : '')}</span>
            <span class="all-tr-plat">${escapeHtml(platLabel)}</span>
          </span>
          <span class="all-tr-prog">
            <span class="all-tr-pct">${entry.percent}%</span>
            <span class="all-tr-bar"><i style="width:${entry.percent}%"></i></span>
          </span>
          <span class="all-tr-tiers">
            ${entry.platinum ? `<span class="all-tr-t"><img src="assets/trophies/Platinum.png" alt="" decoding="async"><b>${entry.platinum}</b></span>` : '<span class="all-tr-t all-tr-t-empty"></span>'}
            <span class="all-tr-t"><img src="assets/trophies/Gold.png" alt="" decoding="async"><b>${entry.gold}</b></span>
            <span class="all-tr-t"><img src="assets/trophies/Silver.png" alt="" decoding="async"><b>${entry.silver}</b></span>
            <span class="all-tr-t"><img src="assets/trophies/Bronze.png" alt="" decoding="async"><b>${entry.bronze}</b></span>
          </span>`,
        onmouseenter: () => {
          if (mouseActive()) vlist.set(i);
        },
        onclick: () => {
          if (!g) return;
          sfx.select();
          openAchievements(g);
        },
      });
      return row;
    },
  });

  listWrap.addEventListener('wheel', (e) => vlist.onWheel(e), { passive: true });

  function sortItems(items) {
    const out = items.slice();
    if (sort === 'progress') {
      out.sort((a, b) => (b.percent - a.percent) || (b.unlocked - a.unlocked));
    } else if (sort === 'name') {
      out.sort((a, b) => (findGame(a.gameId)?.name || '').localeCompare(findGame(b.gameId)?.name || ''));
    } else {
      out.sort((a, b) => (b.lastUnlocked - a.lastUnlocked) || (b.percent - a.percent) || (b.unlocked - a.unlocked));
    }
    return out;
  }

  function build(forceIndex = null) {
    const keepId = forceIndex == null && vlist.currentItem ? vlist.currentItem.gameId : null;
    const totalEarned = data?.totalEarned || 0;
    const plat = data?.platinum || 0;
    const gold = data?.gold || 0;
    const silver = data?.silver || 0;
    const bronze = data?.bronze || 0;
    const lvl = ps5TrophyLevel(data);
    const games = Array.isArray(data?.games) ? data.games.filter((x) => x.unlocked > 0 && x.total > 0 && findGame(x.gameId)) : [];

    header.innerHTML = `
      <div class="ach-head-left">
        <div class="ach-game-name all-tr-title">${escapeHtml(t('Trophies'))}</div>
      </div>
      <div class="ach-head-right all-tr-summary">
        <div class="all-tr-lvl">
          <img class="all-tr-lvl-badge" src="assets/trophies/badges/${lvl.badge}.png" alt="" decoding="async">
          <span class="all-tr-lvl-num">${lvl.level}</span>
        </div>
        <div class="all-tr-total-box">
          <span class="all-tr-total-lbl">${escapeHtml(t('Total'))}</span>
          <b class="all-tr-total-val ach-stat-earned">${totalEarned}</b>
        </div>
        <div class="all-tr-head-tiers">
          <span class="all-tr-head-tier"><img src="assets/trophies/Platinum.png" alt="" decoding="async"><b>${plat}</b></span>
          <span class="all-tr-head-tier"><img src="assets/trophies/Gold.png" alt="" decoding="async"><b>${gold}</b></span>
          <span class="all-tr-head-tier"><img src="assets/trophies/Silver.png" alt="" decoding="async"><b>${silver}</b></span>
          <span class="all-tr-head-tier"><img src="assets/trophies/Bronze.png" alt="" decoding="async"><b>${bronze}</b></span>
        </div>
      </div>`;

    if (!games.length) {
      empty.textContent = loading ? t('Loading trophies…') : t('No trophies unlocked yet.');
      empty.style.display = 'block';
      listWrap.style.display = 'none';
      vlist.setItems([], -1, { focus: false });
    } else {
      empty.style.display = 'none';
      listWrap.style.display = '';
      const ordered = sortItems(games);
      const at = forceIndex != null ? forceIndex : Math.max(0, ordered.findIndex((entry) => entry.gameId === keepId));
      vlist.setItems(ordered, at, { focus: true });
    }

    renderHints(hints, [
      ['confirm', 'View'],
      ['options', 'Sort by'],
      ['y', 'Refresh'],
      ['back', 'Back'],
    ]);
  }

  async function pickSort() {
    sfx.optionsOpen ? sfx.optionsOpen() : sfx.select();
    const picked = await optionsMenu({
      title: 'Sort by',
      anchor: null,
      items: SORTS.map((s) => ({
        value: s.value,
        label: s.label,
        badge: s.value === sort ? '✓' : '',
        run: () => s.value,
      })),
    });
    if (done) return;
    if (picked) {
      sort = picked;
      build(0);
    }
  }

  function reload(force = false) {
    loading = true;
    if (!data) build();
    trophySummary({ refresh: force }).then((d) => {
      if (done) return;
      loading = false;
      if (d) data = d;
      build();
    });
  }

  document.body.classList.add('ach-open');
  const ctl = mountOverlay(el, (action) => {
    if (action === 'back') {
      sfx.back();
      ctl.close();
      return true;
    }
    if (action === 'options') {
      pickSort();
      return true;
    }
    if (action === 'y') {
      sfx.select();
      reload(true);
      return true;
    }
    if (action === 'up' || action === 'down') {
      if (vlist.move(action === 'up' ? -1 : 1)) sfx.move();
      else sfx.bump();
    } else if (action === 'confirm') {
      const item = vlist.currentItem;
      const g = item && findGame(item.gameId);
      if (g) {
        sfx.select();
        openAchievements(g);
      }
    } else {
      sfx.bump();
    }
    return true;
  }, {
    closeDelay: 340,
    onClose: () => {
      done = true;
      vlist.dispose();
      const under = [...document.querySelectorAll('.ach-overlay:not(.closing)')].filter((x) => x !== el).pop();
      if (under) {
        overlayLight.use(under);
      } else {
        document.body.classList.remove('ach-open');
        document.body.classList.add('ach-back');
        setTimeout(() => {
          if (!document.body.classList.contains('ach-open')) document.body.classList.remove('ach-back');
          overlayLight.release(el);
        }, 460);
      }
    },
  });

  sfx.open();
  build();
  reload(false);
  return ctl;
}

/** Whether the game can have achievements to show (Steam, RPCS3/shadPS4 local trophies, or RetroAchievements). */
export function hasAchievements(g) {
  const id = keyOf(g);
  if (!id || !api.achievements) return false;
  const c = cache.get(id);
  if (isEmuAchievementGame(g)) {
    // Hide the Home box / hub card once checked if the game had no achievements at all.
    return !(c && !c.total);
  }
  // Not from Steam, and Steam had no progress of yours for it when asked.
  return !(g.source !== 'steam' && c && !c.known);
}

/**
 * PS5 1:1 Expanded Trophy Detail Card:
 * Anchored in the exact top-right position of the trophy pop-up, unfolding
 * downward in place while the compact toast fades out, revealing the
 * description, official PS5 rarity icon + %, Total Trophy Progress with game
 * cover, and the crisp white PS5 "View Trophies" button that opens the
 * redesigned 1:1 Trophies screen.
 */
export function openTrophyDetail(info = {}) {
  const isOverlayWin = document.documentElement.classList.contains('overlay-mode');
  const game =
    (info.gameId && findGame(info.gameId)) ||
    (info.appId &&
      state.games &&
      state.games.find((x) => String(x.steamAppId) === String(info.appId) || `game:${x.id}` === String(info.appId))) ||
    null;
  const cached = game ? cachedAchievements(game) : null;
  const grade = info.complete ? 'platinum' : trophyGrade(info);
  const imgSrc = iconSrc(info.image);
  const gameCover =
    info.art ||
    (game && (artUrl(game, 'grid') || artUrl(game, 'capsule') || artUrl(game, 'banner') || artUrl(game, 'icon'))) ||
    null;
  const pct =
    typeof info.percent === 'number'
      ? info.percent
      : cached && cached.known
        ? cached.percent
        : info.complete
          ? 100
          : 0;
  const rar = typeof info.rarity === 'number' ? rarityInfo(info.rarity) : null;

  const btn = h('button', {
    class: 'td-btn fx',
    text: t('View Trophies'),
  });

  const inner = h(
    'div',
    { class: 'td-inner' },
    h('div', {
      class: 'td-head',
      html: `
        <div class="td-art${imgSrc ? '' : ' fallback'}">${imgSrc ? `<img src="${escapeHtml(imgSrc)}" alt="">` : trophyImg(grade)}</div>
        <div class="td-title-row">
          ${trophyImg(grade, 'tt-cup')}
          <span class="td-name">${escapeHtml(info.name || info.body || t('Trophy'))}</span>
        </div>`,
    }),
    info.desc ? h('div', { class: 'td-desc', text: info.desc }) : null,
    rar
      ? h('div', {
          class: 'td-rarity',
          html: `<img class="td-rarity-png" src="media/trophies/${rar.icon}" alt="" decoding="async"><span>${escapeHtml(t(rar.label))} ${rar.pct}%</span>`,
        })
      : null,
    h('div', {
      class: 'td-prog',
      html: `
        <div class="td-prog-label">${escapeHtml(t('Total Trophy Progress'))}</div>
        <div class="td-prog-row">
          <div class="td-game-art">${gameCover ? `<img src="${escapeHtml(gameCover)}" alt="">` : icon('gamepad')}</div>
          <span class="td-pct">${pct} %</span>
        </div>`,
    }),
    btn
  );

  const img = inner.querySelector('.td-art img');
  if (img) {
    img.addEventListener('error', () => {
      img.parentElement.classList.add('fallback');
      img.parentElement.innerHTML = trophyImg(grade);
    });
  }

  const card = h('div', { class: `td-card grade-${grade}${info.anchorRect ? ' morphing' : ''}` }, inner);

  if (info.anchorRect) {
    card.style.top = `${info.anchorRect.top}px`;
    card.style.right = `${Math.max(0, window.innerWidth - info.anchorRect.right)}px`;
    card.style.width = `${info.anchorRect.width}px`;
  }

  let ghost = null;
  if (info.anchorRect && info.compactHtml) {
    ghost = h('div', { class: 'td-ghost', html: info.compactHtml });
    ghost.style.height = `${info.anchorRect.height}px`;
    card.append(ghost);
  }

  const root = h('div', { class: 'overlay td-overlay' }, card);
  let navigated = false;
  let focusTimer = 0;

  const openList = () => {
    sfx.select();
    if (typeof info.onViewTrophies === 'function') {
      navigated = true;
      ctl.close();
      info.onViewTrophies();
      return;
    }
    if (isOverlayWin && api.overlayNavigate) {
      navigated = true;
      ctl.close();
      api.overlayNavigate({ view: 'achievements', params: { gameId: info.gameId || null, appId: info.appId || null } });
      return;
    }
    ctl.close();
    const target = game || (state.games || []).find((x) => hasAchievements(x));
    if (target) setTimeout(() => openAchievements(target), 120);
    else setTimeout(() => openAllTrophies(), 120);
  };

  btn.addEventListener('click', (e) => {
    e.stopPropagation();
    openList();
  });
  root.addEventListener('click', (e) => {
    if (e.target === root) {
      sfx.back();
      ctl.close();
    }
  });

  const ctl = mountOverlay(
    root,
    (action) => {
      if (action === 'confirm') openList();
      else if (action === 'back' || action === 'guide') {
        sfx.back();
        ctl.close();
      } else sfx.bump();
      return true;
    },
    {
      closeDelay: 260,
      onClose: () => {
        clearTimeout(focusTimer);
        if (!navigated && typeof info.onClose === 'function') info.onClose();
      },
    }
  );

  if (!document.body.classList.contains('reduce-motion')) {
    const fullHeight = card.offsetHeight;
    const startHeight = info.anchorRect ? info.anchorRect.height : Math.min(108, fullHeight * 0.25);
    card.animate(
      [{ height: `${startHeight}px` }, { height: `${fullHeight}px` }],
      { duration: 220, easing: 'cubic-bezier(0.22, 0.8, 0.28, 1)', fill: 'none' }
    );
    if (ghost) {
      const gAnim = ghost.animate([{ opacity: 1 }, { opacity: 0 }], { duration: 130, easing: 'linear', fill: 'forwards' });
      gAnim.onfinish = () => ghost.remove();
      setTimeout(() => ghost && ghost.remove(), 180);
    }
    inner.animate(
      [{ opacity: 0 }, { opacity: 1 }],
      { duration: 150, delay: 220, easing: 'ease-out', fill: 'backwards' }
    );
    focusTimer = setTimeout(() => {
      if (!ctl.closed) btn.classList.add('focused');
    }, 480);
  } else {
    if (ghost) ghost.remove();
    btn.classList.add('focused');
  }

  sfx.open();
  return ctl;
}
