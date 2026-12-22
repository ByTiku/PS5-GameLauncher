// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Aris — https://github.com/arisqz/PS5-GameLauncher

// Notification pop-ups (top-right), PS5 1:1 trophy pop-ups (using official PS5
// trophy PNGs + Platinum emergence sequence) with sequential queue and in-place
// morphing into the expanded PS5 trophy card, plus scan progress.

import { h, escapeHtml } from '../util.js';
import { icon, ps5Icon, psButtonMark, trophyImg } from '../icons.js';
import { batteryIcon, powerLabel } from '../dualsense.js';
import { on, state, api, artUrl } from '../state.js';
import { sfx } from '../sound.js';
import { t } from '../i18n.js';

const box = document.getElementById('toasts');

const DURATIONS = { short: 3000, default: 5000, long: 8000, xlong: 20000 };
const TEMPLATE_A = new Set(['controller', 'capture', 'downloads', 'library']);

let breeze = null;
function easing() {
  if (breeze === null) {
    breeze = getComputedStyle(document.documentElement).getPropertyValue('--ps5-breeze').trim() || 'ease-out';
    try {
      document.createElement('div').animate([{ opacity: 0 }, { opacity: 1 }], { duration: 1, easing: breeze }).cancel();
    } catch {
      breeze = 'ease-out';
    }
  }
  return breeze;
}

function mount(card, { duringSetup = false, last = false, beforeMeasure = null } = {}) {
  const slot = h('div', { class: `toast-slot${duringSetup ? ' during-setup' : ''}` }, card);
  if (last) box.append(slot);
  else box.prepend(slot);
  if (beforeMeasure) beforeMeasure(card);
  const height = slot.offsetHeight;
  slot.animate([{ height: '0px' }, { height: `${height}px` }], { duration: 360, easing: easing() });
  requestAnimationFrame(() => requestAnimationFrame(() => !slot.classList.contains('leaving') && card.classList.add('in')));
  return slot;
}

function unmount(slot) {
  if (!slot.isConnected || slot.classList.contains('leaving')) return;
  slot.classList.add('leaving');
  const card = slot.firstElementChild;
  card.classList.remove('in');
  card.classList.add('out');
  const height = slot.offsetHeight;
  const a = slot.animate([{ height: `${height}px` }, { height: '0px' }], { duration: 360, delay: 200, easing: easing(), fill: 'forwards' });
  const gone = () => slot.remove();
  a.onfinish = gone;
  setTimeout(gone, 700);
}

function gameArt(id) {
  const g = id && state.games && state.games.find((x) => x.id === id);
  if (!g) return null;
  return artUrl(g, 'grid') || artUrl(g, 'capsule') || artUrl(g, 'banner') || artUrl(g, 'hero') || artUrl(g, 'icon');
}

function iconHtml({ ic, image, art, kind }) {
  if (art) return `<div class="toast-icon ti-title">${icon('gamepad')}<img src="${escapeHtml(art)}" alt=""></div>`;
  if (image) {
    const shape = kind === 'capture' ? 'ti-landscape' : kind === 'discord' ? 'ti-circle' : 'ti-square';
    const src = window.appUrl ? window.appUrl(image) : image;
    return `<div class="toast-icon ti-url ${shape}"><img src="${escapeHtml(src)}" alt=""></div>`;
  }
  return `<div class="toast-icon ti-glyph">${icon(ic)}</div>`;
}

/* ------------------------------------------------------------------ */
/* PS5 Trophy Pop-Up (1:1 layout + Platinum animated stage + queue)   */
/* ------------------------------------------------------------------ */

// Matches vi-custom's exact rarity tiers (< 15% gold, < 45% silver, else bronze).
function resolveGrade({ grade, complete, rarity }) {
  const g = grade ? String(grade).toLowerCase() : '';
  if (['bronze', 'silver', 'gold', 'platinum'].includes(g)) return g;
  if (complete) return 'platinum';
  if (typeof rarity === 'number' && Number.isFinite(rarity)) {
    if (rarity < 15) return 'gold';
    if (rarity < 45) return 'silver';
  }
  return 'bronze';
}

const trophyQueue = [];
let activeTrophy = null;

/** Whether a trophy notification is currently visible on screen. */
export function hasActiveTrophyToast() {
  return !!activeTrophy;
}

/**
 * Morphs the currently visible trophy pop-up in place (top-right) into the
 * PS5 1:1 expanded trophy detail card, matching the exact PS5 frame sequence.
 */
