import { h, escapeHtml } from './util.js';
import { state, on, loadState, api } from './state.js';
import { setLanguage, language, t } from './i18n.js';
import { configureSound, unlockAudio, sfx } from './sound.js';
import { topOverlay, FocusList } from './ui/overlay.js';
import { optionsMenu, confirmDialog } from './ui/dialogs.js';
import { watchFocusRings } from './ui/focusfx.js';
import { browseFiles } from './ui/filebrowser.js';
import { renderHints } from './ui/glyphs.js';
import { setHandler, setGamepadPolling, externalAction, mouseActive } from './input.js';

const SPEEDS = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];
const ASPECTS = [
  { value: 'auto', label: 'Original' },
  { value: '16:9', label: '16:9' },
  { value: '21:9', label: '21:9 Cinema' },
  { value: '4:3', label: '4:3' },
  { value: 'fill', label: 'Zoom / Fill' },
];

const SVG = {
  play: '<svg viewBox="0 0 24 24" fill="currentColor"><path d="M7 4.5v15a.8.8 0 0 0 1.2.7l12-7.5a.8.8 0 0 0 0-1.4l-12-7.5A.8.8 0 0 0 7 4.5z"/></svg>',
  pause: '<svg viewBox="0 0 24 24" fill="currentColor"><rect x="6" y="4" width="4.2" height="16" rx="1.2"/><rect x="13.8" y="4" width="4.2" height="16" rx="1.2"/></svg>',
  prev: '<svg viewBox="0 0 24 24" fill="currentColor"><rect x="4" y="5" width="2.5" height="14" rx="1"/><path d="M19 5.5v13L9 12z"/></svg>',
  next: '<svg viewBox="0 0 24 24" fill="currentColor"><rect x="17.5" y="5" width="2.5" height="14" rx="1"/><path d="M5 5.5v13L15 12z"/></svg>',
  rew: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M11 19l-7-7 7-7M20 19l-7-7 7-7"/></svg>',
  fwd: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M13 5l7 7-7 7M4 5l7 7-7 7"/></svg>',
  audio: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M9 18V5l12-2v13"/><circle cx="6" cy="18" r="3"/><circle cx="18" cy="16" r="3"/></svg>',
  sub: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="4" width="20" height="16" rx="2.5"/><path d="M6 12h4M14 12h4M6 16h8M17 16h1"/></svg>',
  tune: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M4 6h16M4 12h16M4 18h16"/><circle cx="9" cy="6" r="2" fill="currentColor"/><circle cx="15" cy="12" r="2" fill="currentColor"/><circle cx="11" cy="18" r="2" fill="currentColor"/></svg>',
  vol: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M11 5L6 9H2v6h4l5 4z"/><path d="M15.5 8.5a5 5 0 0 1 0 7M19 5a10 10 0 0 1 0 14"/></svg>',
  mute: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M11 5L6 9H2v6h4l5 4z"/><path d="m22 9-6 6M16 9l6 6"/></svg>',
  close: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round"><path d="M18 6 6 18M6 6l12 12"/></svg>',
};

function fmtTime(sec) {
  if (!Number.isFinite(sec) || sec < 0) return '0:00';
  const s = Math.floor(sec);
  const h0 = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const rem = s % 60;
  if (h0 > 0) return `${h0}:${String(m).padStart(2, '0')}:${String(rem).padStart(2, '0')}`;
  return `${m}:${String(rem).padStart(2, '0')}`;
}

function trackLabel(tr, idx) {
  const parts = [`#${tr.id || idx + 1}`];
  if (tr.lang) parts.push(tr.lang.toUpperCase());
  if (tr.title) parts.push(tr.title);
  if (tr.codec) parts.push(tr.codec.toUpperCase());
  if (tr['demux-channel-count']) parts.push(`${tr['demux-channel-count']}ch`);
  if (tr.external) parts.push(t('External'));
  return parts.join(' · ');
}

