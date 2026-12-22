// Fullscreen integrated console Music App (Apple Music & Spotify) with native
// zero-lag OS cursor, top-bar D-pad focus (L3), OSK search, and persistent background playback.

import { h } from '../util.js';
import { icon } from '../icons.js';
import { api, on } from '../state.js';
import { sfx } from '../sound.js';
import { leftStick, rightStick } from '../input.js';
import { FocusList, topOverlay, overlayCount } from '../ui/overlay.js';
import { textDialog, optionsMenu } from '../ui/dialogs.js';
import { renderHints } from '../ui/glyphs.js';
import { musicState, musicServiceInfo, musicControl } from '../music.js';
import { t } from '../i18n.js';

function readGamepadSticks() {
  const ls = leftStick();
  const rs = rightStick();
  let lx = ls.x || 0;
  let ly = ls.y || 0;
  let rx = rs.x || 0;
  let ry = rs.y || 0;
  if (Math.hypot(lx, ly) <= 0.14 && Math.hypot(rx, ry) <= 0.16 && navigator.getGamepads) {
    const pads = navigator.getGamepads();
    for (let i = 0; i < pads.length; i++) {
      const p = pads[i];
      if (!p || !p.connected || !p.axes) continue;
      const alx = p.axes[0] || 0;
      const aly = p.axes[1] || 0;
      const arx = p.axes[2] || 0;
      const ary = p.axes[3] || 0;
      if (Math.hypot(alx, aly) > Math.hypot(lx, ly)) {
        lx = alx;
        ly = aly;
      }
      if (Math.hypot(arx, ary) > Math.hypot(rx, ry)) {
        rx = arx;
        ry = ary;
      }
    }
  }
  return { lx, ly, rx, ry };
}

export class MusicView {
  constructor(router) {
    this.router = router;
    this.name = 'music';
    this.active = false;
    this.service = 'applemusic';
    this.cursorMode = true;
    this._raf = 0;
    this._explicitExit = false;
    this._lastAct = new Map();
    this.build();

    on('music-state', () => {
      if (!this.active) return;
      this.syncUI();
    });
    api.on('music:action', (act) => {
      if (!this.active || !act) return;
      if (act !== 'quick' && topOverlay()) return;
      this.dispatch(act);
    });
    on('overlay', () => {
      if (!this.active) return;
      queueMicrotask(() => {
        if (this.active) api.musicVisible(overlayCount() === 0).catch(() => {});
      });
    });
  }