export function openActiveTrophyToast(opts = {}) {
  if (!activeTrophy) return null;
  const { data, card, dismiss } = activeTrophy;
  const r = card && card.isConnected ? card.getBoundingClientRect() : null;
  const anchorRect = r && r.width > 0 && r.height > 0 ? { top: r.top, right: r.right, width: r.width, height: r.height } : null;
  const compactHtml = card ? card.innerHTML : '';
  dismiss({ instant: true });
  return import('./achievements.js')
    .then((m) => (m.openTrophyDetail ? m.openTrophyDetail({ ...data, ...opts, anchorRect, compactHtml }) : null))
    .catch(() => null);
}

function drainTrophyQueue() {
  if (activeTrophy || !trophyQueue.length) return;
  const item = trophyQueue.shift();
  showTrophyNow(item);
}

function showTrophyNow(opts) {
  const grade = resolveGrade(opts);
  const isPlatinum = grade === 'platinum' || !!opts.complete;
  const trophyName = opts.body || opts.title || '';
  const subtitle = t('Trophy earned!');
  const imgSrc = opts.image ? (window.appUrl ? window.appUrl(opts.image) : opts.image) : null;
  const dur = isPlatinum ? Math.max(opts.duration || DURATIONS.default, 6800) : opts.duration || DURATIONS.default;

  const detailData = {
    name: trophyName,
    desc: opts.desc || '',
    grade,
    rarity: opts.rarity ?? null,
    image: opts.image || null,
    art: opts.art || gameArt(opts.gameId),
    gameId: opts.gameId || null,
    gameName: opts.title || '',
    appId: opts.appId || null,
    achievementId: opts.achievementId || null,
    percent: typeof opts.percent === 'number' ? opts.percent : null,
    unlocked: typeof opts.unlocked === 'number' ? opts.unlocked : null,
    total: typeof opts.total === 'number' ? opts.total : null,
    complete: isPlatinum,
  };

  // Official PS5 Platinum left-slot emergence stage using real Platinum.png:
  // 1) Horizontal glowing portal disc expands at the base (0.28-0.78s)
  // 2) Real PS5 Platinum trophy PNG rises smoothly out of the portal (0.34-1.22s)
  // 3) Twin intersecting diagonal light arcs + crystalline star sparks (0.68-1.45s)
  // 4) Bright white-silver bloom flash settles the icon (1.52-2.10s)
  const leftHtml = isPlatinum
    ? `<div class="toast-trophy-art plat-stage">
        <span class="plat-portal"></span>
        <span class="plat-orbit plat-orbit-a"></span>
        <span class="plat-orbit plat-orbit-b"></span>
        <span class="plat-sparks"><i></i><i></i><i></i><i></i><i></i><i></i><i></i><i></i></span>
        <span class="plat-cup-wrap">${trophyImg('platinum', 'plat-hero-cup')}</span>
        <span class="plat-bloom"></span>
      </div>`
    : imgSrc
      ? `<div class="toast-trophy-art"><img src="${escapeHtml(imgSrc)}" alt=""></div>`
      : `<div class="toast-trophy-art fallback">${trophyImg(grade)}</div>`;

  const titleHtml = isPlatinum
    ? `<div class="toast-trophy-title plat-title"><span>${escapeHtml(trophyName)}</span></div>`
    : `<div class="toast-trophy-title">${trophyImg(grade, 'tt-cup')}<span>${escapeHtml(trophyName)}</span></div>`;

  const card = h('div', {
    class: `toast toast-trophy grade-${grade} interactive`,
    title: t('View Trophies'),
    html: `
      ${leftHtml}
      <div class="toast-text">
        ${titleHtml}
        <div class="toast-sub">${escapeHtml(subtitle)}</div>
      </div>
      <div class="toast-ps">${psButtonMark()}</div>`,
  });

  if (!isPlatinum) {
    const img = card.querySelector('.toast-trophy-art img');
    if (img) {
      img.addEventListener('error', () => {
        img.parentElement.classList.add('fallback');
        img.parentElement.innerHTML = trophyImg(grade);
      });
    }
  }

  const slot = mount(card, { duringSetup: !!opts.duringSetup });

  let finished = false;
  let timer = 0;
  const dismiss = ({ instant = false } = {}) => {
    if (finished) return;
    finished = true;
    clearTimeout(timer);
    if (activeTrophy && activeTrophy.slot === slot) activeTrophy = null;
    if (instant) {
      slot.remove();
    } else {
      unmount(slot);
      setTimeout(drainTrophyQueue, 560);
    }
  };

  activeTrophy = { data: detailData, card, slot, dismiss };

  card.addEventListener('click', (e) => {
    e.stopPropagation();
    sfx.select();
    openActiveTrophyToast();
  });

  if (opts.sound !== false) sfx.trophy(isPlatinum);
  setTimeout(() => card.isConnected && card.classList.add('ring'), 300);
  timer = setTimeout(() => dismiss(), dur);
  return card;
}

