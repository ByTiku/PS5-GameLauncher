// The "game hub" content shown under the carousel (and in the stand-alone hub
// view): logo, description, Play / options buttons and activity cards.

import { h, escapeHtml, fmtPlaytime, timeAgo, fmtDate, fmtBytes } from '../util.js';
import { icon } from '../icons.js';
import { api, artUrl, state, on, emit, playtimeOf, lastActive, sourceName, gamesIn, sortGames, findGame, downloadFor, isInstalled, pushNotification } from '../state.js';
import { FocusList } from './overlay.js';
import { mouseActive } from '../input.js';
import { launchGame, gameOptions, isRunning } from './gameactions.js';
import { addGameFolder, addGameFiles, showGameLocation, browseFiles } from './filebrowser.js';
import { screenshotViewer, infoDialog, optionsMenu, preloadShot } from './dialogs.js';
import { tileArt } from './tiles.js';
import { preparePicture } from './pictures.js';
import { sliderHtml, setSlider, dragSlider } from './slider.js';
import { sys, mediaCommand, mediaPosition, seekLocal, selectSession, appName, fmtTime } from '../system.js';
import { t, language } from '../i18n.js';
import { ACTIVE, statusText, progressOf, fmtLeft, fmtSpeed, startUpdate, startInstall, pulsing } from './downloads.js';
import { ExploreHub } from './explore.js';
import { hasAchievements, cachedAchievements, achievementsFor, trophyBoxHtml, trophyCardHtml, openAchievements } from './achievements.js';
import { steam, friendsList, onlineCount } from '../steamfriends.js';
import { sfx } from '../sound.js';
import { musicState, musicServiceInfo } from '../music.js';

/*
 * Game logos are decoded before they go on screen. A picture the page shows
 * for the first time is otherwise decoded while the frame that shows it waits
 * (traced: a 1280 × 720 logo held a frame for 300 ms), which is a hitch when
 * moving through the games fast. Decoded ones are remembered; the next games'
 * logos are decoded ahead while nothing else happens (warmLogos).
 */
// Decoded into an ImageBitmap at the size it's shown (off the main thread) and
// drawn into a canvas: an <img>, even decoded beforehand, is decoded again by
// the compositor the first time it's drawn, and the frame waits for that.
const decodedLogos = new Map(); // url → Promise<ImageBitmap | null>

function decodeLogo(url) {
  let p = decodedLogos.get(url);
  if (p) {
    // Reusing a logo moves it to the back of the eviction queue.
    decodedLogos.delete(url);
    decodedLogos.set(url, p);
  } else {
    const attempt = (src) => {
      const img = new Image();
      img.src = src;
      return img.decode().then(() => {
        // Never larger than the logo's box (64 × 22rem) at up to twice its pixels.
        const k = Math.min(1, 1000 / img.naturalWidth, 360 / img.naturalHeight);
        return createImageBitmap(img, {
          resizeWidth: Math.max(1, Math.round(img.naturalWidth * k)),
          resizeHeight: Math.max(1, Math.round(img.naturalHeight * k)),
          resizeQuality: 'high',
        });
      });
    };
    p = preparePicture(url, { contain: [1000, 360] }).then((ready) => {
      if (ready) return ready.bmp;
      return attempt(url).catch(() => {
        const alt = window.appFallbackUrl ? window.appFallbackUrl(url) : null;
        return alt ? attempt(alt).catch(() => null) : null;
      });
    });
    p.then((bmp) => {
      if (!bmp && decodedLogos.get(url) === p) decodedLogos.delete(url);
    });
    decodedLogos.set(url, p);
    // Room for the default Home row and a few recent game pages.
    if (decodedLogos.size > 16) {
      const old = decodedLogos.keys().next().value;
      decodedLogos.get(old).then((b) => b && b.close());
      decodedLogos.delete(old);
    }
  }
  return p;
}

on('sleep', (asleep) => {
  if (!asleep) return;
  // Keep only the 6 most recent logos while gaming; close the rest to free VRAM/RAM.
  while (decodedLogos.size > 6) {
    const old = decodedLogos.keys().next().value;
    decodedLogos.get(old).then((b) => b && b.close());
    decodedLogos.delete(old);
  }
});

/** The logo as an element: shown once decoded (the name in its place if it can't be). */
function logoImage(url, name) {
  const wrap = h('div', { class: 'hub-logo-slot' });
  decodeLogo(url).then((bmp) => {
    if (!wrap.isConnected) return;
    let el;
    try {
      el = h('canvas', { class: 'hub-logo', title: name });
      el.width = bmp.width;
      el.height = bmp.height;
      el.getContext('2d').drawImage(bmp, 0, 0);
    } catch {
      el = h('div', { class: 'hub-title', text: name });
    }
    wrap.replaceWith(el);
  });
  return wrap;
}

/** Decode these logos in idle time, so selecting their games shows them at once. */
let warmGeneration = 0;
export function warmLogos(urls) {
  const generation = ++warmGeneration;
  const todo = urls.filter(Boolean).slice(0, 12).filter((u) => !decodedLogos.has(u));
  const next = () => {
    if (state.asleep || generation !== warmGeneration) return;
    const u = todo.shift();
    if (!u) return;
    decodeLogo(u).finally(() => (window.requestIdleCallback || setTimeout)(next));
  };
  (window.requestIdleCallback || setTimeout)(next);
}

const PINNED_STATE = { active: false, url: '', mode: '' };
export function getPinnedMediaState() {
  return PINNED_STATE;
}
on('browser:pinned', (st) => {
  if (!st) return;
  PINNED_STATE.active = !!st.active;
  if (st.url) {
    PINNED_STATE.url = st.url;
    localStorage.setItem('ps5.pinnedUrl', st.url);
  }
  if (st.mode) PINNED_STATE.mode = st.mode;
  if (PINNED_STATE.active) localStorage.setItem('ps5.pinnedSide', 'on');
  else localStorage.removeItem('ps5.pinnedSide');
  emit('browser-pinned', { ...PINNED_STATE });
});

