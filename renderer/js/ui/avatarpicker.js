// PS5-style Avatar Picker overlay: live circular preview on the left,
// bundled 210x210 WebP avatar grid on the right.

import { h } from '../util.js';
import { icon } from '../icons.js';
import { sfx } from '../sound.js';
import { api } from '../state.js';
import { mountOverlay } from './overlay.js';
import { showRing } from './focusfx.js';
import { renderHints } from './glyphs.js';
import { t } from '../i18n.js';
import { PRESET_AVATARS, avatarHtml, isUploadedAvatar } from './avatar.js';
import { profiles, activeProfileId, updateProfile } from '../profiles.js';

const COLS = 5;

export function openAvatarPicker(profileId = null) {
  const id = profileId || activeProfileId();
  const profile = profiles().find((p) => p.id === id) || profiles()[0];
  if (!profile) return Promise.resolve(null);

  return new Promise((resolve) => {
    let sel = 0;
    let items = [];
    let closed = false;

    const previewBox = h('div', { class: 'avp-preview-box' });
    const previewName = h('div', { class: 'avp-preview-name', text: profile.name || 'Player' });
    const previewCap = h('div', { class: 'avp-preview-cap' });

    const setPreview = (draft, caption) => {
      previewBox.innerHTML = avatarHtml('avp-preview-av', {
        name: profile.name,
        avatar: draft.avatar ?? profile.avatar ?? 0,
        image: draft.image !== undefined ? draft.image : profile.image,
      });
      previewCap.textContent = caption || '';
    };

    const grid = h('div', { class: 'avp-grid' });
    const hints = h('div', { class: 'avp-hints' });
    renderHints(hints, [
      ['confirm', 'Select'],
      ['back', 'Back'],
    ]);

    const panel = h(
      'div',
      { class: 'avp-panel' },
      h('div', { class: 'avp-left' }, previewBox, previewName, previewCap),
      h(
        'div',
        { class: 'avp-right' },
        h('div', { class: 'avp-head' }, h('div', { class: 'avp-title', text: t('Choose Avatar') })),
        grid,
        hints
      )
    );
    const root = h('div', { class: 'avp-overlay' }, panel);

    const applyFocus = (dir = '') => {
      items.forEach((el) => el.classList.remove('focused'));
      const el = items[sel];
      if (!el) return;
      el.classList.add('focused');
      el.scrollIntoView({ block: 'nearest' });
      showRing(el, dir || 'show');
      setPreview({ image: PRESET_AVATARS[sel] }, t('Avatar {n}', { n: sel + 1 }));
    };

    const buildGrid = () => {
      grid.innerHTML = '';
      items = [];
      const curIdx = PRESET_AVATARS.indexOf(profile.image);
      sel = curIdx >= 0 ? curIdx : 0;
      PRESET_AVATARS.forEach((src, i) => {
        const isCur = profile.image === src;
        const btn = h('button', {
          type: 'button',
          class: `avp-cell fx${isCur ? ' active' : ''}`,
        });
        btn.innerHTML = `<img src="${src}" alt="" loading="lazy" decoding="async" draggable="false">${isCur ? `<span class="avp-check">${icon('check')}</span>` : ''}`;
        btn.addEventListener('pointerenter', () => {
          if (closed) return;
          sel = i;
          applyFocus();
        });
        btn.addEventListener('click', () => choosePreset(src));
        grid.append(btn);
        items.push(btn);
      });
      grid.scrollTop = 0;
    };

    const done = (val) => {
      if (closed) return;
      closed = true;
      ov.close();
      resolve(val);
    };

    const choosePreset = async (src) => {
      sfx.select();
      const old = profile.image;
      await updateProfile(id, { image: src });
      if (isUploadedAvatar(old) && old !== src) api.removeProfileImage(old).catch(() => {});
      done(src);
    };

    root.addEventListener('click', (e) => {
      if (e.target === root) {
        sfx.back();
        done(null);
      }
    });

    const ov = mountOverlay(
      root,
      (action) => {
        if (closed) return true;
        if (action === 'back') {
          sfx.back();
          done(null);
          return true;
        }
        if (action === 'confirm') {
          choosePreset(PRESET_AVATARS[sel]);
          return true;
        }
        if (action === 'left') {
          if (sel % COLS > 0) {
            sel--;
            applyFocus('left');
            sfx.move();
          }
          return true;
        }
        if (action === 'right') {
          if (sel + 1 < items.length && sel % COLS < COLS - 1) {
            sel++;
            applyFocus('right');
            sfx.move();
          }
          return true;
        }
        if (action === 'up') {
          if (sel >= COLS) {
            sel -= COLS;
            applyFocus('up');
            sfx.move();
          }
          return true;
        }
        if (action === 'down') {
          if (sel + COLS < items.length) {
            sel += COLS;
            applyFocus('down');
            sfx.move();
          } else if (sel < items.length - 1) {
            sel = items.length - 1;
            applyFocus('down');
            sfx.move();
          }
          return true;
        }
        return false;
      },
      { dimApp: true }
    );

    setPreview(profile, profile.image ? t('Current Avatar') : t('Color {n}', { n: (profile.avatar || 0) + 1 }));
    buildGrid();
    requestAnimationFrame(() => applyFocus());
  });
}
