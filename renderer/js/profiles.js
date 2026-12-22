// Local user profiles (name, avatar & linked Steam account) for the 1:1 PS5
// welcome screen and Settings › Users and Accounts. Switching profiles isolates
// each user's Steam library & Steam Family, trophies, friends, and optionally
// switches the Steam client quietly in the background.

import { api, state, on, emit, pushNotification } from './state.js';
import { pickImage } from './ui/filebrowser.js';
import { isUploadedAvatar } from './ui/avatar.js';
import { optionsMenu, confirmDialog } from './ui/dialogs.js';
import { clearAchievementsCache } from './ui/achievements.js';
import { t } from './i18n.js';

const uid = () => `p${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;

function fromSettings(s) {
  return {
    id: s.profileId || 'p1',
    name: s.profileName || 'Player',
    avatar: s.avatar || 0,
    image: s.avatarImage || null,
    steamId64: s.profileSteamId64 || null,
    steamAccountId: s.profileSteamAccountId || null,
    steamAccountName: s.profileSteamAccountName || null,
    steamPersona: s.profileSteamPersona || null,
    passcodeHash: s.profilePasscodeHash || null,
    passcodeSalt: s.profilePasscodeSalt || null,
  };
}

export function profiles() {
  const s = state.settings;
  const list = Array.isArray(s.profiles) && s.profiles.length ? s.profiles.map((p) => ({ ...p })) : [fromSettings(s)];
  // The active profile's fields live in the flat settings; keep them authoritative.
  const active = fromSettings(s);
  const i = list.findIndex((p) => p.id === active.id);
  if (i >= 0) list[i] = { ...list[i], ...active };
  else list.unshift(active);
  return list;
}

export function activeProfileId() {
  return state.settings.profileId || profiles()[0].id;
}

export function activeProfile() {
  const id = activeProfileId();
  return profiles().find((p) => p.id === id) || profiles()[0];
}

export function profileSteamLabel(p) {
  if (!p || !p.steamId64) return t('Automatic (active Steam account)');
  if (p.steamPersona && p.steamAccountName && p.steamPersona.toLowerCase() !== p.steamAccountName.toLowerCase()) {
    return `${p.steamPersona} (@${p.steamAccountName})`;
  }
  return p.steamPersona || p.steamAccountName || p.steamId64;
}

export async function loadSteamAccounts() {
  try {
    const list = await api.steamAccounts();
    state.steamAccounts = Array.isArray(list) ? list : [];
  } catch {
    state.steamAccounts = state.steamAccounts || [];
  }
  emit('steam-accounts', state.steamAccounts);
  return state.steamAccounts;
}

async function save(patch) {
  state.settings = { ...state.settings, ...patch };
  state.settings = await api.setSettings(patch);
  emit('settings', null);
}

function flatSteamFields(p) {
  return {
    profileSteamId64: p.steamId64 || null,
    profileSteamAccountId: p.steamAccountId || null,
    profileSteamAccountName: p.steamAccountName || null,
    profileSteamPersona: p.steamPersona || null,
    profilePasscodeHash: p.passcodeHash || null,
    profilePasscodeSalt: p.passcodeSalt || null,
  };
}

export function hasPasscode(p) {
  return !!(p && p.passcodeHash);
}

async function digestPasscode(code, salt) {
  const raw = `ps5-passcode:${salt}:${code}`;
  try {
    if (window.crypto && window.crypto.subtle) {
      const buf = new TextEncoder().encode(raw);
      const hash = await window.crypto.subtle.digest('SHA-256', buf);
      return Array.from(new Uint8Array(hash))
        .map((b) => b.toString(16).padStart(2, '0'))
        .join('');
    }
  } catch {}
  // Fallback deterministic FNV-1a 64-bit hex if subtle crypto is unavailable
  let h1 = 0x811c9dc5;
  let h2 = 0x01000193;
  for (let i = 0; i < raw.length; i++) {
    const c = raw.charCodeAt(i);
    h1 = Math.imul(h1 ^ c, 0x01000193) >>> 0;
    h2 = Math.imul(h2 ^ (c + i), 0x85ebca6b) >>> 0;
  }
  return `${h1.toString(16).padStart(8, '0')}${h2.toString(16).padStart(8, '0')}`;
}

export async function verifyProfilePasscode(p, code) {
  if (!hasPasscode(p)) return true;
  if (!code || String(code).length !== 4) return false;
  const h = await digestPasscode(String(code), p.passcodeSalt || '');
  return h === p.passcodeHash;
}

export async function setProfilePasscode(id, code) {
  const salt = `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 10)}`;
  const passcodeHash = await digestPasscode(String(code), salt);
  await updateProfile(id, { passcodeHash, passcodeSalt: salt });
  // Just like a real PS5: enabling a login passcode ensures the user selection screen appears on boot.
  if (state.settings.welcomeScreen === false) {
    await save({ welcomeScreen: true });
  }
  return true;
}

export async function clearProfilePasscode(id) {
  await updateProfile(id, { passcodeHash: null, passcodeSalt: null });
  return true;
}

/** Notify backend that the active profile or its Steam binding changed (non-blocking). */
export function activateProfileBackend(p, { autoSwitch = state.settings.autoSwitchSteam !== false } = {}) {
  clearAchievementsCache();
  if (!api.profileActivated) return;
  api
    .profileActivated({
      steamId64: (p && p.steamId64) || '',
      steamAccountId: (p && p.steamAccountId) || '',
      autoSwitch: !!autoSwitch,
    })
    .catch(() => {});
}

/** Make a profile the active one and isolate its Steam library, trophies & friends. */
export async function useProfile(id) {
  const list = profiles();
  const p = list.find((x) => x.id === id);
  if (!p) return;
  await save({
    profiles: list,
    profileId: p.id,
    profileName: p.name,
    avatar: p.avatar,
    avatarImage: p.image || null,
    ...flatSteamFields(p),
  });
  activateProfileBackend(p);
}

export async function addProfile(name, extra = {}) {
  const list = profiles();
  const p = {
    id: uid(),
    name: name || 'Player',
    avatar: list.length % 8,
    image: null,
    steamId64: extra.steamId64 || null,
    steamAccountId: extra.steamAccountId || null,
    steamAccountName: extra.steamAccountName || null,
    steamPersona: extra.steamPersona || null,
    passcodeHash: null,
    passcodeSalt: null,
  };
  list.push(p);
  await save({ profiles: list, profileId: state.settings.profileId || list[0].id });
  return p;
}

export async function updateProfile(id, patch) {
  const list = profiles().map((p) => (p.id === id ? { ...p, ...patch } : p));
  const extra = {};
  const steamChanged = ['steamId64', 'steamAccountId', 'steamAccountName', 'steamPersona'].some((k) => k in patch);
  const isActive = id === activeProfileId();
  if (isActive) {
    const p = list.find((x) => x.id === id);
    Object.assign(extra, {
      profileName: p.name,
      avatar: p.avatar,
      avatarImage: p.image || null,
      ...flatSteamFields(p),
    });
  }
  await save({ profiles: list, ...extra });
  if (isActive && steamChanged) {
    const p = list.find((x) => x.id === id);
    activateProfileBackend(p);
  }
}

export async function removeProfile(id) {
  const list = profiles();
  if (list.length < 2) return;
  const gone = list.find((p) => p.id === id);
  const rest = list.filter((p) => p.id !== id);
  if (gone && isUploadedAvatar(gone.image)) api.removeProfileImage(gone.image).catch(() => {});
  if (id === activeProfileId()) {
    const p = rest[0];
    await save({
      profiles: rest,
      profileId: p.id,
      profileName: p.name,
      avatar: p.avatar,
      avatarImage: p.image || null,
      ...flatSteamFields(p),
    });
    activateProfileBackend(p);
  } else await save({ profiles: rest });
}

/** Pick which local Steam account belongs to a profile. */
export async function pickProfileSteamAccount(id, anchor = null) {
  const accounts = await loadSteamAccounts();
  const cur = profiles().find((p) => p.id === id);
  if (!cur) return false;
  const items = [
    {
      value: null,
      label: t('Automatic (active Steam account)'),
      desc: t('Follows whichever Steam account is currently signed in'),
      icon: 'steam',
      checked: !cur.steamId64,
    },
    ...accounts.map((a) => ({
      value: a,
      label: a.persona || a.accountName || a.steamId64,
      desc: [
        a.accountName ? `@${a.accountName}` : '',
        a.activeInSteam ? t('Signed in now') : '',
        a.rememberPassword ? t('Auto-switch ready') : t('Password not saved in Steam'),
      ]
        .filter(Boolean)
        .join(' · '),
      icon: 'steam',
      checked: cur.steamId64 === a.steamId64,
    })),
  ];
  const choice = await optionsMenu({
    title: t('Steam Account'),
    anchor,
    wide: true,
    items,
  });
  if (!choice) return false;
  const acc = choice.value;
  if (!acc) {
    await updateProfile(id, {
      steamId64: null,
      steamAccountId: null,
      steamAccountName: null,
      steamPersona: null,
    });
  } else {
    await updateProfile(id, {
      steamId64: acc.steamId64,
      steamAccountId: acc.accountId,
      steamAccountName: acc.accountName,
      steamPersona: acc.persona,
    });
  }
  return true;
}

/** Manually switch the Steam client to the active profile's linked Steam account. */
export async function switchSteamToActiveProfile() {
  const p = activeProfile();
  if (!p || !p.steamId64) {
    pushNotification({ title: 'Steam', body: t('Link a Steam account to this profile first.'), icon: 'steam', kind: 'system' });
    return false;
  }
  pushNotification({
    title: 'Steam',
    body: t('Switching Steam to {name}…', { name: p.steamPersona || p.steamAccountName || p.name }),
    icon: 'steam',
    kind: 'system',
  });
  try {
    await api.steamSwitchAccount(p.steamId64);
    return true;
  } catch (err) {
    const msg = String((err && err.message) || err || '').replace(/^Error invoking remote method '[^']+': (Error: )?/, '');
    pushNotification({ error: true, title: 'Steam', body: msg || t('Could not switch Steam account.'), icon: 'steam', kind: 'system' });
    return false;
  }
}


let syncingSteam = false;
export function isSyncingSteamLibrary() {
  return syncingSteam;
}

/** Cleanly rebuild Steam's license cache for the active profile (removes expired EA Play & other-account stragglers while keeping Steam Family). */
export async function syncActiveSteamLibrary() {
  if (syncingSteam) return false;
  const p = activeProfile();
  const label = (p && (p.steamPersona || p.steamAccountName)) || t('active Steam account');
  const ok = await confirmDialog({
    title: t('Sync Exact Steam Library?'),
    message: t(
      'Steam will restart quietly in the background (~10–15 s) to refresh the exact active licenses for {name}. This removes leftover EA Play games and games from other accounts without touching your Steam Family or installed files.',
      { name: label }
    ),
    confirmLabel: 'Sync Now',
  });
  if (!ok) return false;
  syncingSteam = true;
  emit('steam-accounts', state.steamAccounts || []);
  pushNotification({
    title: 'Steam',
    body: t('Syncing exact Steam library for {name}…', { name: label }),
    icon: 'steam',
    kind: 'library',
  });
  try {
    const res = await api.steamSyncLibrary((p && p.steamId64) || '');
    clearAchievementsCache();
    pushNotification({
      title: 'Steam',
      body: t('Exact library synced for {name} ({n} active licenses)', {
        name: (res && res.persona) || label,
        n: (res && res.count) || 0,
      }),
      icon: 'check',
      kind: 'library',
    });
    return true;
  } catch (err) {
    const msg = String((err && err.message) || err || '').replace(/^Error invoking remote method '[^']+': (Error: )?/, '');
    pushNotification({
      error: true,
      title: 'Steam',
      body: msg || t('Could not sync Steam library.'),
      icon: 'info',
      kind: 'library',
    });
    return false;
  } finally {
    syncingSteam = false;
    emit('steam-accounts', state.steamAccounts || []);
  }
}

/** Ask for a picture file; returns its app:// URL or null. */
export async function pickProfileImage(id) {
  const file = await pickImage('Choose a Profile Picture', 'avatar');
  if (!file) return null;
  const url = await api.pickProfileImage(file);
  if (!url) return null;
  const old = profiles().find((p) => p.id === id);
  await updateProfile(id, { image: url });
  if (old && isUploadedAvatar(old.image) && old.image !== url) api.removeProfileImage(old.image).catch(() => {});
  return url;
}

// Settings edits to the active profile (Settings › Users and Accounts) are
// copied back into the list.
on('settings', (k) => {
  if (!['profileName', 'avatar', 'avatarImage', 'profileSteamId64', 'profileSteamAccountId', 'profileSteamAccountName', 'profileSteamPersona', 'profilePasscodeHash', 'profilePasscodeSalt'].includes(k)) return;
  const s = state.settings;
  if (!Array.isArray(s.profiles) || !s.profiles.length) return;
  const list = profiles();
  api.setSettings({ profiles: list }).then((saved) => (state.settings = saved)).catch(() => {});
});