const MINIMIZED_STATE = { active: false, url: '', mode: '' };
export function getMinimizedMediaState() {
  return MINIMIZED_STATE;
}
on('browser:minimized', (st) => {
  if (!st) return;
  MINIMIZED_STATE.active = !!st.active;
  MINIMIZED_STATE.url = st.url || '';
  MINIMIZED_STATE.mode = st.mode || '';
  emit('browser-minimized', { ...MINIMIZED_STATE });
});

export class HubPanel {
  /**
   * @param {{ onFocusRequest(zone:string, index:number):void, openView(name:string):void }} host
   */
  constructor(host) {
    this.host = host;
    this.item = null;
    this.main = h('div', { class: 'hub-main' });
    this.cardsRowsEl = h('div', { class: 'hub-rows' });
    this.cards = h('div', { class: 'hub-cards' }, this.cardsRowsEl);
    // Explore's widgets (home only: hosts that can focus them pass onWidgetFocus).
    this.explore = host.onWidgetFocus
      ? new ExploreHub({
          openView: (name, params) => host.openView(name, params),
          focusGame: (id) => host.focusGame(id),
          openQuick: (id, tab) => host.openQuick(id, tab),
          onFocusRequest: (i, how) => host.onWidgetFocus(i, how),
          openWidgetOptions: (w) => host.openWidgetOptions?.(w),
        })
      : null;
    this.el = h('div', { class: 'hub' }, this.main, this.cards, this.explore ? this.explore.el : null);
    this.actions = new FocusList([]);
    this.actionDefs = [];
    this.cardRows = [];
    this.rowEls = [];
    this.rowIndex = 0;
    this.rowCol = 0;
    this.cardsFocused = false;
    // A Steam update starting, moving on or finishing for the game shown.
    on('downloads', () => !state.asleep && this.el.closest('.view.active') && this.onDownloads());
    // Achievements unlocked while the game ran: shown again.
    on('achievements', (e) => {
      if (state.asleep || !this.el.closest('.view.active')) return;
      const g = this.item && this.item.type === 'game' ? this.item.game : null;
      if (g && String(g.steamAppId) === String(e.appId)) this.loadTrophies(g);
    });
    // Friends list loaded or updated: refresh the Friends Who Play card.
    on('steamfriends', () => {
      if (state.asleep || !this.el.closest('.view.active')) return;
      const g = this.item && this.item.type === 'game' ? this.item.game : null;
      if (g) this.refreshFriendsCard(findGame(g.id) || g);
    });
  }

  onDownloads() {
    if (!this.item || this.item.type !== 'game') return;
    const g = findGame(this.item.game.id) || this.item.game;
    const d = downloadFor(g);
    const mode = d ? (ACTIVE.has(d.status) ? 'active' : 'update') : isInstalled(g) ? 'play' : 'download';
    if (mode !== this.dlMode) {
      // Update ↔ Play: rebuild the buttons (focus stays on the same one).
      this.setItem({ ...this.item, game: g }, { animate: false });
      this.host.onDownloadsChanged && this.host.onDownloadsChanged();
      return;
    }
    this.paintDownload(d);
  }

  /** The progress strip under the buttons. */
  paintDownload(d) {
    const el = this.main.querySelector('.hub-dl');
    if (!el) return;
    const active = !!d && ACTIVE.has(d.status);
    el.classList.toggle('show', !!d);
    if (!d) return;
    el.querySelector('.hdl-state').textContent = statusText(d);
    const bits = [];
    if (active && d.total) bits.push(`${Math.floor(progressOf(d) * 100)}%`);
    if (d.status === 'downloading') bits.push(fmtSpeed(d.speed), fmtLeft(d.eta));
    if (!active && d.total) bits.push(t('{size} to download', { size: fmtBytes(d.total) }));
    el.querySelector('.hdl-info').textContent = bits.filter(Boolean).join(' · ');
    el.querySelector('.hdl-bar').style.display = active ? '' : 'none';
    el.querySelector('.hdl-bar').classList.toggle('pulse', pulsing(d));
    el.querySelector('.hdl-bar i').style.width = `${Math.max(1, progressOf(d) * 100)}%`;
    el.classList.toggle('error', d.status === 'error');
  }

  /** item: { type: 'game'|'library'|'explore'|'add', game? } */
  setItem(item, { animate = true } = {}) {
    const sameItem = !!(this.item && item && this.item.key && this.item.key === item.key);
    this.item = item;
    const keepAction = this.actions.index;
    this.main.innerHTML = '';
    this.cardsRowsEl.innerHTML = '';
    if (!item) {
      this.el.classList.remove('explore-on');
      return;
    }
    if (item.type === 'game') this.buildGame(item.game);
    else if (item.type === 'library') this.buildLibrary();
    else if (item.type === 'store') this.buildStore();
    else if (item.type === 'youtube' || item.type === 'browser') this.buildMediaApp(item.type);
    else if (item.type === 'applemusic' || item.type === 'spotify') this.buildMusicService(item.type);
    else if (item.type === 'mediaplayer') this.buildMediaPlayer();
    else if (item.type === 'explore') this.buildExplore(animate);
    else if (item.type === 'media-empty') this.buildMediaEmpty();
    else if (item.type === 'nowplaying') this.buildNowPlaying();
    else this.buildWelcome();

    this.el.classList.toggle('explore-on', item.type === 'explore');
    // All animated children are new. No layout read is needed to restart them.
    this.main.classList.toggle('enter', animate);
    this.renderActions(keepAction);
    this.renderCards(sameItem);
  }