  build() {
    const mkBtn = (cls, ic, title, onclick) =>
      h('button', {
        class: `br-btn fx ${cls}`,
        title: t(title),
        html: icon(ic),
        onclick,
      });

    this.appleTab = h(
      'button',
      {
        class: 'ms-tab fx apple',
        onclick: () => this.switchService('applemusic'),
      },
      h('span', { class: 'ms-tab-ic', html: icon('appleMusic') }),
      h('span', { text: 'Apple Music' })
    );
    this.spotifyTab = h(
      'button',
      {
        class: 'ms-tab fx spotify',
        onclick: () => this.switchService('spotify'),
      },
      h('span', { class: 'ms-tab-ic', html: icon('spotify') }),
      h('span', { text: 'Spotify' })
    );

    this.backBtn = mkBtn('ms-back', 'chevronLeft', 'Back', () => api.musicNavigate('back').catch(() => {}));
    this.reloadBtn = mkBtn('ms-reload', 'refresh', 'Reload', () => {
      sfx.select();
      api.musicNavigate('reload').catch(() => {});
    });
    this.searchBtn = h(
      'button',
      {
        class: 'br-btn ms-search fx',
        title: t('Search Music'),
        onclick: () => this.openSearch(),
      },
      h('span', { html: icon('search') }),
      h('span', { text: t('Search Music') })
    );
    this.nowLabel = h('div', { class: 'ms-now' });
    const glyphHints = h('div', { class: 'ms-glyph-hints' });
    renderHints(glyphHints, [
      ['y', 'Search'],
      ['options', 'Options'],
    ]);
    const l3Hint = h('span', { class: 'ms-l3-hint' }, h('b', { text: 'L3' }), h('span', { text: t('Top Bar') }));
    this.barHints = h('div', { class: 'ms-hints' }, glyphHints, l3Hint);
    this.bgBtn = h(
      'button',
      {
        class: 'br-btn ms-bg fx',
        title: t('Keep Playing in Background'),
        onclick: () => this.minimizeToBackground(),
      },
      h('span', { html: icon('home') }),
      h('span', { text: t('Minimize') })
    );
    this.quickBtn = mkBtn('ms-quick', 'grid', 'Control Center', () => {
      sfx.select();
      this.router.quick?.toggle();
    });
    this.closeBtn = mkBtn('ms-close', 'close', 'Close', () => this.exitApp());

    this.bar = h(
      'header',
      { class: 'br-bar ms-bar' },
      this.appleTab,
      this.spotifyTab,
      this.backBtn,
      this.reloadBtn,
      this.searchBtn,
      this.nowLabel,
      this.barHints,
      this.bgBtn,
      this.quickBtn,
      this.closeBtn
    );

    this.stage = h('div', { class: 'br-stage' }, h('div', { class: 'br-spinner' }));
    this.el = h('section', { class: 'view browser-view music-view' }, this.bar, this.stage);
    this.navItems = [this.appleTab, this.spotifyTab, this.backBtn, this.reloadBtn, this.searchBtn, this.bgBtn, this.quickBtn, this.closeBtn];
    this.nav = new FocusList(this.navItems);
    this.nav.blur();
  }

  setCursorMode(onCursor) {
    this.cursorMode = !!onCursor;
    this.el.classList.toggle('bar-focus', !this.cursorMode);
    if (this.cursorMode) {
      this.nav.blur();
      api.musicFocusBar(false).catch(() => {});
    } else {
      api.musicFocusBar(true).catch(() => {});
      if (this.nav.index < 0) this.nav.set(0, { silent: true });
      this.nav.refocus();
    }
  }

  syncUI() {
    this.appleTab.classList.toggle('active', this.service === 'applemusic');
    this.spotifyTab.classList.toggle('active', this.service === 'spotify');
    this.el.dataset.service = this.service;
    const text = musicState.title ? `${musicState.title}${musicState.artist ? ` · ${musicState.artist}` : ''}` : '';
    this.nowLabel.textContent = text;
    this.nowLabel.classList.toggle('playing', !!musicState.playing);
  }

  barHeight() {
    return Math.max(48, Math.round(this.bar.offsetHeight || this.bar.getBoundingClientRect().height || 64));
  }

  async show(params = {}) {
    this.active = true;
    this._explicitExit = false;
    this.cursorMode = true;
    this.el.classList.remove('bar-focus');
    this.nav.blur();
    document.body.classList.remove('hide-cursor');
    const myOpen = (this._openGen = (this._openGen || 0) + 1);
    const wantSvc = params.service === 'spotify' ? 'spotify' : params.service === 'applemusic' ? 'applemusic' : musicState.service || 'applemusic';
    this.service = wantSvc;
    this.syncUI();
    this.startStickLoop();

    requestAnimationFrame(async () => {
      if (!this.active || myOpen !== this._openGen) return;
      const top = this.barHeight();
      const canResume = !params.forceNew && musicState.active && musicState.service === wantSvc;
      if (params.resume || canResume) {
        const resumed = await api.musicResume({ service: wantSvc, top }).catch(() => false);
        if (resumed) {
          if (params.searchQuery && this.active && myOpen === this._openGen) {
            api.musicSearch(params.searchQuery).catch(() => {});
          }
          if (params.openSearch && this.active && myOpen === this._openGen) {
            setTimeout(() => this.active && this.openSearch(), 220);
          }
          return;
        }
      }
      if (!this.active || myOpen !== this._openGen) return;
      const info = musicServiceInfo(wantSvc);
      const url = params.url || info.url;
      await api.musicOpen({ service: wantSvc, url, top }).catch(() => {});
      if (params.searchQuery && this.active && myOpen === this._openGen) {
        setTimeout(() => this.active && api.musicSearch(params.searchQuery).catch(() => {}), 700);
      } else if (params.openSearch && this.active && myOpen === this._openGen) {
        setTimeout(() => this.active && this.openSearch(), 450);
      }
    });
  }

