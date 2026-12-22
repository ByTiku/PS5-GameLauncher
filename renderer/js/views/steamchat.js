// Fullscreen 1:1 PS5 Steam Chat & Profile view powered by persistent WebView2.
// Features native zero-lag OS cursor, PS5 OSK direct messaging (Triangle),
// quick friend switcher (L1), top-bar D-pad focus (L3), and background persistence.

import { h, escapeHtml } from '../util.js';
import { icon } from '../icons.js';
import { api, on } from '../state.js';
import { sfx } from '../sound.js';
import { leftStick, rightStick } from '../input.js';
import { FocusList, topOverlay, overlayCount } from '../ui/overlay.js';
import { textDialog, optionsMenu } from '../ui/dialogs.js';
import { renderHints } from '../ui/glyphs.js';
import { friendsList, loadFriends, openFriend, presenceText } from '../steamfriends.js';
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

export class SteamChatView {
  constructor(router) {
    this.router = router;
    this.name = 'steamchat';
    this.active = false;
    this.mode = 'chat';
    this.friend = null;
    this.cursorMode = true;
    this._raf = 0;
    this._explicitExit = false;
    this._lastAct = new Map();
    this._hasSession = false;
    this.build();

    api.on('steamchat:state', (st) => {
      if (!st) return;
      this._hasSession = !!st.active;
      if (st.mode) this.mode = st.mode;
      if (this.active) this.syncUI();
    });
    api.on('steamchat:action', (act) => {
      if (!this.active || !act) return;
      if (act !== 'quick' && topOverlay()) return;
      this.dispatch(act);
    });
    on('steamfriends', () => {
      if (!this.active || !this.friend) return;
      const fresh = friendsList().find((x) => x.id === this.friend.id);
      if (fresh) {
        this.friend = fresh;
        this.syncUI();
      }
    });
    on('overlay', () => {
      if (!this.active) return;
      queueMicrotask(() => {
        if (this.active) api.steamChatVisible(overlayCount() === 0).catch(() => {});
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

    this.friendChip = h('div', { class: 'sc-friend-chip' });
    this.friendsBtn = h(
      'button',
      {
        class: 'br-btn sc-friends-btn fx',
        title: t('Switch Friend'),
        onclick: () => this.openFriendPicker(),
      },
      h('span', { html: icon('friends') }),
      h('span', { text: t('Friends') })
    );
    this.composeBtn = h(
      'button',
      {
        class: 'br-btn sc-compose-btn fx',
        title: t('Write Message'),
        onclick: () => this.openCompose(),
      },
      h('span', { html: icon('chat') }),
      h('span', { text: t('Write Message') })
    );
    this.modeBtn = h(
      'button',
      {
        class: 'br-btn sc-mode-btn fx',
        title: t('View Profile'),
        onclick: () => this.toggleMode(),
      },
      h('span', { class: 'sc-mode-ic', html: icon('user') }),
      h('span', { class: 'sc-mode-lbl', text: t('View Profile') })
    );
    this.reloadBtn = mkBtn('sc-reload', 'refresh', 'Reload', () => {
      sfx.select();
      api.steamChatNavigate('reload').catch(() => {});
    });

    const glyphHints = h('div', { class: 'ms-glyph-hints' });
    renderHints(glyphHints, [
      ['y', 'Write'],
      ['l1', 'Friends'],
      ['options', 'Options'],
    ]);
    const l3Hint = h('span', { class: 'ms-l3-hint' }, h('b', { text: 'L3' }), h('span', { text: t('Top Bar') }));
    this.barHints = h('div', { class: 'ms-hints sc-hints' }, glyphHints, l3Hint);

    this.bgBtn = h(
      'button',
      {
        class: 'br-btn ms-bg fx',
        title: t('Keep Chat in Background'),
        onclick: () => this.minimizeToBackground(),
      },
      h('span', { html: icon('home') }),
      h('span', { text: t('Minimize') })
    );
    this.quickBtn = mkBtn('sc-quick', 'grid', 'Control Center', () => {
      sfx.select();
      this.router.quick?.toggle();
    });
    this.closeBtn = mkBtn('sc-close', 'close', 'Close', () => this.exitApp());

    this.bar = h(
      'header',
      { class: 'br-bar sc-bar' },
      this.friendChip,
      this.composeBtn,
      this.friendsBtn,
      this.modeBtn,
      this.reloadBtn,
      h('div', { class: 'sc-spacer' }),
      this.barHints,
      this.bgBtn,
      this.quickBtn,
      this.closeBtn
    );

    this.stage = h('div', { class: 'br-stage' }, h('div', { class: 'br-spinner' }));
    // Keep class `browser-view` so input.js keeps gamepad polling alive while child WebView2 has focus.
    this.el = h('section', { class: 'view browser-view steamchat-view' }, this.bar, this.stage);
    this.navItems = [this.composeBtn, this.friendsBtn, this.modeBtn, this.reloadBtn, this.bgBtn, this.quickBtn, this.closeBtn];
    this.nav = new FocusList(this.navItems);
    this.nav.blur();
  }

  setCursorMode(onCursor) {
    this.cursorMode = !!onCursor;
    this.el.classList.toggle('bar-focus', !this.cursorMode);
    if (this.cursorMode) {
      this.nav.blur();
      api.steamChatFocusBar(false).catch(() => {});
    } else {
      api.steamChatFocusBar(true).catch(() => {});
      if (this.nav.index < 0) this.nav.set(0, { silent: true });
      this.nav.refocus();
    }
  }

  syncUI() {
    const f = this.friend;
    if (f) {
      const av = f.avatar ? `<img src="${escapeHtml(f.avatar)}" alt="">` : icon('steam');
      const dot = f.state && f.state !== 'offline' ? `<i class="sc-dot ${escapeHtml(f.state)}"></i>` : '';
      const sub = f.state ? presenceText(f) : t('Steam Chat');
      this.friendChip.innerHTML = `<span class="sc-av">${av}${dot}</span><span class="sc-fmeta"><span class="sc-fname">${escapeHtml(f.name || t('Steam Chat'))}</span><span class="sc-fsub">${escapeHtml(sub)}</span></span>`;
    } else {
      this.friendChip.innerHTML = `<span class="sc-av steam">${icon('steam')}</span><span class="sc-fmeta"><span class="sc-fname">${escapeHtml(t('Steam Chat'))}</span><span class="sc-fsub">${escapeHtml(t('Messages'))}</span></span>`;
    }
    const isProfile = this.mode === 'profile';
    this.composeBtn.style.display = isProfile ? 'none' : '';
    this.modeBtn.style.display = f && f.id ? '' : 'none';
    this.modeBtn.querySelector('.sc-mode-ic').innerHTML = icon(isProfile ? 'chat' : 'user');
    this.modeBtn.querySelector('.sc-mode-lbl').textContent = t(isProfile ? 'Back to Chat' : 'View Profile');
    this.modeBtn.title = t(isProfile ? 'Back to Chat' : 'View Profile');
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

    this.mode = params.mode === 'profile' ? 'profile' : 'chat';
    if (params.friend) {
      const fresh = friendsList().find((x) => x.id === params.friend.id);
      this.friend = fresh || params.friend;
    } else if (params.friendId) {
      this.friend = friendsList().find((x) => x.id === String(params.friendId)) || { id: String(params.friendId), name: params.friendName || '' };
    }
    loadFriends();
    this.syncUI();
    this.startStickLoop();

    requestAnimationFrame(async () => {
      if (!this.active || myOpen !== this._openGen) return;
      const top = this.barHeight();
      const friendId = (this.friend && this.friend.id) || '';
      const friendName = (this.friend && this.friend.name) || '';
      if (!params.forceNew) {
        const resumed = await api.steamChatResume({ mode: this.mode, friendId, friendName, top }).catch(() => false);
        if (resumed) return;
      }
      if (!this.active || myOpen !== this._openGen) return;
      await api.steamChatOpen({ mode: this.mode, friendId, friendName, top }).catch(() => {});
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
      api.steamChatClose().catch(() => {});
    } else {
      api.steamChatMinimize().catch(() => {});
    }
  }

  toggleMode() {
    if (!this.friend || !this.friend.id) return;
    sfx.tab();
    const next = this.mode === 'profile' ? 'chat' : 'profile';
    this.mode = next;
    this.syncUI();
    const url = next === 'profile' ? `https://steamcommunity.com/profiles/${this.friend.id}/` : 'https://steamcommunity.com/chat/';
    api.steamChatNavigate(url).catch(() => {});
    if (next === 'chat') {
      setTimeout(() => this.active && api.steamChatSelectFriend({ friendId: this.friend.id, friendName: this.friend.name || '' }).catch(() => {}), 600);
    }
    if (!this.cursorMode) this.setCursorMode(true);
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

  async openCompose() {
    if (!this.active || topOverlay()) return;
    if (this.mode === 'profile') this.toggleMode();
    sfx.select();
    const to = this.friend && this.friend.name ? t('Message {name}', { name: this.friend.name }) : t('Write Message');
    const msg = await textDialog({
      title: to,
      value: '',
      placeholder: t('Type a message…'),
      okLabel: t('Send'),
      anchor: this.composeBtn,
    });
    if (!msg || !this.active) return;
    api.steamChatSendMessage(msg).catch(() => {});
  }

  async openFriendPicker() {
    if (!this.active || topOverlay()) return;
    sfx.select();
    const list = friendsList();
    if (!list.length) {
      loadFriends({ refresh: true });
    }
    const items = list.slice(0, 30).map((f) => ({
      label: f.name,
      desc: presenceText(f),
      icon: f.game ? 'gamepad' : 'user',
      checked: !!(this.friend && this.friend.id === f.id),
      run: () => {
        this.friend = f;
        this.mode = 'chat';
        this.syncUI();
        api.steamChatResume({ mode: 'chat', friendId: f.id, friendName: f.name, top: this.barHeight() }).catch(() => {});
      },
    }));
    if (!items.length) {
      items.push({ label: t('Open Steam Chat'), icon: 'steam', run: () => api.steamChatNavigate('https://steamcommunity.com/chat/').catch(() => {}) });
    }
    optionsMenu({
      title: t('Switch Friend'),
      anchor: this.friendsBtn,
      wide: true,
      items,
    });
  }

  openMenu() {
    if (!this.active || topOverlay()) return;
    sfx.select();
    const f = this.friend;
    const isProf = this.mode === 'profile';
    const items = [
      !isProf ? { label: t('Write Message'), icon: 'chat', run: () => this.openCompose() } : null,
      { label: t('Switch Friend'), icon: 'friends', run: () => this.openFriendPicker() },
      f && f.id ? { label: t(isProf ? 'Back to Chat' : 'View Profile'), icon: isProf ? 'chat' : 'user', run: () => this.toggleMode() } : null,
      f && f.id ? { label: t('Open in Steam Client'), icon: 'external', run: () => openFriend(isProf ? 'profile' : 'message', f.id) } : null,
      { label: t('Keep Chat in Background'), icon: 'home', run: () => this.minimizeToBackground() },
      { label: t('Reload'), icon: 'refresh', run: () => api.steamChatNavigate('reload').catch(() => {}) },
      { label: t('Close Steam Chat'), icon: 'close', danger: true, run: () => this.exitApp() },
    ].filter(Boolean);
    optionsMenu({
      title: (f && f.name) || t('Steam Chat'),
      anchor: this.quickBtn,
      items,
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
        api.steamChatNavigate('back').catch(() => {});
        return true;
      case 'compose':
        this.openCompose();
        return true;
      case 'friends':
        this.openFriendPicker();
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
            if (sx || sy) api.steamChatEval(`window.__ps5ChatScroll && window.__ps5ChatScroll(${sx},${sy})`).catch(() => {});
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
        if (this.cursorMode) api.steamChatEval(`window.__ps5ChatScroll && window.__ps5ChatScroll(${-step},0)`).catch(() => {});
        else this.nav.move(-1) ? sfx.move() : sfx.bump();
        return true;
      case 'right':
        if (this.cursorMode) api.steamChatEval(`window.__ps5ChatScroll && window.__ps5ChatScroll(${step},0)`).catch(() => {});
        else this.nav.move(1) ? sfx.move() : sfx.bump();
        return true;
      case 'up':
        if (this.cursorMode) api.steamChatEval(`window.__ps5ChatScroll && window.__ps5ChatScroll(0,${-step})`).catch(() => {});
        else sfx.bump();
        return true;
      case 'down':
        if (!this.cursorMode) {
          sfx.move();
          this.setCursorMode(true);
        } else {
          api.steamChatEval(`window.__ps5ChatScroll && window.__ps5ChatScroll(0,${step})`).catch(() => {});
        }
        return true;
      case 'confirm':
        return this.dispatch('click');
      case 'l3':
        return this.dispatch('focusbar');
      case 'y':
        return this.dispatch('compose');
      case 'l1':
        return this.dispatch('friends');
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