  /* ---------------------------------------------------------------- */

  syncGameInPlace(g) {
    if (!this.item || this.item.type !== 'game' || !this.item.game || this.item.game.id !== g.id) return false;
    this.item = { ...this.item, game: g };
    if (this.dlMode !== 'play') return false;
    const running = isRunning(g);
    const stats = this.main.querySelector('.hub-stats');
    if (stats) {
      const oldPill = stats.querySelector('.pill.running');
      if (oldPill) oldPill.remove();
      const pt = playtimeOf(g);
      const ptSpan = stats.querySelector('.hub-pt .pill-val') || stats.querySelector('.hub-pt span');
      if (pt && ptSpan) ptSpan.textContent = fmtPlaytime(pt);
    }
    const btn = this.actions && this.actions.els && this.actions.els[0];
    if (btn) {
      const label = running ? 'Continue' : 'Play';
      const text = t(label);
      const span = btn.querySelector('span');
      if (span && span.textContent !== text) span.textContent = text;
      btn.title = text;
      if (this.actionDefs && this.actionDefs[0]) {
        this.actionDefs[0].label = label;
        this.actionDefs[0].run = (el) => launchGame(findGame(g.id) || g, { from: el });
      }
    }
    const prog = this.cardsRowsEl.querySelector('.card-progress');
    if (prog) {
      const pt = playtimeOf(g);
      const b = prog.querySelectorAll('.hp-stats b');
      if (b.length === 3) {
        b[0].textContent = pt ? fmtPlaytime(pt) : '—';
        b[1].textContent = lastActive(g) ? shortAgo(lastActive(g)) : '—';
        b[2].textContent = String(g.launchCount || 0);
      }
    }
    return true;
  }

  buildGame(g) {
    const logo = artUrl(g, 'logo');
    const desc = (g.meta && g.meta.description) || '';
    const running = isRunning(g);
    const titleEl = logo ? logoImage(logo, g.name) : h('div', { class: 'hub-title', text: g.name });
    const pt = playtimeOf(g);
    this.main.append(
      h('div', { class: 'hub-logo-wrap' }, titleEl),
      desc ? h('div', { class: 'hub-desc', text: desc }) : h('div', { class: 'hub-desc dim', text: g.metaStatus === 'pending' ? 'Fetching artwork and details…' : '' }),
      h(
        'div',
        { class: 'hub-stats' },
        isInstalled(g) ? null : h('div', { class: 'pill', html: `${icon('download')}<span>${escapeHtml(t('Not installed'))}</span>` }),
        pt ? h('div', { class: 'pill hub-pt', html: `${icon('clock')}<span class="pill-lbl">${escapeHtml(t('Played'))}</span><span class="pill-val">${fmtPlaytime(pt)}</span>` }) : null
      )
    );
    // Its Steam achievements: the PS5's trophy box. A game with trophies shows
    // that, one without its play time: one or the other.
    const trophies = hasAchievements(g) ? cachedAchievements(g) : null;
    const box = h('button', { class: 'pill hub-trophy', tabindex: -1, onclick: () => openAchievements(findGame(g.id) || g) });
    this.fillStatBox(box, trophies, hasAchievements(g) && !trophies);
    if (hasAchievements(g)) {
      const stats = this.main.querySelector('.hub-stats');
      const ptPill = stats.querySelector('.hub-pt');
      if (ptPill) stats.insertBefore(box, ptPill);
      else stats.append(box);
    }
    // A Steam update waiting: "Update" instead of "Play" (like the PS5).
    // While it downloads, the button opens Downloads and the strip below shows how far it is.
    const dl = downloadFor(g);
    this.dlMode = dl ? (ACTIVE.has(dl.status) ? 'active' : 'update') : isInstalled(g) ? 'play' : 'download';
    const primary = running
      ? { label: 'Continue', icon: 'play', primary: true, run: (el) => launchGame(findGame(g.id) || g, { from: el }) }
      : this.dlMode === 'update'
        ? { label: dl.status === 'error' ? 'Try Again' : 'Update', icon: 'download', primary: true, run: () => (isInstalled(g) ? startUpdate : startInstall)(findGame(g.id) || g) }
        : this.dlMode === 'active'
          ? { label: dl.status === 'paused' ? 'Resume' : 'View Download', icon: 'download', primary: true, run: () => (dl.status === 'paused' ? startUpdate(findGame(g.id) || g) : this.host.openView('downloads')) }
          : this.dlMode === 'download'
            ? { label: 'Download', icon: 'download', primary: true, run: () => startInstall(findGame(g.id) || g) }
            : { label: 'Play', icon: 'play', primary: true, run: (el) => launchGame(findGame(g.id) || g, { from: el }) };
    this.actionDefs = [primary, { icon: 'more', round: true, label: 'Options', run: (el) => gameOptions(findGame(g.id) || g, el) }];
    if (this.dlMode === 'active' && dl.status === 'paused' && isInstalled(g)) this.actionDefs.splice(1, 0, { label: 'Play', icon: 'play', run: (el) => launchGame(findGame(g.id) || g, { from: el }) });

    const shots = g.screenshots || [];
    const m = g.meta || {};
    const genres = Array.isArray(m.genres) ? m.genres.slice(0, 3).join(', ') : typeof m.genres === 'string' ? m.genres : '';
    const friendsCard = this.friendsCard(g);
    const row1Cards = [
      trophies && trophies.total ? this.trophyCard(g, trophies) : null,
      friendsCard,
      {
        cls: 'card-progress',
        html: `
          <div class="hp-top">${icon('clock')}</div>
          <div class="hp-title">${escapeHtml(t('Your Activity'))}</div>
          <div class="hp-stats">
            <span><b>${pt ? escapeHtml(fmtPlaytime(pt)) : '—'}</b><em>${escapeHtml(t('Play time'))}</em></span>
            <span><b>${lastActive(g) ? escapeHtml(shortAgo(lastActive(g))) : '—'}</b><em>${escapeHtml(t('Last played'))}</em></span>
            <span><b>${g.launchCount || 0}</b><em>${escapeHtml(t('Launches'))}</em></span>
          </div>`,
        run: (el) => launchGame(findGame(g.id) || g, { from: el }),
      },
    ].filter(Boolean);

    this.cardRows = [{ id: 'row1', cls: 'hr-row1', rowRem: 17.6, cards: row1Cards }];

    if (hasAchievements(g)) this.loadTrophies(g);
    if (shots.length) {
      this.cardRows.push({
        id: 'media',
        cls: 'hr-media',
        title: t('Media'),
        count: shots.length,
        rowRem: 27.2,
        cards: shots.slice(0, 12).map((s, idx) => ({
          cls: 'card-media-item',
          fullUrl: s.full,
          html: `<span class="shot-bg" style="background-image:url('${s.thumb}')"></span><span class="shot-idx">${idx + 1} / ${shots.length}</span>`,
          run: () => screenshotViewer(shots, idx),
        })),
      });
    }

    this.cardRows.push({
      id: 'info',
      cls: 'hr-info',
      title: t('Game and Legal Info'),
      rowRem: 43,
      cards: [
        {
          cls: 'card-overview',
          html: `
            <div class="card-head">${icon('info')}<span>${escapeHtml(t('Overview'))}</span></div>
            <div class="about-text-full">${escapeHtml(m.description || 'No description available yet. Use Options › Change Artwork › Find on Steam to match this game.')}</div>
            <div class="card-foot">${escapeHtml([m.developer, m.released ? new Date(m.released).getFullYear() : ''].filter(Boolean).join(' · '))}</div>`,
          run: () => this.showDetails(g),
        },
        {
          cls: 'card-specs',
          html: `
            <div class="card-head">${icon('folder')}<span>${escapeHtml(t('Game Details'))}</span></div>
            <dl class="kv kv-specs">
              <dt>${escapeHtml(t('Source'))}</dt><dd>${escapeHtml(sourceName(g))}</dd>
              ${m.publisher ? `<dt>${escapeHtml(t('Publisher'))}</dt><dd>${escapeHtml(m.publisher)}</dd>` : ''}
              ${m.released ? `<dt>${escapeHtml(t('Released'))}</dt><dd>${escapeHtml(fmtDate(m.released))}</dd>` : ''}
              ${genres ? `<dt>${escapeHtml(t('Genres'))}</dt><dd>${escapeHtml(genres)}</dd>` : ''}
            </dl>
            <div class="kv-sep"></div>
            <dl class="kv kv-specs">
              ${g.sizeOnDisk ? `<dt>${escapeHtml(t('Size'))}</dt><dd>${escapeHtml(fmtBytes(g.sizeOnDisk))}</dd>` : ''}
              ${g.steamAppId ? `<dt>${escapeHtml(t('Steam App'))}</dt><dd>${escapeHtml(g.steamAppId)}</dd>` : ''}
              ${!g.steamAppId && g.titleId ? `<dt>${escapeHtml(t('Title ID'))}</dt><dd>${escapeHtml(g.titleId)}</dd>` : ''}
            </dl>
            ${isInstalled(g) ? `<div class="card-foot">${icon('external')} ${escapeHtml(t('Open file location'))}</div>` : ''}`,
          run: () => (isInstalled(g) ? showGameLocation(g) : this.showDetails(g)),
        },
      ],
    });
  }

