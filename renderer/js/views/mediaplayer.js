import { h, escapeHtml, fmtBytes } from '../util.js';
import { icon } from '../icons.js';
import { api, state, on, emit } from '../state.js';
import { sfx } from '../sound.js';
import { mouseActive } from '../input.js';
import { FocusList } from '../ui/overlay.js';
import { optionsMenu } from '../ui/dialogs.js';
import { browseFiles } from '../ui/filebrowser.js';
import { renderHints } from '../ui/glyphs.js';
import { themeFocus } from '../thememusic.js';
import { toast } from '../ui/toast.js';
import { t } from '../i18n.js';

const VIDEO_EXTS = [
  '.mkv', '.mp4', '.avi', '.mov', '.webm', '.ts', '.m2ts', '.mts',
  '.flv', '.wmv', '.m4v', '.mpg', '.mpeg', '.vob', '.ogm', '.rmvb', '.3gp',
];

function fmtDur(sec) {
  if (!Number.isFinite(sec) || sec <= 0) return '0:00';
  const s = Math.floor(sec);
  const h0 = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const rem = s % 60;
  if (h0 > 0) return `${h0}:${String(m).padStart(2, '0')}:${String(rem).padStart(2, '0')}`;
  return `${m}:${String(rem).padStart(2, '0')}`;
}

export class MediaPlayerView {
  constructor(router) {
    this.name = 'mediaplayer';
    this.router = router;
    this.active = false;
    this.zone = 'files'; // 'places' | 'files'
    this.mode = 'recent'; // 'recent' | 'folder'
    this.dir = '';
    this.parentDir = null;
    this.places = [];
    this.items = [];
    this.placeEls = [];
    this.itemEls = [];
    this.mpvReady = null;
    this.lastFolder = localStorage.getItem('ps5.mpv.lastDir') || '';

    this.statusBadge = h('div', { class: 'mp-engine-pill' });
    this.pathBar = h('div', { class: 'mp-path-bar' });
    this.openFileBtn = h('button', {
      class: 'mp-open-btn fx',
      html: `${icon('folder')}<span>${escapeHtml(t('Open Video File…'))}</span>`,
      onclick: () => this.pickFile(),
    });
    this.header = h(
      'header',
      { class: 'mp-header' },
      h('div', { class: 'mp-title-group' },
        h('div', { class: 'mp-badge', html: icon('playSolid') }),
        h('h1', { class: 'mp-title', text: t('Media Player') }),
        this.statusBadge
      ),
      this.openFileBtn
    );

    this.placesList = h('div', { class: 'mp-places' });
    this.filesList = h('div', { class: 'mp-files' });
    this.filesWrap = h('div', { class: 'mp-files-wrap' }, this.filesList);
    this.empty = h('div', { class: 'mp-empty' });
    this.hints = h('div', { class: 'gal-hints mp-hints' });

    this.el = h(
      'section',
      { class: 'view mp-view' },
      this.header,
      this.pathBar,
      h('div', { class: 'mp-body' },
        this.placesList,
        h('div', { class: 'mp-right' }, this.filesWrap, this.empty)
      ),
      this.hints
    );

    this.placeNav = new FocusList([], { onChange: () => this.syncHints() });
    this.fileNav = new FocusList([], {
      onChange: () => {
        this.scrollFiles();
        this.syncHints();
      },
    });

    this.filesWrap.addEventListener('wheel', (e) => {
      if (!this.itemEls.length) return;
      const i = Math.max(0, Math.min(this.itemEls.length - 1, this.fileNav.index + (e.deltaY > 0 ? 1 : -1)));
      if (i !== this.fileNav.index) {
        this.setZone('files');
        this.fileNav.set(i);
      }
    }, { passive: true });

    api.on('mpv:closed', () => {
      state.mpvPlaying = false;
      emit('mpv-playing', false);
      if (this.active) {
        themeFocus(null);
        this.reloadCurrent();
      }
    });
  }

  clearFocus(fl) {
    if (fl.current) fl.current.classList.remove('focused');
    fl.index = -1;
  }

  setZone(z, idx = null) {
    this.zone = z;
    if (z === 'places') {
      this.clearFocus(this.fileNav);
      this.placeNav.set(idx != null ? idx : Math.max(0, this.placeNav.index));
    } else {
      this.clearFocus(this.placeNav);
      if (this.itemEls.length) {
        this.fileNav.set(idx != null ? idx : Math.max(0, this.fileNav.index));
      } else {
        this.zone = 'places';
        this.placeNav.set(Math.max(0, this.placeNav.index));
      }
    }
    this.syncHints();
  }

