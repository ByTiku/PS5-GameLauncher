// Integrated persistent Music player state (Apple Music & Spotify WebView2).
// Shared across Home, Game Hub, Quick Menu (both main and in-game overlay), and MusicView.

import { api, emit } from './state.js';

export const MUSIC_SERVICES = {
  applemusic: {
    id: 'applemusic',
    name: 'Apple Music',
    icon: 'appleMusic',
    url: 'https://music.apple.com/',
    accent: '#fa243c',
    desc: 'Stream your Apple Music library, playlists, and radio in the background while you play.',
  },
  spotify: {
    id: 'spotify',
    name: 'Spotify',
    icon: 'spotify',
    url: 'https://open.spotify.com/',
    accent: '#1db954',
    desc: 'Listen to Spotify playlists, albums, and podcasts in the background with DualSense controls.',
  },
};

export const musicState = {
  active: false,
  minimized: false,
  visible: false,
  service: '',
  url: '',
  title: '',
  artist: '',
  playing: false,
  volume: 100,
};

let initialized = false;

function applyState(st) {
  if (!st || typeof st !== 'object') return;
  musicState.active = !!st.active;
  musicState.minimized = !!st.minimized;
  musicState.visible = !!st.visible;
  musicState.service = st.service || '';
  musicState.url = st.url || '';
  musicState.title = st.title || '';
  musicState.artist = st.artist || '';
  musicState.playing = !!st.playing;
  if (typeof st.volume === 'number') musicState.volume = st.volume;
  emit('music-state', { ...musicState });
}

export function initMusicState() {
  if (initialized) return;
  initialized = true;
  if (api.on) api.on('music:state', applyState);
  if (api.musicState) api.musicState().then(applyState).catch(() => {});
}

export function musicServiceInfo(id) {
  return MUSIC_SERVICES[id] || MUSIC_SERVICES.applemusic;
}

export function isMusicPlaying() {
  return !!(musicState.active && musicState.playing);
}

export function musicControl(action, value) {
  if (!api.musicCmd) return Promise.resolve(false);
  const payload = value === undefined ? { action } : { action, value };
  return api.musicCmd(payload).catch(() => false);
}