  friendsCard(g) {
    const st = steam.state;
    if (!st || !st.configured) {
      return {
        cls: 'card-friends',
        html: `
          <img class="hf-big" src="assets/friends/PS5FriendsBig.png" alt="">
          <div class="hf-top"><img class="hf-ic" src="assets/friends/PS5Friends.png" alt=""></div>
          <div class="hf-title">${escapeHtml(t('Friends Who Play'))}</div>
          <div class="hf-sub">${escapeHtml(t('Set up Steam Friends to see who’s online and what they play.'))}</div>`,
        run: () => this.host.openView('settings', { category: 'users', section: 'Steam Friends' }),
      };
    }
    const playing = g.steamAppId ? friendsList().filter((f) => String(f.gameId) === String(g.steamAppId)) : [];
    const on = onlineCount();
    const avHtml = playing.length
      ? `<span class="hf-avs">${playing
          .slice(0, 4)
          .map((f) => `<span class="hf-av">${f.avatar ? `<img src="${escapeHtml(f.avatar)}" alt="">` : escapeHtml((f.name || '?').slice(0, 1))}</span>`)
          .join('')}</span>`
      : '';
    const sub = playing.length === 1
      ? `${escapeHtml(playing[0].name)} · ${escapeHtml(t('{n} friend playing', { n: 1 }))}`
      : playing.length > 1
        ? escapeHtml(t('{n} friends playing', { n: playing.length }))
        : on
          ? escapeHtml(t(on === 1 ? '{n} friend online' : '{n} friends online', { n: on }))
          : escapeHtml(t('No friends playing right now'));
    return {
      cls: `card-friends${playing.length ? ' has-playing' : ''}`,
      html: `
        <img class="hf-big" src="assets/friends/PS5FriendsBig.png" alt="">
        <div class="hf-top"><img class="hf-ic" src="assets/friends/PS5Friends.png" alt="">${avHtml}</div>
        <div class="hf-title">${escapeHtml(t('Friends Who Play'))}</div>
        <div class="hf-sub">${sub}</div>`,
      run: () => (this.host.openQuick ? this.host.openQuick('party', 'friends') : this.host.openView('settings', { category: 'users', section: 'Steam Friends' })),
    };
  }