  async checkEngine() {
    try {
      const info = await api.mpvAvailable();
      this.mpvReady = info;
      if (info && info.installed) {
        this.statusBadge.className = 'mp-engine-pill ok';
        this.statusBadge.textContent = 'libmpv GPU Ready';
      } else {
        this.statusBadge.className = 'mp-engine-pill warn';
        this.statusBadge.textContent = t('libmpv-2.dll missing');
      }
    } catch {
      this.mpvReady = { installed: false };
      this.statusBadge.className = 'mp-engine-pill warn';
      this.statusBadge.textContent = t('libmpv-2.dll missing');
    }
  }

  async loadPlaces() {
    const myGen = (this.placesGen = (this.placesGen || 0) + 1);
    const places = [{ key: 'recent', label: t('Recent Videos'), path: '', icon: 'clock', kind: 'recent' }];
    try {
      const list = await api.fsPlaces();
      if (myGen !== this.placesGen || !this.active) return;
      if (Array.isArray(list)) {
        for (const p of list) {
          places.push({
            key: `fs:${p.path}`,
            label: p.name || p.path,
            path: p.path,
            icon: p.kind === 'drive' ? 'storage' : 'folder',
            kind: 'folder',
          });
        }
      }
    } catch {}
    this.places = places;
    this.placeEls = places.map((pl, i) => {
      const el = h('button', {
        class: `mp-place fx fx-in${this.isPlaceActive(pl) ? ' active' : ''}`,
        html: `${icon(pl.icon)}<span>${escapeHtml(pl.label)}</span>`,
        onclick: () => {
          this.setZone('places', i);
          this.activatePlace(pl);
        },
        onmouseenter: () => mouseActive() && this.setZone('places', i),
      });
      return el;
    });
    this.placesList.replaceChildren(...this.placeEls);
    const activeIdx = Math.max(0, places.findIndex((p) => this.isPlaceActive(p)));
    this.placeNav.setItems(this.placeEls, activeIdx);
    if (this.zone === 'files') this.clearFocus(this.placeNav);
  }

  isPlaceActive(pl) {
    if (this.mode === 'recent') return pl.kind === 'recent';
    return pl.path && this.dir && this.dir.toLowerCase() === pl.path.toLowerCase();
  }

  async activatePlace(pl) {
    sfx.select();
    if (pl.kind === 'recent') {
      await this.loadRecent();
    } else {
      await this.loadDir(pl.path);
    }
    this.updatePlaceActive();
    if (this.itemEls.length) this.setZone('files', 0);
  }

  updatePlaceActive() {
    this.placeEls.forEach((el, i) => el.classList.toggle('active', this.isPlaceActive(this.places[i])));
  }

  async reloadCurrent() {
    if (this.mode === 'recent') await this.loadRecent(true);
    else if (this.dir) await this.loadDir(this.dir, true);
  }

  async loadRecent(keepFocus = false) {
    const myGen = (this.navGen = (this.navGen || 0) + 1);
    this.mode = 'recent';
    this.dir = '';
    this.parentDir = null;
    this.pathBar.textContent = t('Recent Videos');
    this.updatePlaceActive();

    let hist = [];
    try {
      hist = (await api.mpvHistory()) || [];
    } catch {}
    if (myGen !== this.navGen || !this.active) return;

    this.items = hist.map((v) => ({
      kind: 'video',
      name: v.name || v.path,
      path: v.path,
      ext: (v.path.split('.').pop() || '').toUpperCase(),
      pos: Number(v.pos) || 0,
      duration: Number(v.duration) || 0,
      recent: true,
    }));

    if (!this.items.length && this.lastFolder && !keepFocus) {
      await this.loadDir(this.lastFolder);
      return;
    }

    this.renderItems(keepFocus);
  }

