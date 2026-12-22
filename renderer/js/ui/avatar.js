import { escapeHtml } from '../util.js';
import { state } from '../state.js';

export const AVATARS = [
  'linear-gradient(135deg,#3b82f6,#7c3aed)',
  'linear-gradient(135deg,#f97316,#db2777)',
  'linear-gradient(135deg,#10b981,#0ea5e9)',
  'linear-gradient(135deg,#eab308,#ef4444)',
  'linear-gradient(135deg,#6366f1,#ec4899)',
  'linear-gradient(135deg,#14b8a6,#84cc16)',
  'linear-gradient(135deg,#64748b,#0f172a)',
  'linear-gradient(135deg,#f43f5e,#8b5cf6)',
];

export const PRESET_AVATARS = Array.from(
  { length: 75 },
  (_, i) => `media/avatars/av-${String(i + 1).padStart(2, '0')}.webp`
);

export function isUploadedAvatar(img) {
  return !!img && /^(app:\/\/avatar\/|http:\/\/app\.localhost\/avatar\/|https:\/\/avatar\.ps5launcher\.example\/)/.test(img);
}

export function isPresetAvatar(img) {
  return !!img && /^media\/avatars\/av-\d{2}\.webp$/.test(img);
}

/** Avatar markup for a profile ({ name, avatar, image }); defaults to the active one. */
export function avatarHtml(cls = '', profile = null) {
  const s = state.settings;
  const p = profile || { name: s.profileName, avatar: s.avatar, image: s.avatarImage };
  const bg = AVATARS[(p.avatar || 0) % AVATARS.length];
  // A picture of ours (uploaded file or bundled preset).
  if (isUploadedAvatar(p.image) || isPresetAvatar(p.image)) {
    const src = isUploadedAvatar(p.image) && window.appUrl ? window.appUrl(p.image) : p.image;
    return `<div class="avatar has-image ${cls}" style="background:${bg}"><img class="av-img" src="${escapeHtml(src)}" alt="" draggable="false" decoding="async"></div>`;
  }
  const initial = escapeHtml((p.name || 'P').trim().charAt(0).toUpperCase() || 'P');
  return `<div class="avatar ${cls}" style="background:${bg}"><span class="av-initial">${initial}</span></div>`;
}