  refreshFriendsCard(g) {
    const row0 = this.cardRows[0];
    if (!row0 || row0.id !== 'row1') return;
    const next = this.friendsCard(g);
    const at = row0.cards.findIndex((c) => c.cls && c.cls.startsWith('card-friends'));
    if (next && at >= 0) {
      row0.cards[at] = next;
      const el = this.rowEls[0]?.cardEls[at];
      if (el) {
        el.className = `hub-card fx ${next.cls}${this.cardsFocused && this.rowIndex === 0 && this.rowCol === at ? ' focused' : ''}`;
        el.innerHTML = next.html;
      }
      return;
    }
    if (Boolean(next) === (at >= 0)) return;
    if (next) row0.cards.push(next);
    else row0.cards.splice(at, 1);
    this.cardsRowsEl.innerHTML = '';
    this.renderCards(true);
  }

  trophyCard(g, d) {
    return { cls: 'card-trophies', html: trophyCardHtml(d), run: () => openAchievements(findGame(g.id) || g) };
  }

  /**
   * Steam's answer for the game shown (quick: read from Steam on this PC):
   * the box and the card filled in, the card added or taken away when that
   * changed (focus stays on the same card).
   */
  loadTrophies(g) {
    achievementsFor(g, { rarity: true }).then((d) => {
      const cur = this.item && this.item.type === 'game' ? this.item.game : null;
      if (!cur || cur.id !== g.id) return;
      const has = !!(d && d.total);
      const box = this.main.querySelector('.hub-trophy');
      if (box) this.fillStatBox(box, d);
      const row0 = this.cardRows[0];
      if (!row0 || row0.id !== 'row1') return;
      const at = row0.cards.findIndex((c) => c.cls === 'card-trophies');
      if (has && at >= 0) {
        row0.cards[at] = this.trophyCard(g, d);
        const el = this.cardsRowsEl.querySelector('.card-trophies');
        if (el) el.innerHTML = row0.cards[at].html;
        return;
      }
      if (has === (at >= 0)) return;
      if (has) row0.cards.splice(0, 0, this.trophyCard(g, d));
      else row0.cards.splice(at, 1);
      if (this.rowIndex === 0) {
        this.rowCol = Math.max(0, Math.min(row0.cards.length - 1, has ? this.rowCol + 1 : this.rowCol > at ? this.rowCol - 1 : this.rowCol));
      }
      this.cardsRowsEl.innerHTML = '';
      this.renderCards(true);
    });
  }

  fillStatBox(box, d, pending = false) {
    const has = !!(d && d.total);
    if (has) box.innerHTML = trophyBoxHtml(d);
    box.classList.toggle('none', !has);
  }

  /** The Game Library tile: nothing here; Home shows the library's covers instead (PS5). */
  buildLibrary() {
    this.actionDefs = [];
    this.cardRows = [];
  }