  hide() {
    this.active = false;
    this._openGen = (this._openGen || 0) + 1;
    cancelAnimationFrame(this._raf);
    this._raf = 0;
    this.el.classList.remove('bar-focus');
    if (this._explicitExit) {
      this._explicitExit = false;
      api.musicClose().catch(() => {});
    } else {
      api.musicMinimize().catch(() => {});
    }
  }

  switchService(svc) {
    if (svc === this.service && musicState.active) {
      if (!this.cursorMode) this.setCursorMode(true);
      return;
    }
    sfx.tab();
    this.show({ service: svc, forceNew: true });
  }

  minimizeToBackground() {
    if (!this.active) return;
    this._explicitExit = false;
    sfx.select();
    this.router.home();
  }

  exitApp() {
    if (!this.active) return;
    this._explicitExit = true;
    sfx.back();
    this.router.home();
  }

  async openSearch() {
    if (!this.active || topOverlay()) return;
    sfx.select();
    const info = musicServiceInfo(this.service);
    const q = await textDialog({
      title: t('Search in {app}', { app: info.name }),
      value: '',
      placeholder: t('Songs, artists, albums, playlists…'),
      okLabel: t('Search'),
      anchor: this.searchBtn,
    });
    if (!q || !this.active) return;
    api.musicSearch(q).catch(() => {});
  }

  openMenu() {
    if (!this.active || topOverlay()) return;
    sfx.select();
    const isApple = this.service === 'applemusic';
    const otherSvc = isApple ? 'spotify' : 'applemusic';
    const otherInfo = musicServiceInfo(otherSvc);
    const curInfo = musicServiceInfo(this.service);
    optionsMenu({
      title: curInfo.name,
      anchor: this.quickBtn,
      items: [
        { label: t('Search Music'), icon: 'search', run: () => this.openSearch() },
        { label: musicState.playing ? t('Pause') : t('Play'), icon: musicState.playing ? 'pause' : 'play', run: () => musicControl('toggle') },
        { label: t('Keep Playing in Background'), icon: 'home', run: () => this.minimizeToBackground() },
        { label: t('Switch to {app}', { app: otherInfo.name }), icon: otherInfo.icon, run: () => this.switchService(otherSvc) },
        { label: t('Reload'), icon: 'refresh', run: () => api.musicNavigate('reload').catch(() => {}) },
        { label: t('Close {app}', { app: curInfo.name }), icon: 'close', danger: true, run: () => this.exitApp() },
      ],
    });
  }

  dispatch(act) {
    const now = performance.now();
    const prev = this._lastAct.get(act) || 0;
    if (now - prev < 180) return true;
    this._lastAct.set(act, now);
    switch (act) {
      case 'click':
        if (this.cursorMode) api.browserMouseClick().catch(() => {});
        else this.nav.current?.click();
        return true;
      case 'focusbar':
        sfx.move();
        this.setCursorMode(!this.cursorMode);
        return true;
      case 'back':
        if (!this.cursorMode) {
          sfx.back();
          this.setCursorMode(true);
          return true;
        }
        sfx.back();
        api.musicNavigate('back').catch(() => {});
        return true;
      case 'search':
        this.openSearch();
        return true;
      case 'toggle':
        sfx.select();
        musicControl('toggle');
        return true;
      case 'prev':
        sfx.move();
        musicControl('prev');
        return true;
      case 'next':
        sfx.move();
        musicControl('next');
        return true;
      case 'menu':
        this.openMenu();
        return true;
      case 'quick':
        this.router.quick?.toggle();
        return true;
      default:
        return false;
    }
  }

