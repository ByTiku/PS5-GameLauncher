import { h } from '../util.js';
import { icon } from '../icons.js';
import { api, on } from '../state.js';
import { sfx } from '../sound.js';
import { mouseActive, leftStick, rightStick } from '../input.js';
import { FocusList, topOverlay, overlayCount } from '../ui/overlay.js';
import { textDialog, optionsMenu, confirmDialog } from '../ui/dialogs.js';
import { t } from '../i18n.js';

const DEFAULT_URL = 'https://www.google.com';
const YOUTUBE_TV_URL = 'https://www.youtube.com/tv';

const BOOKMARKS = [
  { label: 'Google', url: 'https://www.google.com', mode: 'browser' },
  { label: 'YouTube TV (No Ads)', url: YOUTUBE_TV_URL, mode: 'youtube' },
  { label: 'Facebook', url: 'https://www.facebook.com', mode: 'browser' },
  { label: 'Spotify', url: 'https://open.spotify.com', mode: 'browser' },
  { label: 'Nexus Mods', url: 'https://www.nexusmods.com', mode: 'browser' },
  { label: 'Twitch', url: 'https://www.twitch.tv', mode: 'browser' },
];

export class BrowserView {
  constructor(router) {
    this.router = router;
    this.name = 'browser';
    this.active = false;
    this.mode = 'browser';
    this.url = DEFAULT_URL;
    this.cursorMode = true;
    this._raf = 0;
    this._explicitExit = false;
    this._confirmingExit = false;
    this._lastBackEventAt = 0;
    this._lastSelectAt = 0;
    this._lastBookmarksAt = 0;
    this.build();

    on('browser:state', (st) => {
      if (!this.active || !st) return;
      if (st.url) this.setUrlDisplay(st.url);
      this.bar.classList.toggle('loading', !!st.loading);
    });
    on('browser:action', (act) => {
      if (!this.active || (act !== 'quick' && topOverlay())) return;
      if (act === 'close') {
        this.exitApp();
      } else if (act === 'back') {
        this.handleBackAction();
      } else if (act === 'osk') {
        this.openUrlInput();
      } else if (act === 'bookmarks' || act === 'options') {
        if (this.mode === 'browser') this.openBookmarks();
        else this.openSelectMenu();
      } else if (act === 'select') {
        this.openSelectMenu();
      } else if (act === 'quick') {
        this.router.quick?.toggle();
      }
    });
    on('overlay', (count) => {
      if (!this.active) return;
      // Defer one microtask so QuickMenu › Home/Library (which closes overlay then hides BrowserView) won't flash console-browser open.
      queueMicrotask(() => {
        if (this.active) api.browserVisible(overlayCount() === 0).catch(() => {});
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
        onmouseenter: () => {
          if (!mouseActive()) return;
          const idx = this.navItems.indexOf(document.activeElement);
          if (idx >= 0) this.nav.set(idx, { silent: true });
        },
      });

    this.backBtn = mkBtn('br-back', 'chevronLeft', 'Back', () => this.navAction('back'));
    this.fwdBtn = mkBtn('br-fwd', 'chevronRight', 'Forward', () => this.navAction('forward'));
    this.reloadBtn = mkBtn('br-reload', 'refresh', 'Reload', () => this.navAction('reload'));

    this.urlText = h('span', { class: 'br-url-text', text: DEFAULT_URL });
    this.urlBtn = h(
      'button',
      {
        class: 'br-url fx',
        onclick: () => this.openUrlInput(),
      },
      h('span', { class: 'br-url-ic', html: icon('globe') }),
      this.urlText
    );

    this.ytBadge = h(
      'div',
      { class: 'br-yt-badge' },
      h('span', { class: 'br-yt-ic', html: icon('youtube') }),
      h('span', { text: `YouTube TV · Ad-Free  (${t('○: Back')})` })
    );

    this.bookmarksBtn = mkBtn('br-bookmarks', 'star', 'Bookmarks', () => this.openBookmarks());
    this.pinBtn = mkBtn('br-pin', 'external', 'Pin to Side', () => this.openSelectMenu());
    this.quickBtn = mkBtn('br-quick', 'grid', 'Control Center', () => {
      sfx.select();
      this.router.quick?.toggle();
    });
    this.switchModeBtn = h(
      'button',
      {
        class: 'br-btn br-switch fx',
        onclick: () => this.toggleMode(),
      },
      h('span', { class: 'br-sw-ic', html: icon('globe') }),
      h('span', { class: 'br-sw-lbl', text: t('Browser') })
    );
    this.closeBtn = mkBtn('br-close', 'close', 'Close', () => {
      this.confirmExit();
    });

    this.bar = h(
      'header',
      { class: 'br-bar' },
      this.ytBadge,
      this.backBtn,
      this.fwdBtn,
      this.reloadBtn,
      this.urlBtn,
      this.bookmarksBtn,
      this.pinBtn,
      this.switchModeBtn,
      this.quickBtn,
      this.closeBtn
    );

    this.stage = h('div', { class: 'br-stage' }, h('div', { class: 'br-spinner' }));
    this.el = h('section', { class: 'view browser-view' }, this.bar, this.stage);
    this.navItems = [this.backBtn, this.fwdBtn, this.reloadBtn, this.urlBtn, this.bookmarksBtn, this.pinBtn, this.switchModeBtn, this.quickBtn, this.closeBtn];
    this.nav = new FocusList(this.navItems);
  }

  setUrlDisplay(u) {
    this.url = u;
    this.urlText.textContent = u.replace(/^https?:\/\//, '');
  }

  syncModeUI() {
    const isYt = this.mode === 'youtube';
    this.el.classList.toggle('is-youtube', isYt);
    this.navItems = isYt
      ? [this.backBtn, this.reloadBtn, this.switchModeBtn, this.quickBtn, this.closeBtn]
      : [this.backBtn, this.fwdBtn, this.reloadBtn, this.urlBtn, this.bookmarksBtn, this.pinBtn, this.quickBtn, this.closeBtn];
    this.nav = new FocusList(this.navItems);
    this.nav.set(0, { silent: true });
  }

  async show(params = {}) {
    this.active = true;
    this._explicitExit = false;
    this._lastBackAt = 0;
    const myOpen = (this._openGen = (this._openGen || 0) + 1);
    this.mode = params.mode === 'youtube' ? 'youtube' : 'browser';
    const url = params.url || (this.mode === 'youtube' ? YOUTUBE_TV_URL : DEFAULT_URL);
    if (!params.resume) this.setUrlDisplay(url);
    window.__ps5ActiveBrowser = () => (this.active ? { url: this.url, mode: this.mode } : null);
    this.syncModeUI();
    this.startStickLoop();
    requestAnimationFrame(async () => {
      if (!this.active || myOpen !== this._openGen) return;
      const top = this.mode === 'youtube' ? 0 : Math.max(40, Math.round(this.bar.offsetHeight || this.bar.getBoundingClientRect().height || 64));
      if (params.resume) {
        const resumed = await api.browserResume(top).catch(() => false);
        if (resumed || !this.active || myOpen !== this._openGen) return;
      }
      if (!this.active || myOpen !== this._openGen) return;
      this.setUrlDisplay(url);
      api.browserOpen({ url, mode: this.mode, top }).catch(() => {});
    });
  }

  hide() {
    this.active = false;
    this._openGen = (this._openGen || 0) + 1;
    window.__ps5ActiveBrowser = null;
    cancelAnimationFrame(this._raf);
    this._raf = 0;
    if (this._explicitExit) {
      this._explicitExit = false;
      api.browserClose().catch(() => {});
    } else {
      api.browserMinimize().catch(() => {});
    }
  }

  startStickLoop() {
    cancelAnimationFrame(this._raf);
    this._raf = 0;
    if (this.mode !== 'browser') return;
    let lxAcc = 0;
    let lyAcc = 0;
    let lastScrollAt = 0;
    const tick = () => {
      if (!this.active || this.mode !== 'browser') return;
      if (!topOverlay()) {
        const ls = leftStick();
        const mag = Math.hypot(ls.x, ls.y);
        if (mag > 0.14) {
          if (!this.cursorMode) {
            this.cursorMode = true;
            this.nav.blur();
          }
          const norm = Math.min(1, (mag - 0.14) / 0.86);
          const speed = 16 * Math.pow(norm, 1.55);
          lxAcc += (ls.x / mag) * speed;
          lyAcc += (ls.y / mag) * speed;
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
        const rs = rightStick();
        if (Math.hypot(rs.x, rs.y) > 0.16) {
          const now = performance.now();
          if (now - lastScrollAt >= 32) {
            lastScrollAt = now;
            const sx = Math.round(rs.x * 26);
            const sy = Math.round(rs.y * 26);
            if (sx || sy) api.browserEval(`window.scrollBy(${sx},${sy})`).catch(() => {});
          }
        }
      }
      this._raf = requestAnimationFrame(tick);
    };
    this._raf = requestAnimationFrame(tick);
  }

  navAction(target) {
    sfx.select();
    api.browserNavigate(target).catch(() => {});
  }

  toggleMode() {
    sfx.select();
    const nextMode = this.mode === 'youtube' ? 'browser' : 'youtube';
    this.show({ mode: nextMode, url: nextMode === 'youtube' ? YOUTUBE_TV_URL : DEFAULT_URL });
  }

  async openUrlInput() {
    sfx.select();
    const val = await textDialog({
      title: t('Enter URL or Search'),
      value: this.url,
      placeholder: 'https://www.google.com',
      okLabel: t('Go'),
      anchor: this.urlBtn,
    });
    if (!val || !this.active) return;
    this.setUrlDisplay(val);
    api.browserNavigate(val).catch(() => {});
  }

  async pinToCorner(corner = localStorage.getItem('ps5.pinnedCorner') || 'tr') {
    sfx.select();
    await this.syncLiveYtId();
    const curUrl = this.url || (this.mode === 'youtube' ? YOUTUBE_TV_URL : DEFAULT_URL);
    const mode = this.mode;
    localStorage.setItem('ps5.pinnedSide', 'on');
    localStorage.setItem('ps5.pinnedCorner', corner);
    localStorage.setItem('ps5.pinnedMode', mode);
    this._explicitExit = true;
    this.router.home();
    await new Promise((r) => setTimeout(r, 120));
    const size = localStorage.getItem('ps5.pinnedSize') || 'md';
    const savedVol = Number(localStorage.getItem('ps5.pinnedVolume'));
    const volume = Number.isFinite(savedVol) ? savedVol : 100;
    const res = await api.browserPinSide({ url: curUrl, mode, corner, useCurrent: true, size, volume }).catch(() => null);
    localStorage.setItem('ps5.pinnedUrl', (res && res.url) || curUrl);
  }

  pinCurrentToSide() {
    return this.pinToCorner(localStorage.getItem('ps5.pinnedCorner') || 'tr');
  }

  exitApp() {
    if (!this.active) return;
    this._explicitExit = true;
    sfx.back();
    this.router.home();
  }

  async syncLiveYtId() {
    if (this.mode !== 'youtube') return;
    await api.browserSyncYtId().catch(() => null);
  }

  async openSelectMenu() {
    const now = performance.now();
    if (now - (this._lastSelectAt || 0) < 180 || topOverlay()) return;
    this._lastSelectAt = now;
    sfx.select();
    await this.syncLiveYtId();
    const isYt = this.mode === 'youtube';
    const items = [
      { label: `${t('Pin Current Video')} — ${t('Top Right')}`, icon: 'external', run: () => this.pinToCorner('tr') },
      { label: `${t('Pin Current Video')} — ${t('Bottom Right')}`, icon: 'external', run: () => this.pinToCorner('br') },
      { label: `${t('Pin Current Video')} — ${t('Top Left')}`, icon: 'external', run: () => this.pinToCorner('tl') },
      { label: `${t('Pin Current Video')} — ${t('Bottom Left')}`, icon: 'external', run: () => this.pinToCorner('bl') },
      ...(!isYt ? [{ label: t('Bookmarks'), icon: 'star', run: () => this.openBookmarks(true) }] : []),
      { label: isYt ? t('Exit YouTube') : t('Exit Browser'), icon: 'close', danger: true, run: () => this.exitApp() },
    ];
    optionsMenu({
      title: isYt ? 'YouTube' : t('Web Browser'),
      anchor: isYt ? null : this.pinBtn,
      items,
    });
  }

  openBookmarks(fromMenu = false) {
    const now = performance.now();
    if (!fromMenu && (now - (this._lastBookmarksAt || 0) < 180 || topOverlay())) return;
    this._lastBookmarksAt = now;
    sfx.select();
    optionsMenu({
      title: t('Bookmarks'),
      anchor: this.bookmarksBtn,
      items: BOOKMARKS.map((b) => ({
        label: b.label,
        icon: b.mode === 'youtube' ? 'youtube' : 'globe',
        run: () => {
          if (b.mode !== this.mode) {
            this.show({ mode: b.mode, url: b.url });
          } else {
            this.setUrlDisplay(b.url);
            api.browserNavigate(b.url).catch(() => {});
          }
        },
      })),
    });
  }

  async confirmExit() {
    this.exitApp();
  }

  handleBackAction() {
    const now = performance.now();
    if (now - (this._lastBackEventAt || 0) < 60) return;
    this._lastBackEventAt = now;
    sfx.back();
    if (this.mode === 'youtube') {
      api.browserKey('escape').catch(() => {});
    } else {
      api.browserNavigate('back').catch(() => {});
    }
  }

  handle(action, meta) {
    if (this.mode === 'youtube') {
      switch (action) {
        case 'left':
        case 'right':
        case 'up':
        case 'down':
          this.cursorMode = false;
          api.browserKey(action).catch(() => {});
          return true;
        case 'confirm':
          if (this.cursorMode) api.browserMouseClick().catch(() => {});
          else api.browserKey('enter').catch(() => {});
          return true;
        case 'l1':
          api.browserKey('escape').catch(() => {});
          return true;
        case 'select':
          this.openSelectMenu();
          return true;
        case 'options':
          this.openSelectMenu();
          return true;
        case 'back':
          this.handleBackAction();
          return true;
        default:
          return false;
      }
    }
    const ls = leftStick();
    const lStickMoving = Math.hypot(ls.x, ls.y) > 0.14;
    if (lStickMoving && (action === 'left' || action === 'right' || action === 'up' || action === 'down')) {
      return true;
    }
    const rep = !!(meta && meta.repeat);
    const step = rep ? 110 : 220;
    switch (action) {
      case 'left':
        if (this.cursorMode) {
          api.browserEval(`window.scrollBy({left:-${step},behavior:"smooth"})`).catch(() => {});
          return true;
        }
        if (this.nav.move(-1)) sfx.move();
        else sfx.bump();
        return true;
      case 'right':
        if (this.cursorMode) {
          api.browserEval(`window.scrollBy({left:${step},behavior:"smooth"})`).catch(() => {});
          return true;
        }
        if (this.nav.move(1)) sfx.move();
        else sfx.bump();
        return true;
      case 'up':
        api.browserEval(`window.scrollBy({top:-${step},behavior:"smooth"})`).catch(() => {});
        return true;
      case 'down':
        api.browserEval(`window.scrollBy({top:${step},behavior:"smooth"})`).catch(() => {});
        return true;
      case 'confirm':
        if (this.mode === 'browser' && this.cursorMode) api.browserMouseClick().catch(() => {});
        else this.nav.current?.click();
        return true;
      case 'l3':
        this.cursorMode = !this.cursorMode;
        if (this.cursorMode) this.nav.blur();
        else if (!this.nav.current && this.nav.els.length) this.nav.set(0, { silent: true });
        sfx.move();
        return true;
      case 'l1':
        this.navAction('back');
        return true;
      case 'r1':
        this.navAction('forward');
        return true;
      case 'y':
        if (this.mode === 'browser') this.openUrlInput();
        return true;
      case 'select':
        if (this.mode === 'browser') this.openSelectMenu();
        return true;
      case 'options':
        if (this.mode === 'browser') this.openBookmarks();
        return true;
      case 'back':
        this.handleBackAction();
        return true;
      default:
        return false;
    }
  }
}