export function toast({
  title,
  body = '',
  desc = '',
  icon: ic = 'bell',
  image = null,
  art = null,
  gameId = null,
  appId = null,
  achievementId = null,
  grade = null,
  rarity = null,
  percent = null,
  unlocked = null,
  total = null,
  template = null,
  interactive = null,
  duration = DURATIONS.default,
  sound = true,
  preview = true,
  kind = 'system',
  error = false,
  complete = false,
  duringSetup = false,
  url = null,
}) {
  if (kind === 'trophy') {
    trophyQueue.push({
      title,
      body: preview ? body : t('Trophy'),
      desc: preview ? desc : '',
      image,
      art: art || gameArt(gameId),
      gameId,
      appId,
      achievementId,
      grade,
      rarity,
      percent,
      unlocked,
      total,
      duration,
      sound,
      complete,
      duringSetup,
    });
    drainTrophyQueue();
    return null;
  }

  if (!preview) body = '';
  art = art || gameArt(gameId);
  let tpl = template === 'A' || template === 'B' ? template : TEMPLATE_A.has(kind) ? 'A' : 'B';
  let msg = body;
  let sub = title;
  if (!body) {
    tpl = 'A';
    msg = title;
    sub = '';
  } else if (tpl === 'A') {
    msg = title;
    sub = body;
  }
  const msgHtml = `<div class="toast-msg">${escapeHtml(t(msg))}</div>`;
  const subHtml = sub ? `<div class="toast-sub">${escapeHtml(t(sub))}</div>` : '';
  const ps = interactive === null ? kind === 'discord' : !!interactive;
  const card = h('div', {
    class: `toast tpl-${tpl}${ps ? ' interactive' : ''}`,
    style: url ? { cursor: 'pointer', pointerEvents: 'auto' } : undefined,
    onclick: url ? () => api.openExternal(url) : undefined,
    html: `
      ${iconHtml({ ic, image, art, kind })}
      <div class="toast-text">${tpl === 'A' ? msgHtml + subHtml : subHtml + msgHtml}</div>
      ${ps ? `<div class="toast-ps">${psButtonMark()}</div>` : ''}`,
  });
  const img = card.querySelector('.toast-icon img');
  if (img) {
    img.addEventListener('error', () => {
      if (img.parentElement.classList.contains('ti-title')) img.remove();
      else img.parentElement.outerHTML = iconHtml({ ic, kind });
    });
  }
  const slot = mount(card, {
    duringSetup,
    beforeMeasure:
      tpl === 'A'
        ? () => {
            const m = card.querySelector('.toast-msg');
            const lines = Math.round(m.offsetHeight / (parseFloat(getComputedStyle(m).lineHeight) || 1));
            const s = card.querySelector('.toast-sub');
            if (s) s.style.webkitLineClamp = String(Math.max(1, Math.min(2, 3 - lines)));
            else if (lines <= 1) card.classList.add('one');
          }
        : null,
  });
  if (sound) error ? sfx.toastError() : ps ? sfx.toastAction() : sfx.notify();
  if (ps) setTimeout(() => card.classList.add('ring'), 300);
  setTimeout(() => unmount(slot), duration);
  [...box.querySelectorAll('.toast-slot:not(.leaving):not(.progress)')].slice(4).forEach((s) => s.remove());
  return card;
}

export function padStatus() {
  const s = state.settings;
  if (s.notifPopups === false || !s.setupDone) return false;
  const pads = state.dualsense.filter((d) => typeof d.battery === 'number' || d.power === 'full');
  if (!pads.length) return false;
  const view = document.querySelector('.home-view');
  if (!view || !view.offsetWidth) return false;
  const batGlyph = (p) => ps5Icon(batteryIcon(p)) || icon('gamepad');
  const dev = (p) => `<div class="pad-pop-dev"><span><span class="pad-pop-pad">${ps5Icon('qmPad') || icon('gamepad')}</span><span class="pad-pop-bat">${batGlyph(p)}</span></span></div>`;
  const lines = [];
  for (let i = 0; i < pads.length; i += 5) lines.push(pads.slice(i, i + 5));
  const tip = pads.map((p) => (typeof p.battery === 'number' ? `${p.battery}% · ${t(powerLabel(p))}` : t(powerLabel(p)))).join('\n');
  const el = h('div', {
    class: `pad-pop${lines.length > 1 ? ' multi' : ''}${lines.some((l) => l.length === 5) ? ' full' : ''}`,
    title: tip,
    html: lines.map((l) => `<div class="pad-pop-line">${l.map(dev).join('')}</div>`).join(''),
  });
  const slot = mount(el);
  sfx.notify();
  setTimeout(() => unmount(slot), DURATIONS[s.notifDuration] || DURATIONS.default);
  return true;
}