  async loadDir(dirPath, keepFocus = false) {
    const myGen = (this.navGen = (this.navGen || 0) + 1);
    this.mode = 'folder';
    try {
      const res = await api.mpvListDir(dirPath || null);
      if (myGen !== this.navGen || !this.active) return;
      this.dir = res.dir || '';
      this.parentDir = res.parent || null;
      if (this.dir) {
        this.lastFolder = this.dir;
        try { localStorage.setItem('ps5.mpv.lastDir', this.dir); } catch {}
      }
      this.pathBar.textContent = this.dir;
      this.updatePlaceActive();

      const items = [];
      if (this.parentDir) {
        items.push({ kind: 'up', name: '..', path: this.parentDir });
      }
      for (const d of res.dirs || []) {
        items.push({ kind: 'dir', name: d.name, path: d.path });
      }
      for (const v of res.videos || []) {
        items.push({
          kind: 'video',
          name: v.name,
          path: v.path,
          ext: v.ext || '',
          size: v.size || 0,
          pos: Number(v.pos) || 0,
          duration: Number(v.duration) || 0,
        });
      }
      this.items = items;
      this.renderItems(keepFocus);
    } catch (e) {
      toast({ title: t('Media Player'), body: String(e), icon: 'info' });
    }
  }

  renderItems(keepFocus = false) {
    const prevPath = keepFocus && this.fileNav.current ? this.fileNav.current.dataset.path : null;
    this.itemEls = this.items.map((it, i) => {
      const isVid = it.kind === 'video';
      const pct = isVid && it.duration > 5 && it.pos > 2 ? Math.min(100, Math.round((it.pos / it.duration) * 100)) : 0;
      const metaParts = [];
      if (isVid && it.ext) metaParts.push(`<span class="mp-ext">${escapeHtml(it.ext)}</span>`);
      if (isVid && it.size) metaParts.push(`<span>${escapeHtml(fmtBytes(it.size))}</span>`);
      if (pct > 0) metaParts.push(`<span class="mp-resume-txt">${escapeHtml(t('Resume at {t}', { t: fmtDur(it.pos) }))} / ${escapeHtml(fmtDur(it.duration))}</span>`);
      else if (isVid && it.duration > 0) metaParts.push(`<span>${escapeHtml(fmtDur(it.duration))}</span>`);

      const el = h('button', {
        class: `mp-row fx fx-in ${it.kind}`,
        dataset: { path: it.path || '' },
        html: `
          <span class="mp-row-ic">${icon(it.kind === 'up' ? 'back' : it.kind === 'dir' ? 'folder' : 'playSolid')}</span>
          <span class="mp-row-main">
            <span class="mp-row-name">${escapeHtml(it.kind === 'up' ? t('Parent Folder') : it.name)}</span>
            ${metaParts.length ? `<span class="mp-row-meta">${metaParts.join('')}</span>` : ''}
            ${pct > 0 ? `<span class="mp-row-bar"><i style="width:${pct}%"></i></span>` : ''}
          </span>`,
        onclick: () => {
          this.setZone('files', i);
          this.activateItem(it);
        },
        onmouseenter: () => mouseActive() && this.setZone('files', i),
      });
      return el;
    });

    this.filesList.replaceChildren(...this.itemEls);
    this.empty.style.display = this.itemEls.length ? 'none' : '';
    if (!this.itemEls.length) {
      this.empty.innerHTML = `
        <div class="le-icon">${icon('play')}</div>
        <div class="le-title">${escapeHtml(t(this.mode === 'recent' ? 'No recent videos' : 'No videos in this folder'))}</div>
        <div class="le-text">${escapeHtml(t('Select a folder on the left or choose Open Video File… to play MKV, MP4, AVI, MOV, HEVC, and more.'))}</div>`;
    }

    const idx = prevPath ? Math.max(0, this.items.findIndex((x) => x.path === prevPath)) : 0;
    this.fileNav.setItems(this.itemEls, idx);
    if (this.zone === 'places' || !this.itemEls.length) {
      this.clearFocus(this.fileNav);
      if (!this.itemEls.length) this.setZone('places');
    }
    this.scrollFiles();
    this.syncHints();
  }

  scrollFiles() {
    const el = this.fileNav.current;
    if (!el) {
      this.filesList.style.transform = '';
      return;
    }
    const view = this.filesWrap.clientHeight;
    const top = el.offsetTop;
    const cur = -(parseFloat((this.filesList.style.transform.match(/-?[\d.]+/) || [0])[0]) || 0);
    let next = cur;
    const pad = view * 0.16;
    if (top + el.offsetHeight - cur > view - pad) next = top + el.offsetHeight - view + pad;
    if (top - cur < pad * 0.5) next = Math.max(0, top - pad * 0.5);
    this.filesList.style.transform = `translateY(${-next}px)`;
  }

  async activateItem(it, fromStart = false) {
    if (!it) return;
    if (it.kind === 'up' || it.kind === 'dir') {
      sfx.select();
      await this.loadDir(it.path);
      return;
    }
    await this.playVideo(it.path, fromStart ? 0 : it.pos || 0);
  }