  startStickLoop() {
    cancelAnimationFrame(this._raf);
    this._raf = 0;
    let lxAcc = 0;
    let lyAcc = 0;
    let lastScrollAt = 0;
    let lastTs = performance.now();
    const tick = (now) => {
      if (!this.active) return;
      const dt = Math.min(0.05, Math.max(0.004, (now - lastTs) / 1000));
      lastTs = now;
      if (!topOverlay()) {
        const { lx, ly, rx, ry } = readGamepadSticks();
        const lMag = Math.hypot(lx, ly);
        if (lMag > 0.14) {
          if (!this.cursorMode) this.setCursorMode(true);
          const norm = Math.min(1, (lMag - 0.14) / 0.86);
          const speedPxPerSec = 1050 * Math.pow(norm, 1.5);
          lxAcc += (lx / lMag) * speedPxPerSec * dt;
          lyAcc += (ly / lMag) * speedPxPerSec * dt;
          const dx = Math.trunc(lxAcc);
          const dy = Math.trunc(lyAcc);
          lxAcc -= dx;
          lyAcc -= dy;
          if (dx || dy) {
            document.body.classList.remove('hide-cursor');
            api.browserMouseMove(dx, dy).catch(() => {});
          }
        } else {
          lxAcc = 0;
          lyAcc = 0;
        }
        if (Math.hypot(rx, ry) > 0.16) {
          if (now - lastScrollAt >= 28) {
            lastScrollAt = now;
            const sx = Math.round(rx * 28);
            const sy = Math.round(ry * 28);
            if (sx || sy) api.musicEval(`window.__ps5MusicScroll && window.__ps5MusicScroll(${sx},${sy})`).catch(() => {});
          }
        }
      }
      this._raf = requestAnimationFrame(tick);
    };
    this._raf = requestAnimationFrame(tick);
  }

  handle(action, meta) {
    const { lx, ly } = readGamepadSticks();
    if (Math.hypot(lx, ly) > 0.14 && ['left', 'right', 'up', 'down'].includes(action)) return true;
    const step = meta && meta.repeat ? 110 : 220;
    switch (action) {
      case 'left':
        if (this.cursorMode) api.musicEval(`window.__ps5MusicScroll && window.__ps5MusicScroll(${-step},0)`).catch(() => {});
        else this.nav.move(-1) ? sfx.move() : sfx.bump();
        return true;
      case 'right':
        if (this.cursorMode) api.musicEval(`window.__ps5MusicScroll && window.__ps5MusicScroll(${step},0)`).catch(() => {});
        else this.nav.move(1) ? sfx.move() : sfx.bump();
        return true;
      case 'up':
        if (this.cursorMode) api.musicEval(`window.__ps5MusicScroll && window.__ps5MusicScroll(0,${-step})`).catch(() => {});
        else sfx.bump();
        return true;
      case 'down':
        if (!this.cursorMode) {
          sfx.move();
          this.setCursorMode(true);
        } else {
          api.musicEval(`window.__ps5MusicScroll && window.__ps5MusicScroll(0,${step})`).catch(() => {});
        }
        return true;
      case 'confirm':
        return this.dispatch('click');
      case 'l3':
        return this.dispatch('focusbar');
      case 'x':
        return this.dispatch('toggle');
      case 'y':
        return this.dispatch('search');
      case 'l1':
        return this.dispatch('prev');
      case 'r1':
        return this.dispatch('next');
      case 'options':
      case 'select':
        return this.dispatch('menu');
      case 'back':
        return this.dispatch('back');
      default:
        return false;
    }
  }
}