let progressSlot = null;
let progressHeld = true;

export function holdProgress() {
  progressHeld = true;
  if (progressSlot) {
    progressSlot.remove();
    progressSlot = null;
  }
}

export function releaseProgress() {
  progressHeld = false;
  if (state.scan && state.scan.active) renderProgress(state.scan);
}

function renderProgress(p) {
  if (progressHeld) return;
  if (!p || !p.active) {
    if (progressSlot) {
      unmount(progressSlot);
      progressSlot = null;
    }
    return;
  }
  if (!progressSlot) {
    const card = h('div', {
      class: 'toast tpl-A progress-toast',
      html: `
        <div class="toast-icon ti-glyph spin-ic">${icon('refresh')}</div>
        <div class="toast-text">
          <div class="toast-msg">${t('Updating library')}</div>
          <div class="toast-sub"></div>
          <div class="toast-bar"><i></i></div>
        </div>`,
    });
    progressSlot = mount(card, { last: true });
    progressSlot.classList.add('progress');
  }
  const card = progressSlot.firstElementChild;
  card.querySelector('.toast-sub').textContent = t(p.label || '');
  const bar = card.querySelector('.toast-bar');
  if (p.total) {
    bar.classList.remove('indeterminate');
    bar.querySelector('i').style.width = `${Math.round((p.current / p.total) * 100)}%`;
  } else {
    bar.classList.add('indeterminate');
  }
}

export function popupFor(n) {
  const s = state.settings;
  if (s.notifPopups === false) return null;
  const rule = s[`notif_${n.kind || 'system'}`] || 'always';
  const inGame = state.running.size > 0;
  if (rule === 'never' || (rule === 'notInGame' && inGame)) return null;
  return { ...n, duration: DURATIONS[s.notifDuration] || DURATIONS.default, preview: s.notifPreview !== false };
}

const overlayTrophyQueue = [];
let overlayTrophyBusy = false;

function pumpOverlayTrophies() {
  if (overlayTrophyBusy || !overlayTrophyQueue.length) return;
  overlayTrophyBusy = true;
  const payload = overlayTrophyQueue.shift();
  const wait = (payload.duration || 5000) + 650;
  api.popupInGame(payload).catch(() => {});
  setTimeout(() => {
    overlayTrophyBusy = false;
    pumpOverlayTrophies();
  }, wait);
}

on('toast', (n) => {
  const p = popupFor(n);
  if (!p) return;
  const launcherInFront = state.window.focused !== false && document.visibilityState === 'visible';
  if (!launcherInFront && state.running.size > 0 && state.settings.overlay !== false && api.popupInGame) {
    const isPlat = p.grade === 'platinum' || !!p.complete;
    const dur = p.kind === 'trophy' && isPlat ? Math.max(p.duration || 5000, 6800) : p.duration;
    const payload = {
      title: t(p.title),
      body: p.preview ? t(p.body || '') : '',
      desc: p.preview ? p.desc || '' : '',
      icon: p.icon,
      image: p.image || null,
      art: p.art || gameArt(p.gameId),
      gameId: p.gameId || null,
      appId: p.appId || null,
      achievementId: p.achievementId || null,
      grade: p.grade || null,
      rarity: p.rarity ?? null,
      percent: typeof p.percent === 'number' ? p.percent : null,
      unlocked: typeof p.unlocked === 'number' ? p.unlocked : null,
      total: typeof p.total === 'number' ? p.total : null,
      template: p.template || null,
      interactive: p.interactive ?? null,
      error: !!p.error,
      complete: !!p.complete,
      duration: dur,
      kind: p.kind,
    };
    if (p.kind === 'trophy') {
      overlayTrophyQueue.push(payload);
      pumpOverlayTrophies();
    } else {
      api.popupInGame(payload).catch(() => {});
    }
    return;
  }
  toast(p);
});
on('scan', (p) => renderProgress(p));

export function initToasts() {
  if (state.scan.active) renderProgress(state.scan);
}