  /** The Steam Store tile: what it is; ✕ or Down opens it (views/store.js). */
  buildMediaApp(kind) {
    const isYt = kind === 'youtube';
    const isPinned = PINNED_STATE.active && PINNED_STATE.mode === kind;
    const isMinimized = MINIMIZED_STATE.active && MINIMIZED_STATE.mode === kind;
    const title = isYt ? t('YouTube') : t('Web Browser');
    const desc = isYt
      ? t('Watch YouTube in console TV mode with built-in ad blocking.')
      : t('Browse the web with controller mouse support, bookmarks, and on-screen keyboard.');
    const minSub = isMinimized && MINIMIZED_STATE.url && !isYt ? MINIMIZED_STATE.url.replace(/^https?:\/\//, '') : '';
    const logoSrc = isYt ? 'media/apps/youtube-logo.webp' : 'media/apps/browser-logo.webp';
    this.main.append(
      h('div', { class: 'hub-logo-wrap' }, h('img', { class: 'hub-logo', src: logoSrc, alt: title, draggable: false })),
      h('div', { class: 'hub-desc', text: minSub || desc })
    );
    const resumeUrl = () => {
      const u = (isPinned ? PINNED_STATE.url : localStorage.getItem('ps5.pinnedUrl')) || '';
      if (isYt) {
        const m = u.match(/[?&]v=([a-zA-Z0-9_-]{11})/);
        const tm = u.match(/[?&#]t=(\d+)/);
        if (m) return `https://www.youtube.com/tv?v=${m[1]}${tm && Number(tm[1]) > 2 ? `&t=${tm[1]}s` : ''}`;
        return 'https://www.youtube.com/tv';
      }
      return u || 'https://www.google.com';
    };
    if (isPinned) {
      this.actionDefs = [
        {
          label: isYt ? 'Open Pinned Video' : 'Continue',
          icon: 'play',
          primary: true,
          run: () => this.host.openView('browser', { mode: kind, url: resumeUrl() }),
        },
        {
          label: 'Close',
          icon: 'close',
          run: () => api.browserUnpinSide().catch(() => {}),
        },
      ];
    } else if (isMinimized) {
      this.actionDefs = [
        {
          label: 'Continue',
          icon: 'play',
          primary: true,
          run: () => this.host.openView('browser', { mode: kind, resume: true }),
        },
        {
          label: 'Close',
          icon: 'close',
          run: () => api.browserClose().catch(() => {}),
        },
      ];
    } else {
      this.actionDefs = [
        {
          label: 'Launch',
          icon: 'play',
          primary: true,
          run: () => this.host.openView('browser', { mode: kind }),
        },
      ];
    }
    this.cardRows = [];
  }

  buildMusicService(service) {
    const info = musicServiceInfo(service);
    const isRunningHere = musicState.active && musicState.service === service;
    const nowText = isRunningHere && musicState.title
      ? `${musicState.title}${musicState.artist ? ` · ${musicState.artist}` : ''}`
      : t(info.desc);
    this.main.append(
      h(
        'div',
        { class: `hub-music-brand ${service}` },
        h('span', { class: 'hmb-ic', html: icon(info.icon) }),
        h('span', { class: 'hmb-name', text: info.name })
      ),
      h('div', { class: 'hub-desc', text: nowText })
    );
    if (isRunningHere) {
      this.actionDefs = [
        {
          label: 'Continue',
          icon: 'play',
          primary: true,
          run: () => this.host.openView('music', { service, resume: true }),
        },
        {
          label: 'Search Music',
          icon: 'search',
          run: () => this.host.openView('music', { service, resume: true, openSearch: true }),
        },
        {
          label: 'Close',
          icon: 'close',
          run: () => api.musicClose().catch(() => {}),
        },
      ];
    } else {
      this.actionDefs = [
        {
          label: 'Launch',
          icon: 'play',
          primary: true,
          run: () => this.host.openView('music', { service }),
        },
        {
          label: 'Search Music',
          icon: 'search',
          run: () => this.host.openView('music', { service, openSearch: true }),
        },
      ];
    }
    this.cardRows = [];
  }

  buildMediaPlayer() {
    const title = t('Media Player');
    this.main.append(
      h('div', { class: 'hub-logo-wrap' }, h('img', { class: 'hub-logo', src: 'media/apps/mediaplayer-logo.webp', alt: title, draggable: false })),
      h('div', { class: 'hub-desc', text: t('Play MKV, MP4, HEVC, 4K HDR videos with multi-audio tracks, subtitles, and GPU hardware decoding.') })
    );
    this.actionDefs = [
      {
        label: 'Open Media Player',
        icon: 'play',
        primary: true,
        run: () => this.host.openView('mediaplayer'),
      },
      {
        label: 'Open Video File…',
        icon: 'folder',
        run: async () => {
          const res = await browseFiles({
            title: t('Open Video File…'),
            mode: 'file',
            exts: ['.mkv', '.mp4', '.avi', '.mov', '.webm', '.ts', '.m2ts', '.flv', '.wmv', '.m4v'],
            key: 'mpv-open-file',
          });
          const p = Array.isArray(res) ? res[0] : res;
          if (p) this.host.openView('mediaplayer', { path: p });
        },
      },
    ];
    this.cardRows = [];
  }

  buildStore() {
    this.actionDefs = [];
    this.cardRows = [];
    this.main.append(
      h('div', { class: 'hub-logo-wrap' }, h('div', { class: 'hub-title big', text: t('Steam Store') })),
      h('div', { class: 'hub-desc', text: t('Find new games and deals on Steam. Buying happens in Steam; games you own and free games download from here.') })
    );
  }

  /** Explore: no buttons or cards, its widgets instead (ui/explore.js). */
  buildExplore(animate) {
    this.actionDefs = [];
    this.cardRows = [];
    if (!this.explore) return;
    this.explore.refresh();
    if (animate) {
      this.explore.el.classList.remove('enter');
      void this.explore.el.offsetWidth;
      this.explore.el.classList.add('enter');
    }
  }

  buildNowPlaying() {
    const m = sys.media || {};
    const cover = sys.art ? h('img', { class: 'np-cover', src: sys.art, alt: '' }) : h('div', { class: 'np-cover empty', html: icon('music') });
    this.main.append(
      h(
        'div',
        { class: 'hub-logo-wrap np-head' },
        cover,
        h(
          'div',
          { class: 'np-text' },
          h('div', { class: 'np-app', text: `${appName(m.app)} · ${t(m.status === 'Playing' ? 'Now playing' : m.status || '')}` }),
          h('div', { class: 'np-title', text: m.title || 'Unknown title' }),
          h('div', { class: 'np-artist', text: [m.artist, m.album].filter(Boolean).join(' · ') })
        )
      ),
      h('div', { class: 'np-progress' }, h('span', { class: 'np-t0' }), h('div', { class: 'np-bar', html: sliderHtml(0, 'thin') }), h('span', { class: 'np-t1' }))
    );
    const bar = this.main.querySelector('.np-bar');
    dragSlider(bar, (p) => {
      const cur = sys.media;
      if (!cur || !cur.canSeek || !(cur.duration > 0)) return;
      const sec = (p / 100) * cur.duration;
      seekLocal(sec);
      this.tickNowPlaying();
      clearTimeout(this.seekTimer);
      this.seekTimer = setTimeout(() => mediaCommand('seek', Math.round(sec)), 120);
    });
    const playing = m.status === 'Playing';
    this.actionDefs = [
      { label: playing ? 'Pause' : 'Play', icon: playing ? 'pause' : 'play', primary: true, withIcon: true, run: () => mediaCommand('toggle') },
      { icon: 'skipPrev', round: true, label: 'Previous', run: () => mediaCommand('prev') },
      { icon: 'skipNext', round: true, label: 'Next', run: () => mediaCommand('next') },
    ];
    const sessions = (m.sessions || []).filter((x) => x.app);
    if (sessions.length > 1) {
      this.actionDefs.push({
        icon: 'refresh',
        label: 'Switch Source',
        run: () => {
          const i = sessions.findIndex((x) => x.app === m.app);
          const next = sessions[(i + 1) % sessions.length];
          if (next) selectSession(next.app);
        },
      });
    }
    this.cardRows = [];
    this.tickNowPlaying();
  }

  tickNowPlaying() {
    if (!this.item || this.item.type !== 'nowplaying') return;
    const m = sys.media;
    if (!m || !m.active) return;
    // Playback changes update existing controls so tab-entry animations keep running.
    const playing = m.status === 'Playing';
    const label = playing ? 'Pause' : 'Play';
    const app = this.main.querySelector('.np-app');
    if (app) app.textContent = `${appName(m.app)} · ${t(playing ? 'Now playing' : m.status || '')}`;
    const action = this.actionDefs[0];
    if (action) {
      action.label = label;
      action.icon = playing ? 'pause' : 'play';
      const button = this.main.querySelector('.hub-actions .hub-btn.primary');
      if (button && button.title !== t(label)) {
        button.title = t(label);
        button.innerHTML = `${icon(action.icon)}<span>${escapeHtml(t(label))}</span>`;
      }
    }
    const pos = mediaPosition();
    setSlider(this.main.querySelector('.np-bar'), m.duration > 0 ? (pos / m.duration) * 100 : 0);
    const t0 = this.main.querySelector('.np-t0');
    const t1 = this.main.querySelector('.np-t1');
    if (t0) t0.textContent = fmtTime(pos);
    if (t1) t1.textContent = m.duration > 0 ? fmtTime(m.duration) : '';
  }

  buildMediaEmpty() {
    this.main.append(
      h('div', { class: 'hub-logo-wrap' }, h('div', { class: 'hub-title big', text: t('Media') })),
      h('div', {
        class: 'hub-desc',
        text: t('Keep apps like music, video and streaming services here. Open the options menu on any entry and choose “Move to Media”.'),
      })
    );
    this.actionDefs = [{ label: 'Open Library', icon: 'library', primary: true, run: () => this.host.openView('library', { tab: 'media' }) }];
    this.cardRows = [];
  }

  buildWelcome() {
    this.main.append(
      h('div', { class: 'hub-logo-wrap' }, h('div', { class: 'hub-title big', text: t('Welcome') })),
      h('div', {
        class: 'hub-desc',
        text: t('Add your games to get started. Choose a folder that contains game shortcuts, or scan Steam and Epic Games. Banners, hero art and logos are downloaded automatically.'),
      })
    );
    this.actionDefs = [
      { label: 'Add Game Folder', icon: 'folderPlus', primary: true, run: () => addGameFolder() },
      { label: 'Scan for Games', icon: 'refresh', run: () => api.scan() },
    ];
    this.cardRows = [];
  }

  /* ---------------------------------------------------------------- */

  renderActions(keep = 0) {
    const row = h('div', { class: 'hub-actions' });
    const els = this.actionDefs.map((a, i) => {
      const el = h('button', {
        class: `hub-btn${a.primary ? ' primary' : ''}${a.round ? ' round' : ''} fx`,
        html: `${a.round ? icon(a.icon) : `${a.primary && !a.withIcon ? '' : icon(a.icon)}<span>${escapeHtml(t(a.label))}</span>`}`,
        title: t(a.label),
        onmouseenter: () => mouseActive() && this.host.onFocusRequest('actions', i, 'hover'),
        onclick: () => {
          this.host.onFocusRequest('actions', i, 'click');
          this.activateAction(i);
        },
      });
      return el;
    });
    row.append(...els);
    this.main.append(row);
    if (this.item && this.item.type === 'game') {
      this.main.append(
        h('div', { class: 'hub-dl' }, h('div', { class: 'hdl-text' }, h('span', { class: 'hdl-state' }), h('span', { class: 'hdl-info' })), h('div', { class: 'hdl-bar' }, h('i')))
      );
      this.paintDownload(downloadFor(findGame(this.item.game.id) || this.item.game));
    }
    const wasFocused = this.actions.current && this.actions.current.classList.contains('focused');
    this.actions = new FocusList(els, { index: Math.min(Math.max(keep, 0), els.length - 1) });
    if (!wasFocused) this.actions.blur();
  }

  renderCards(keepScroll = false) {
    this.rowEls = [];
    let yRem = 0;
    const rows = this.cardRows.filter((r) => r.cards.length > 0);
    this.cardRows = rows;
    rows.forEach((rowDef, rIdx) => {
      const cardEls = rowDef.cards.map((c, cIdx) => {
        const el = h('button', {
          class: `hub-card fx ${c.cls || ''}`,
          html: c.html || '',
          onmouseenter: () => mouseActive() && this.host.onFocusRequest('cards', [rIdx, cIdx], 'hover'),
          onclick: () => {
            this.host.onFocusRequest('cards', [rIdx, cIdx], 'click');
            this.activateCard(rIdx, cIdx);
          },
        });
        if (c.build) el.append(c.build());
        el.style.animationDelay = `${0.04 * (rIdx * 3 + cIdx)}s`;
        return el;
      });
      const trackEl = h('div', { class: 'hub-cards-track' }, ...cardEls);
      const secEl = h(
        'div',
        { class: `hub-row ${rowDef.cls || ''}` },
        rowDef.title
          ? h('div', { class: 'hub-row-head' }, h('span', { text: rowDef.title }), rowDef.count != null ? h('em', { text: String(rowDef.count) }) : null)
          : null,
        trackEl
      );
      this.cardsRowsEl.append(secEl);
      this.rowEls.push({ trackEl, cardEls, yRem });
      yRem += (rowDef.rowRem || 20) + 3.4;
    });
    this.cards.classList.toggle('empty', !rows.length);
    if (!keepScroll) {
      this.rowIndex = 0;
      this.rowCol = 0;
      this.cardsRowsEl.style.transform = '';
    } else {
      this.rowIndex = Math.max(0, Math.min(this.rowIndex, Math.max(0, rows.length - 1)));
      const curRow = rows[this.rowIndex];
      this.rowCol = curRow ? Math.max(0, Math.min(this.rowCol, curRow.cards.length - 1)) : 0;
      this.scrollCardRow(this.rowIndex, this.rowCol);
    }
    this.syncCardFocus();
  }

  get currentCardEl() {
    return this.rowEls[this.rowIndex]?.cardEls[this.rowCol] || null;
  }

  syncCardFocus() {
    for (let r = 0; r < this.rowEls.length; r++) {
      const els = this.rowEls[r].cardEls;
      for (let c = 0; c < els.length; c++) {
        els[c].classList.toggle('focused', this.cardsFocused && r === this.rowIndex && c === this.rowCol);
      }
    }
    const mediaDeep = !!(this.cardsFocused && this.rowIndex >= 1);
    this.el.classList.toggle('cards-deep', mediaDeep);
    const view = this.el.closest('.view');
    if (view) view.classList.toggle('cards-deep', mediaDeep);
  }

  focusCards(row = this.rowIndex, col = this.rowCol) {
    if (!this.cardRows.length) return;
    this.rowIndex = Math.max(0, Math.min(row, this.cardRows.length - 1));
    const len = this.cardRows[this.rowIndex].cards.length;
    this.rowCol = Math.max(0, Math.min(col, Math.max(0, len - 1)));
    this.cardsFocused = true;
    this.syncCardFocus();
    this.scrollCardRow(this.rowIndex, this.rowCol);
  }

  blurCards() {
    this.cardsFocused = false;
    this.syncCardFocus();
  }

  moveCard(action) {
    if (!this.cardRows.length) return false;
    if (action === 'left' || action === 'right') {
      const delta = action === 'left' ? -1 : 1;
      const len = this.cardRows[this.rowIndex].cards.length;
      const next = this.rowCol + delta;
      if (next < 0 || next >= len) {
        sfx.bump();
        return true;
      }
      this.focusCards(this.rowIndex, next);
      sfx.move();
      return true;
    }
    if (action === 'down') {
      if (this.rowIndex >= this.cardRows.length - 1) {
        sfx.bump();
        return true;
      }
      const nr = this.rowIndex + 1;
      const nc = Math.min(this.rowCol, this.cardRows[nr].cards.length - 1);
      this.focusCards(nr, nc);
      sfx.move();
      return true;
    }
    if (action === 'up') {
      if (this.rowIndex === 0) return false;
      const pr = this.rowIndex - 1;
      const pc = Math.min(this.rowCol, this.cardRows[pr].cards.length - 1);
      this.focusCards(pr, pc);
      sfx.move();
      return true;
    }
    return false;
  }

  scrollCardRow(rIdx, cIdx) {
    const rowObj = this.rowEls[rIdx];
    const rowDef = this.cardRows[rIdx];
    if (!rowObj) return;
    if (rowDef?.id === 'media') {
      const c = rowDef.cards[cIdx];
      if (c?.fullUrl) preloadShot(c.fullUrl);
      if (rowDef.cards[cIdx + 1]?.fullUrl) preloadShot(rowDef.cards[cIdx + 1].fullUrl);
    }
    const y = rowObj.yRem || 0;
    this.cardsRowsEl.style.transform = y ? `translateY(${-y}rem)` : '';
    const el = rowObj.cardEls[cIdx];
    if (!el) return;
    const vw = this.cards.clientWidth;
    const left = el.offsetLeft;
    const right = left + el.offsetWidth;
    const track = rowObj.trackEl;
    const cur = -(parseFloat((track.style.transform.match(/-?[\d.]+/) || [0])[0]) || 0);
    let next = cur;
    const pad = vw * 0.09;
    if (right - cur > vw - pad) next = right - vw + pad;
    if (left - cur < pad) next = Math.max(0, left - pad);
    track.style.transform = `translateX(${-next}px)`;
  }

  /** from: what was pressed instead of the button (a game's cover on the home screen). */
  activateAction(i, from = null) {
    const a = this.actionDefs[i];
    if (a && a.run) a.run(from || this.actions.els[i]);
  }

  activateCard(rIdx = this.rowIndex, cIdx = this.rowCol) {
    const c = this.cardRows[rIdx]?.cards[cIdx];
    const el = this.rowEls[rIdx]?.cardEls[cIdx];
    if (c && c.run) c.run(el);
  }

  hasCards() {
    return this.cardRows.some((r) => r.cards.length > 0);
  }

  showDetails(g) {
    const m = g.meta || {};
    const rows = [
      ['Developer', m.developer],
      ['Publisher', m.publisher],
      ['Franchise', m.franchise],
      ['Released', m.released ? fmtDate(m.released) : ''],
      ['Source', sourceName(g)],
      ['Steam App ID', g.steamAppId],
      ['Title ID', g.titleId],
      ['Install folder', g.installDir],
      [g.source === 'emulator' ? 'Game File' : 'Shortcut', g.path],
      ['Launch', g.launch ? g.launch.target : ''],
    ].filter(([, v]) => v);
    infoDialog({
      title: g.name,
      html: `${m.description ? `<p>${escapeHtml(m.description)}</p>` : ''}<dl class="kv big">${rows.map(([k, v]) => `<dt>${escapeHtml(t(k))}</dt><dd>${escapeHtml(v)}</dd>`).join('')}</dl>`,
    });
  }
}

function shortAgo(ts) {
  const days = Math.floor((Date.now() - ts) / 86400000);
  if (days < 1) return t('Today');
  if (days === 1) return t('Yesterday');
  if (days < 30) return t('{n}d ago', { n: days });
  return new Date(ts).toLocaleDateString(language(), { month: 'short', day: 'numeric' });
}

export async function addGamesMenu(anchor, beforeBrowse = () => {}) {
  const { optionsMenu } = await import('./dialogs.js');
  return optionsMenu({
    title: 'Add Games',
    anchor,
    items: [
      { label: 'Add Game Folder…', icon: 'folderPlus', run: () => { beforeBrowse(); return addGameFolder(); } },
      { label: 'Add Games from Files…', icon: 'file', run: () => { beforeBrowse(); return addGameFiles(); } },
      { label: 'Scan for Games Now', icon: 'refresh', run: () => api.scan() },
    ],
  });
}

export { timeAgo };