  async playVideo(path, startSec = 0) {
    sfx.select();
    themeFocus(null);
    state.mpvPlaying = true;
    emit('mpv-playing', true);
    const playlist = this.items.filter((x) => x.kind === 'video').map((x) => x.path);
    try {
      await api.mpvOpen(path, {
        startSec: startSec > 2 ? startSec : 0,
        playlist: playlist.length ? playlist : [path],
      });
    } catch (e) {
      state.mpvPlaying = false;
      emit('mpv-playing', false);
      toast({
        title: t('Playback Error'),
        body: String(e),
        icon: 'info',
      });
    }
  }

  async pickFile() {
    sfx.select();
    const res = await browseFiles({
      title: t('Open Video File…'),
      mode: 'file',
      exts: VIDEO_EXTS,
      key: 'mpv-open-file',
      start: this.dir || undefined,
    });
    if (!res) return;
    const picked = Array.isArray(res) ? res[0] : res;
    if (picked) await this.playVideo(picked, 0);
  }

  async openOptions() {
    const cur = this.zone === 'files' ? this.items[this.fileNav.index] : null;
    const items = [];
    if (cur && cur.kind === 'video') {
      if (cur.pos > 2) {
        items.push({ label: t('Resume Playback'), run: () => this.activateItem(cur, false) });
      }
      items.push({ label: t('Play from Beginning'), run: () => this.activateItem(cur, true) });
      if (cur.recent) {
        items.push({
          label: t('Remove from History'),
          run: async () => {
            await api.mpvClearHistory(cur.path).catch(() => {});
            await this.reloadCurrent();
          },
        });
      }
    }
    items.push({ label: t('Open Video File…'), run: () => this.pickFile() });
    if (this.mode === 'recent' && this.items.length) {
      items.push({
        label: t('Clear History'),
        danger: true,
        run: async () => {
          await api.mpvClearHistory().catch(() => {});
          await this.reloadCurrent();
        },
      });
    }
    if (!items.length) return sfx.bump();
    sfx.optionsOpen ? sfx.optionsOpen() : sfx.select();
    const anchor = (this.zone === 'files' ? this.fileNav.current : this.placeNav.current) || this.openFileBtn;
    const choice = await optionsMenu({
      title: t('Options'),
      anchor,
      items: items.map((it, idx) => ({ label: it.label, value: idx, danger: !!it.danger })),
    });
    if (choice && items[choice.value]) await items[choice.value].run();
  }

  syncHints() {
    renderHints(this.hints, [
      ['confirm', 'Play / Open'],
      ['options', 'Options'],
      ['triangle', 'Open Video File…'],
      ['back', 'Back'],
    ]);
  }

  async show(params = {}) {
    this.active = true;
    themeFocus(null);
    await this.checkEngine();
    await this.loadPlaces();
    if (params.path) {
      await this.playVideo(params.path, params.startSec || 0);
      await this.loadRecent(true);
    } else if (params.dir) {
      await this.loadDir(params.dir);
    } else {
      await this.loadRecent();
    }
    this.syncHints();
  }

  hide() {
    this.active = false;
  }

  handle(action) {
    if (action === 'back') {
      if (this.zone === 'files' && this.mode === 'folder' && this.parentDir) {
        sfx.back();
        this.loadDir(this.parentDir);
        return true;
      }
      sfx.back();
      this.router.back();
      return true;
    }
    if (action === 'triangle') {
      this.pickFile();
      return true;
    }
    if (action === 'options') {
      this.openOptions();
      return true;
    }
    if (this.zone === 'places') {
      if (action === 'up' || action === 'down') {
        if (this.placeNav.move(action === 'up' ? -1 : 1)) sfx.move();
        else sfx.bump();
        return true;
      }
      if (action === 'right') {
        if (this.itemEls.length) {
          sfx.move();
          this.setZone('files', 0);
        } else sfx.bump();
        return true;
      }
      if (action === 'confirm') {
        const pl = this.places[this.placeNav.index];
        if (pl) this.activatePlace(pl);
        return true;
      }
    } else {
      if (action === 'up' || action === 'down') {
        if (this.fileNav.move(action === 'up' ? -1 : 1)) sfx.move();
        else sfx.bump();
        return true;
      }
      if (action === 'left') {
        sfx.move();
        this.setZone('places');
        return true;
      }
      if (action === 'confirm') {
        const it = this.items[this.fileNav.index];
        if (it) this.activateItem(it);
        return true;
      }
    }
    return false;
  }
}