async function init() {
  try {
    await loadState();
    setLanguage(state.settings.language || 'auto');
    document.documentElement.style.setProperty('--ui-scale', String((state.settings.uiScale || 100) / 100));
    document.documentElement.classList.toggle('font-sst', state.settings.font === 'sst');
    configureSound(state.settings);
  } catch (err) {
    console.error('[media-osd] loadState failed', err);
  }
  watchFocusRings();
  // Controller input comes natively from syshelper via controller.rs -> pad:action (same as overlay.js).
  setGamepadPolling(false);
  document.addEventListener('pointerdown', unlockAudio, { passive: true });
  document.addEventListener('keydown', unlockAudio, { passive: true });

  const rootEl = document.getElementById('osd-root');
  let cur = {
    active: false,
    title: '',
    path: '',
    pos: 0,
    duration: 0,
    paused: false,
    eof: false,
    buffering: false,
    volume: 100,
    muted: false,
    speed: 1,
    aspect: 'auto',
    tracks: [],
    playlistCount: 1,
    playlistIndex: 0,
    error: '',
  };

  let visible = true;
  let hideTimer = 0;
  let flashTimer = 0;
  let dragging = false;
  let menuBusy = false;

  const topBar = h('div', { class: 'osd-top' },
    h('div', { class: 'osd-title-col' },
      h('div', { class: 'osd-title', id: 'osd-title' }),
      h('div', { class: 'osd-specs', id: 'osd-specs' })
    ),
    h('div', { class: 'osd-top-right' },
      h('span', { class: 'osd-plist', id: 'osd-plist' }),
      h('span', { class: 'osd-clock', id: 'osd-clock' })
    )
  );

  const flashEl = h('div', { class: 'osd-flash' });

  const curTimeEl = h('span', { class: 'osd-time', text: '0:00' });
  const durTimeEl = h('span', { class: 'osd-time right', text: '0:00' });
  const barFill = h('div', { class: 'osd-bar-fill' });
  const barThumb = h('div', { class: 'osd-bar-thumb' });
  const barTrack = h('div', { class: 'osd-bar-track' }, barFill, barThumb);
  const barWrap = h('div', { class: 'osd-timeline' }, curTimeEl, barTrack, durTimeEl);

  const btnDefs = [
    { key: 'prev', label: t('Previous'), icon: SVG.prev, run: () => cmd('prev') },
    { key: 'rew', label: '-10s', icon: SVG.rew, run: () => { cmd('seekRel', -10); showFlash('-10s'); } },
    { key: 'play', label: t('Play / Pause'), icon: SVG.pause, primary: true, run: () => cmd('togglePause') },
    { key: 'fwd', label: '+10s', icon: SVG.fwd, run: () => { cmd('seekRel', 10); showFlash('+10s'); } },
    { key: 'next', label: t('Next'), icon: SVG.next, run: () => cmd('next') },
    { key: 'audio', label: t('Audio'), icon: SVG.audio, run: () => pickAudio() },
    { key: 'sub', label: t('Subtitles'), icon: SVG.sub, run: () => pickSub() },
    { key: 'tune', label: t('Settings'), icon: SVG.tune, run: () => pickSettings() },
    { key: 'vol', label: '100%', icon: SVG.vol, run: () => pickVolume() },
    { key: 'close', label: t('Exit'), icon: SVG.close, run: () => exitPlayer() },
  ];

  const btnEls = btnDefs.map((b, i) => {
    const el = h('button', {
      class: `osd-btn fx${b.primary ? ' primary' : ''}`,
      title: b.label,
      html: `<span class="osd-btn-ic">${b.icon}</span><span class="osd-btn-lbl">${escapeHtml(b.label)}</span>`,
      onclick: () => {
        wake();
        nav.set(i);
        b.run();
      },
      onmouseenter: () => mouseActive() && nav.set(i),
    });
    return el;
  });

  const btnRow = h('div', { class: 'osd-btns' }, ...btnEls);
  const hintsBar = h('div', { class: 'osd-hints' });
  const dock = h('div', { class: 'osd-dock' }, barWrap, btnRow, hintsBar);
  const backdrop = h('div', { class: 'osd-backdrop' });
  const eofCard = h('div', { class: 'osd-eof hidden' });

  rootEl.append(backdrop, topBar, flashEl, eofCard, dock);

  const nav = new FocusList(btnEls, { index: 2 });
  let eofNav = null;
  let eofActions = [];

  function drawHints() {
    renderHints(hintsBar, [
      ['confirm', 'Play / Pause'],
      ['l1', '-10s'],
      ['r1', '+10s'],
      ['l2', 'Previous'],
      ['r2', 'Next'],
      ['x', 'Subtitles'],
      ['select', 'Audio Track'],
      ['y', 'OSD'],
      ['options', 'Settings'],
      ['back', 'Exit'],
    ]);
  }
  drawHints();
  on('device', drawHints);

  function updateClock() {
    const cl = document.getElementById('osd-clock');
    if (cl) {
      cl.textContent = new Date().toLocaleTimeString(language(), {
        hour: 'numeric',
        minute: '2-digit',
        hour12: !state.settings.clock24,
      });
    }
  }
  updateClock();
  setInterval(updateClock, 5000);

  function wake(keepOpen = false) {
    if (!visible) {
      visible = true;
      rootEl.classList.remove('osd-hidden');
    }
    clearTimeout(hideTimer);
    if (!keepOpen && !cur.paused && !cur.eof && !menuBusy) {
      hideTimer = setTimeout(() => {
        if (!cur.paused && !cur.eof && !menuBusy && !dragging) {
          visible = false;
          rootEl.classList.add('osd-hidden');
        }
      }, 3600);
    }
  }

  function showFlash(text) {
    flashEl.textContent = text;
    flashEl.classList.add('show');
    clearTimeout(flashTimer);
    flashTimer = setTimeout(() => flashEl.classList.remove('show'), 900);
  }

  async function cmd(action, arg) {
    try {
      const s = await api.mpvCmd(action, arg);
      if (s) applyState(s);
    } catch {}
  }

  async function exitPlayer() {
    sfx.back();
    await api.mpvClose().catch(() => {});
  }

  let confirmingExit = false;
  async function confirmExit() {
    if (confirmingExit) return;
    confirmingExit = true;
    wake(true);
    sfx.back();
    try {
      const ok = await confirmDialog({
        title: 'Exit Media Player?',
        message: 'Playback will stop and progress will be saved.',
        confirmLabel: 'Exit',
        cancelLabel: 'Cancel',
        danger: true,
      });
      if (ok) await exitPlayer();
    } finally {
      confirmingExit = false;
      wake();
    }
  }

  function seekFromPointer(e) {
    const rect = barTrack.getBoundingClientRect();
    if (!rect.width || !cur.duration) return;
    const frac = Math.max(0, Math.min(1, (e.clientX - rect.left) / rect.width));
    const sec = frac * cur.duration;
    curTimeEl.textContent = fmtTime(sec);
    const pct = `${(frac * 100).toFixed(2)}%`;
    barFill.style.width = pct;
    barThumb.style.left = pct;
    return sec;
  }

  barTrack.addEventListener('pointerdown', (e) => {
    dragging = true;
    wake(true);
    const sec = seekFromPointer(e);
    if (sec != null) cmd('seekAbs', sec);
  });
  window.addEventListener('pointermove', (e) => {
    wake();
    if (dragging) {
      const sec = seekFromPointer(e);
      if (sec != null) cmd('seekAbs', sec);
    }
  }, { passive: true });
  window.addEventListener('pointerup', () => {
    if (dragging) {
      dragging = false;
      wake();
    }
  });

  rootEl.addEventListener('click', (e) => {
    if (e.target === rootEl || e.target === backdrop) {
      wake();
      cmd('togglePause');
      showFlash(cur.paused ? '▶' : '❚❚');
    }
  });

  function applyState(s) {
    if (!s) return;
    const prevPaused = cur.paused;
    cur = s;

    document.getElementById('osd-title').textContent = s.title || '';
    const ext = s.path ? (s.path.split('.').pop() || '').toUpperCase() : '';
    const specs = [
      ext,
      s.width && s.height ? `${s.width}×${s.height}` : '',
      s.fps ? `${s.fps.toFixed(2).replace(/\.00$/, '')} fps` : '',
      s.vcodec ? s.vcodec.toUpperCase() : '',
      s.acodec ? s.acodec.toUpperCase() : '',
      s.hwdec && s.hwdec !== 'no' ? s.hwdec.toUpperCase() : '',
    ].filter(Boolean);
    document.getElementById('osd-specs').textContent = specs.join(' · ');

    const plEl = document.getElementById('osd-plist');
    plEl.textContent = s.playlistCount > 1 ? `${(s.playlistIndex || 0) + 1} / ${s.playlistCount}` : '';

    if (!dragging) {
      const dur = Math.max(0, Number(s.duration) || 0);
      const pos = Math.max(0, Math.min(dur || Infinity, Number(s.pos) || 0));
      curTimeEl.textContent = fmtTime(pos);
      durTimeEl.textContent = fmtTime(dur);
      const pct = dur > 0 ? `${Math.min(100, (pos / dur) * 100).toFixed(2)}%` : '0%';
      barFill.style.width = pct;
      barThumb.style.left = pct;
    }

    const playBtn = btnEls[2];
    playBtn.querySelector('.osd-btn-ic').innerHTML = s.paused ? SVG.play : SVG.pause;
    btnEls[0].disabled = !(s.playlistCount > 1);
    btnEls[4].disabled = !(s.playlistCount > 1);

    const volBtn = btnEls[8];
    volBtn.querySelector('.osd-btn-ic').innerHTML = s.muted ? SVG.mute : SVG.vol;
    volBtn.querySelector('.osd-btn-lbl').textContent = s.muted ? t('Muted') : `${Math.round(s.volume ?? 100)}%`;

    if (s.buffering) {
      showFlash(t('Buffering…'));
    } else if (prevPaused !== s.paused && s.active) {
      wake(s.paused);
    }

    if (s.error) {
      showFlash(s.error);
      wake(true);
    }

    if (s.eof) {
      eofCard.classList.remove('hidden');
      const hasNext = s.playlistCount > 1;
      eofCard.innerHTML = `
        <div class="osd-eof-title">${escapeHtml(s.title || t('Playback Finished'))}</div>
        <div class="osd-eof-actions">
          ${hasNext ? `<button class="osd-eof-btn primary fx" data-eof="next">${escapeHtml(t('Play Next Video'))}</button>` : ''}
          <button class="osd-eof-btn fx" data-eof="replay">${escapeHtml(t('Replay'))}</button>
          <button class="osd-eof-btn fx" data-eof="exit">${escapeHtml(t('Exit'))}</button>
        </div>`;
      const runEof = (act) => {
        if (act === 'next') cmd('next');
        else if (act === 'replay') {
          cmd('seekAbs', 0);
          cmd('play');
        } else exitPlayer();
      };
      const eofBtns = [...eofCard.querySelectorAll('button')];
      eofActions = eofBtns.map((b) => () => runEof(b.dataset.eof));
      eofBtns.forEach((b, idx) => {
        b.addEventListener('click', () => runEof(b.dataset.eof));
        b.addEventListener('mouseenter', () => mouseActive() && eofNav && eofNav.set(idx));
      });
      eofNav = new FocusList(eofBtns, { index: 0 });
      wake(true);
    } else {
      eofCard.classList.add('hidden');
      eofNav = null;
      eofActions = [];
    }
  }

  async function withMenu(fn) {
    menuBusy = true;
    wake(true);
    try {
      await fn();
    } finally {
      menuBusy = false;
      wake();
    }
  }

  async function pickAudio() {
    await withMenu(async () => {
      const tracks = (Array.isArray(cur.tracks) ? cur.tracks : []).filter((tr) => tr.type === 'audio');
      const items = [
        { label: t('Off / Mute Audio'), value: 'no', checked: tracks.every((tr) => !tr.selected) || cur.muted },
        ...tracks.map((tr, i) => ({
          label: trackLabel(tr, i),
          value: tr.id,
          checked: !!tr.selected && !cur.muted,
        })),
      ];
      sfx.optionsOpen ? sfx.optionsOpen() : sfx.select();
      const ch = await optionsMenu({
        title: t('Audio Track'),
        anchor: btnEls[5],
        side: 'above',
        items,
      });
      if (!ch) return;
      if (ch.value === 'no') await cmd('setAudio', 'no');
      else {
        if (cur.muted) await cmd('toggleMute');
        await cmd('setAudio', ch.value);
      }
    });
  }

  async function pickSub() {
    await withMenu(async () => {
      const tracks = (Array.isArray(cur.tracks) ? cur.tracks : []).filter((tr) => tr.type === 'sub');
      const items = [
        { label: t('Off'), value: 'no', checked: tracks.every((tr) => !tr.selected) },
        ...tracks.map((tr, i) => ({
          label: trackLabel(tr, i),
          value: tr.id,
          checked: !!tr.selected,
        })),
        { label: t('Load External Subtitle…'), value: '__ext__' },
        { label: `${t('Subtitle Delay')} -0.5s`, value: '__subm__' },
        { label: `${t('Subtitle Delay')} +0.5s`, value: '__subp__' },
      ];
      sfx.optionsOpen ? sfx.optionsOpen() : sfx.select();
      const ch = await optionsMenu({
        title: t('Subtitles'),
        anchor: btnEls[6],
        side: 'above',
        items,
      });
      if (!ch) return;
      if (ch.value === '__ext__') {
        const picked = await browseFiles({
          title: t('Load External Subtitle…'),
          mode: 'file',
          exts: ['.srt', '.ass', '.ssa', '.vtt', '.sub'],
          key: 'mpv-sub-file',
        });
        const p = Array.isArray(picked) ? picked[0] : picked;
        if (p) await cmd('addSubFile', p);
      } else if (ch.value === '__subm__') {
        await cmd('subDelay', -0.5);
        showFlash(`${t('Subtitle Delay')} -0.5s`);
      } else if (ch.value === '__subp__') {
        await cmd('subDelay', 0.5);
        showFlash(`${t('Subtitle Delay')} +0.5s`);
      } else {
        await cmd('setSub', ch.value);
      }
    });
  }

  async function pickSettings() {
    await withMenu(async () => {
      sfx.optionsOpen ? sfx.optionsOpen() : sfx.select();
      const ch = await optionsMenu({
        title: t('Playback Settings'),
        anchor: btnEls[7],
        side: 'above',
        items: [
          { label: `${t('Speed')}: ${cur.speed || 1}x`, value: 'speed' },
          { label: `${t('Aspect Ratio')}: ${ASPECTS.find((a) => a.value === cur.aspect)?.label || 'Original'}`, value: 'aspect' },
          { label: `${t('Hardware Decoding')}: ${cur.hwdec && cur.hwdec !== 'no' ? 'ON' : 'OFF'}`, value: 'hwdec' },
        ],
      });
      if (!ch) return;
      if (ch.value === 'speed') {
        const sp = await optionsMenu({
          title: t('Speed'),
          anchor: btnEls[7],
          side: 'above',
          items: SPEEDS.map((v) => ({ label: `${v}x`, value: v, checked: Math.abs((cur.speed || 1) - v) < 0.05 })),
        });
        if (sp) await cmd('setSpeed', sp.value);
      } else if (ch.value === 'aspect') {
        const as = await optionsMenu({
          title: t('Aspect Ratio'),
          anchor: btnEls[7],
          side: 'above',
          items: ASPECTS.map((a) => ({ label: t(a.label), value: a.value, checked: cur.aspect === a.value })),
        });
        if (as) await cmd('setAspect', as.value);
      } else if (ch.value === 'hwdec') {
        const next = cur.hwdec && cur.hwdec !== 'no' ? 'no' : 'auto-safe';
        await cmd('setHwdec', next);
        showFlash(`HWDEC: ${next === 'no' ? 'SW' : 'GPU'}`);
      }
    });
  }

  async function pickVolume() {
    await withMenu(async () => {
      sfx.optionsOpen ? sfx.optionsOpen() : sfx.select();
      const levels = [0, 25, 50, 75, 100, 120];
      const ch = await optionsMenu({
        title: t('Volume'),
        anchor: btnEls[8],
        side: 'above',
        items: [
          { label: cur.muted ? t('Unmute') : t('Mute'), value: 'mute' },
          ...levels.map((v) => ({ label: `${v}%`, value: v, checked: !cur.muted && Math.round(cur.volume || 100) === v })),
        ],
      });
      if (!ch) return;
      if (ch.value === 'mute') await cmd('toggleMute');
      else {
        if (cur.muted) await cmd('toggleMute');
        await cmd('setVolume', ch.value);
      }
    });
  }

  setHandler((action, info) => {
    const top = topOverlay();
    if (top) return top.handle(action);

    if (action === 'back') {
      confirmExit();
      return true;
    }
    if (cur.eof && eofNav) {
      if (action === 'left' || action === 'right') {
        if (eofNav.move(action === 'left' ? -1 : 1)) sfx.move();
        else sfx.bump();
        return true;
      }
      if (action === 'confirm') {
        const fn = eofActions[eofNav.index];
        if (fn) fn();
        return true;
      }
    }
    if (action === 'y') {
      if (visible) {
        visible = false;
        clearTimeout(hideTimer);
        rootEl.classList.add('osd-hidden');
      } else {
        wake();
      }
      return true;
    }
    if (action === 'x') {
      wake();
      pickSub();
      return true;
    }
    if (action === 'select') {
      wake();
      pickAudio();
      return true;
    }
    if (action === 'options') {
      wake();
      pickSettings();
      return true;
    }
    if (action === 'l1' || action === 'r1') {
      const step = info && info.repeat ? 30 : 10;
      const delta = action === 'l1' ? -step : step;
      wake();
      cmd('seekRel', delta);
      showFlash(`${delta > 0 ? '+' : ''}${delta}s`);
      return true;
    }
    if (action === 'l2' || action === 'r2') {
      wake();
      if ((cur.playlistCount || 1) > 1) {
        cmd(action === 'l2' ? 'prev' : 'next');
      } else {
        const delta = action === 'l2' ? -60 : 60;
        cmd('seekRel', delta);
        showFlash(`${delta > 0 ? '+' : ''}${delta}s`);
      }
      return true;
    }
    if (!visible) {
      if (action === 'left' || action === 'right') {
        const delta = action === 'left' ? -10 : 10;
        cmd('seekRel', delta);
        showFlash(`${delta > 0 ? '+' : ''}${delta}s`);
        return true;
      }
      if (action === 'confirm') {
        wake();
        cmd('togglePause');
        showFlash(cur.paused ? '▶' : '❚❚');
        return true;
      }
      if (action === 'up' || action === 'down' || action === 'menu') {
        wake();
        return true;
      }
    }

    wake();
    if (action === 'left' || action === 'right') {
      if (nav.move(action === 'left' ? -1 : 1)) sfx.move();
      else sfx.bump();
      return true;
    }
    if (action === 'up') {
      const next = Math.min(130, Math.round((cur.volume ?? 100) + 5));
      cmd('setVolume', next);
      showFlash(`${t('Volume')}: ${next}%`);
      return true;
    }
    if (action === 'down') {
      const next = Math.max(0, Math.round((cur.volume ?? 100) - 5));
      cmd('setVolume', next);
      showFlash(`${t('Volume')}: ${next}%`);
      return true;
    }
    if (action === 'confirm') {
      const def = btnDefs[nav.index];
      if (def) def.run();
      return true;
    }
    return false;
  });

  window.addEventListener('keydown', (e) => {
    if (topOverlay()) return;
    if (e.key === 'm' || e.key === 'M') {
      wake();
      cmd('toggleMute');
    }
  });

  api.on('pad:action', (a) => {
    const action = typeof a === 'string' ? a : a && a.action;
    if (action) externalAction(action, { repeat: !!(a && a.repeat), kind: a && a.kind, hd: a && a.hd });
  });
  api.on('mpv:state', (s) => applyState(s));

  try {
    const s = await api.mpvCmd('getState');
    if (s) applyState(s);
  } catch {}
  wake();
}

init();
