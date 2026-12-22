//! Embedded Console Web Browser & Ad-Free Console YouTube (Tauri child WebView2).

use crate::util::send_to;
use serde_json::json;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use tauri::{AppHandle, Manager, PhysicalPosition, PhysicalSize, WebviewUrl};
use tauri::webview::WebviewBuilder;

const WEBVIEW_LABEL: &str = "console-browser";

static TOP_OFFSET_BITS: AtomicU64 = AtomicU64::new(0);
static LAST_BOUNDS: std::sync::Mutex<Option<(i32, i32, u32, u32)>> = std::sync::Mutex::new(None);
static LAST_YT_VID: std::sync::Mutex<(String, u64)> = std::sync::Mutex::new((String::new(), 0));
static ACTIVE_BROWSER_URL: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
static ACTIVE_BROWSER_MODE: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
static MINIMIZED: AtomicBool = AtomicBool::new(false);
static PIN_SEQ: AtomicU64 = AtomicU64::new(1);
static PIN_ACTIVE_URL: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
static PIN_ACTIVE_MODE: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

pub fn is_active(app: &AppHandle) -> bool {
    !MINIMIZED.load(Ordering::SeqCst) && app.get_webview(WEBVIEW_LABEL).is_some()
}
static CURSOR_VX: AtomicI32 = AtomicI32::new(0);
static CURSOR_VY: AtomicI32 = AtomicI32::new(0);
static CURSOR_X_UNTIL_MS: AtomicU64 = AtomicU64::new(0);
static CURSOR_Y_UNTIL_MS: AtomicU64 = AtomicU64::new(0);
static CURSOR_THREAD_RUNNING: AtomicBool = AtomicBool::new(false);
static CURSOR_THREAD: std::sync::Mutex<Option<std::thread::JoinHandle<()>>> = std::sync::Mutex::new(None);

fn read_xinput_left_stick() -> Option<(f64, f64)> {
    use windows::Win32::UI::Input::XboxController::{XInputGetState, XINPUT_STATE};
    let mut best_mag = 0.0_f64;
    let mut best = None;
    for idx in 0..4_u32 {
        let mut st = XINPUT_STATE::default();
        let rc = unsafe { XInputGetState(idx, &mut st) };
        if rc == 0 {
            let lx = (st.Gamepad.sThumbLX as f64) / 32768.0;
            let ly = -(st.Gamepad.sThumbLY as f64) / 32768.0;
            let mag = (lx * lx + ly * ly).sqrt();
            if mag > 0.18 && mag > best_mag {
                best_mag = mag;
                let norm = ((mag - 0.18) / 0.82).min(1.0);
                let speed = 9.5 * norm.powf(1.55);
                best = Some(((lx / mag) * speed, (ly / mag) * speed));
            }
        }
    }
    best
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn ensure_cursor_thread() {
    let mut slot = CURSOR_THREAD.lock().unwrap();
    if let Some(handle) = slot.take() {
        if CURSOR_THREAD_RUNNING.load(Ordering::SeqCst) && !handle.is_finished() {
            *slot = Some(handle);
            return;
        }
        let _ = handle.join();
    }
    CURSOR_THREAD_RUNNING.store(true, Ordering::SeqCst);
    let handle = std::thread::spawn(|| {
        let mut cur_x = 0.0_f64;
        let mut cur_y = 0.0_f64;
        let mut rem_x = 0.0_f64;
        let mut rem_y = 0.0_f64;
        while CURSOR_THREAD_RUNNING.load(Ordering::Relaxed) {
            std::thread::sleep(std::time::Duration::from_millis(8));
            let now = now_ms();
            let (tx, ty) = if let Some((ax, ay)) = read_xinput_left_stick() {
                (ax, ay)
            } else {
                let vx = if now <= CURSOR_X_UNTIL_MS.load(Ordering::Relaxed) {
                    CURSOR_VX.load(Ordering::Relaxed) as f64
                } else {
                    0.0
                };
                let vy = if now <= CURSOR_Y_UNTIL_MS.load(Ordering::Relaxed) {
                    CURSOR_VY.load(Ordering::Relaxed) as f64
                } else {
                    0.0
                };
                (vx, vy)
            };
            if tx == 0.0 && ty == 0.0 {
                cur_x = 0.0;
                cur_y = 0.0;
                rem_x = 0.0;
                rem_y = 0.0;
                std::thread::sleep(std::time::Duration::from_millis(16));
                continue;
            } else {
                cur_x += (tx - cur_x) * 0.65;
                cur_y += (ty - cur_y) * 0.65;
            }
            rem_x += cur_x;
            rem_y += cur_y;
            let dx = rem_x.trunc() as i32;
            let dy = rem_y.trunc() as i32;
            rem_x -= dx as f64;
            rem_y -= dy as f64;
            if dx != 0 || dy != 0 {
                mouse_move(dx, dy);
            }
        }
    });
    *slot = Some(handle);
}

pub fn set_cursor_dir(vx: i32, vy: i32, duration_ms: u64) {
    ensure_cursor_thread();
    let until = now_ms() + duration_ms;
    if vx != 0 {
        CURSOR_VX.store(vx, Ordering::Relaxed);
        CURSOR_X_UNTIL_MS.store(until, Ordering::Relaxed);
    }
    if vy != 0 {
        CURSOR_VY.store(vy, Ordering::Relaxed);
        CURSOR_Y_UNTIL_MS.store(until, Ordering::Relaxed);
    }
}

const TV_UA: &str = "Mozilla/5.0 (PlayStation; PlayStation 5/11.00) Cobalt/25.lts.30.1030690-gold (unlike Gecko) v8/8.8.278.8-jit gles Starboard/16, PlayStation_PS5_2020/11.00 (Sony, PlayStation 5, Wired)";
const DESKTOP_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

const YT_ADBLOCK_SCRIPT: &str = r##"
(function() {
  if (window.__ps5YtAdblock) return;
  window.__ps5YtAdblock = true;
  try {
    const _origClose = window.close ? window.close.bind(window) : null;
    window.close = function() {
      if (document.getElementById('__ps5_unpin')) {
        if (_origClose) _origClose();
        return;
      }
      try { window.location.href = 'https://ps5.local/close'; } catch (_) {}
    };
  } catch (_) {}
  if (navigator.getGamepads) {
    const _origGetGamepads = navigator.getGamepads.bind(navigator);
    try {
      Object.defineProperty(navigator, 'getGamepads', {
        configurable: true,
        value: () => (window.__ps5BgPaused ? [null, null, null, null] : _origGetGamepads()),
      });
    } catch (_) {}
  }

  const AD_URL_RE = /doubleclick\.net|googlesyndication\.com|googleadservices\.com|\/pagead\/|\/api\/stats\/ads/i;

  function reportYtVid(vid) {
    if (!vid || typeof vid !== 'string' || vid.length !== 11) return;
    window.__ps5LastVid = vid;
  }

  function cleanPlayerObj(obj, depth) {
    if (!obj || typeof obj !== 'object' || (depth || 0) > 4) return obj;
    try {
      if (obj.videoDetails && obj.videoDetails.videoId) {
        reportYtVid(obj.videoDetails.videoId);
      }
      delete obj.adPlacements;
      delete obj.playerAds;
      delete obj.adSlots;
      if (obj.auxiliaryUi && obj.auxiliaryUi.messageRenderers) {
        delete obj.auxiliaryUi.messageRenderers.bkaEnforcementMessageViewModel;
      }
      if (obj.playerResponse && typeof obj.playerResponse === 'object') {
        cleanPlayerObj(obj.playerResponse, (depth || 0) + 1);
      }
    } catch (_) {}
    return obj;
  }

  // Layer 1: Hook JSON.parse to strip ad payloads anywhere (fetch, XHR, inline scripts)
  const origParse = JSON.parse;
  JSON.parse = function(text, reviver) {
    const res = origParse.call(this, text, reviver);
    if (res && typeof res === 'object' && (res.adPlacements || res.playerAds || res.adSlots || (res.playerResponse && (res.playerResponse.adPlacements || res.playerResponse.playerAds)))) {
      cleanPlayerObj(res, 0);
    }
    return res;
  };

  // Layer 2: Strip ads from ytInitialPlayerResponse
  try {
    let _initial = window.ytInitialPlayerResponse;
    Object.defineProperty(window, 'ytInitialPlayerResponse', {
      configurable: true,
      get() { return _initial; },
      set(v) { _initial = cleanPlayerObj(v, 0); }
    });
  } catch (_) {}

  // Layer 3a: Intercept fetch (block ad URLs + strip player JSON)
  const origFetch = window.fetch;
  if (origFetch) {
    window.fetch = async function(...args) {
      const url = typeof args[0] === 'string' ? args[0] : (args[0] && args[0].url) || '';
      if (AD_URL_RE.test(url)) {
        return new Response('', { status: 204 });
      }
      const res = await origFetch.apply(this, args);
      try {
        if (url.includes('/youtubei/v1/player') || url.includes('/youtubei/v1/next') || url.includes('/youtubei/v1/reel')) {
          const clone = res.clone();
          const text = await clone.text();
          const data = JSON.parse(text);
          cleanPlayerObj(data, 0);
          const headers = new Headers(res.headers);
          headers.delete('content-encoding');
          headers.delete('content-length');
          return new Response(JSON.stringify(data), {
            status: res.status,
            statusText: res.statusText,
            headers
          });
        }
      } catch (_) {}
      return res;
    };
  }

  // Layer 3b: Intercept XMLHttpRequest (YouTube TV Leanback often uses XHR for /youtubei/v1/player)
  const origXhrOpen = XMLHttpRequest.prototype.open;
  const origXhrSend = XMLHttpRequest.prototype.send;
  XMLHttpRequest.prototype.open = function(method, url) {
    this.__ps5Url = String(url || '');
    return origXhrOpen.apply(this, arguments);
  };
  XMLHttpRequest.prototype.send = function() {
    if (this.__ps5Url && AD_URL_RE.test(this.__ps5Url)) {
      try {
        Object.defineProperty(this, 'status', { get: () => 204 });
        Object.defineProperty(this, 'readyState', { get: () => 4 });
        Object.defineProperty(this, 'responseText', { get: () => '' });
        Object.defineProperty(this, 'response', { get: () => '' });
      } catch (_) {}
      return;
    }
    if (this.__ps5Url && (this.__ps5Url.includes('/youtubei/v1/player') || this.__ps5Url.includes('/youtubei/v1/next'))) {
      this.addEventListener('readystatechange', () => {
        if (this.readyState === 4) {
          try {
            const raw = origXhrOpen ? this.responseType : '';
            if (!raw || raw === 'text') {
              const cleaned = JSON.stringify(cleanPlayerObj(JSON.parse(this.responseText), 0));
              Object.defineProperty(this, 'responseText', { configurable: true, get: () => cleaned });
              Object.defineProperty(this, 'response', { configurable: true, get: () => cleaned });
            }
          } catch (_) {}
        }
      });
    }
    return origXhrSend.apply(this, arguments);
  };

  // Layer 4: Hide ad overlays & fast-skip any residual ad
  const style = document.createElement('style');
  style.textContent = `
    .ytp-ad-overlay-container,
    .ytp-ad-message-container,
    .ytp-ad-image-overlay,
    ytd-ad-slot-renderer,
    ytd-promoted-sparkles-web-renderer,
    .ytlr-ad-overlay,
    ytlr-ad-player-overlay,
    .ytp-ad-player-overlay { display: none !important; opacity: 0 !important; pointer-events: none !important; }
  `;
  const mountStyle = () => {
    try {
      const root = document.head || document.documentElement;
      if (root) {
        if (!style.isConnected) root.appendChild(style);
      } else {
        setTimeout(mountStyle, 50);
      }
    } catch (_) {}
  };
  mountStyle();

  function walkDeep(root, visit, limit) {
    const out = [];
    const stack = [root];
    let seen = 0;
    while (stack.length && seen < (limit || 1200)) {
      const node = stack.pop();
      if (!node || node.nodeType !== 1) continue;
      seen++;
      if (visit(node)) out.push(node);
      if (node.shadowRoot) {
        const sc = node.shadowRoot.children;
        for (let i = sc.length - 1; i >= 0; i--) stack.push(sc[i]);
      }
      const ch = node.children;
      if (ch) {
        for (let i = ch.length - 1; i >= 0; i--) stack.push(ch[i]);
      }
    }
    return out;
  }

  let __ps5WhoDone = false;
  let __ps5WhoChecks = 0;
  const resetWho = () => { __ps5WhoDone = false; __ps5WhoChecks = 0; };
  window.addEventListener('hashchange', resetWho);
  window.addEventListener('yt-navigate-finish', resetWho);

  setInterval(() => {
    try {
      const player = document.querySelector('.html5-video-player');
      const tvAd = document.querySelector('ytlr-ad-player-overlay, .ytlr-ad-overlay');
      const isAd = !!(
        (player && (player.classList.contains('ad-showing') || player.classList.contains('ad-interrupting'))) ||
        (tvAd && tvAd.offsetParent !== null)
      );
      if (isAd) {
        const v = document.querySelector('video');
        if (v) {
          v.muted = true;
          v.playbackRate = 16;
          if (isFinite(v.duration) && v.duration > 0.5 && v.currentTime < v.duration - 0.2) {
            v.currentTime = Math.max(0, v.duration - 0.05);
          }
        }
        const skip = document.querySelector(
          '.ytp-ad-skip-button, .ytp-skip-ad-button, .ytp-ad-skip-button-modern, .ytp-ad-skip-button-container button, ytlr-button[aria-label*="Skip"], ytlr-button[aria-label*="Bỏ qua"]'
        );
        if (skip) skip.click();
      }

      // Auto-skip YouTube TV "Who's watching?" / Account selector (prefer [idomkey="GuestButton"] / Watch as guest, NEVER click Add account / Sign in).
      const vidNow = document.querySelector('video');
      const isPlaying = !!(vidNow && vidNow.readyState >= 1 && !vidNow.paused && vidNow.currentTime > 0.1);
      if (isPlaying) {
        __ps5WhoDone = true;
        return;
      }
      if (__ps5WhoDone || (window.__ps5WhoTries || 0) >= 8 || __ps5WhoChecks >= 25) return;
      if (!document.documentElement) return;
      __ps5WhoChecks++;
      const isVis = (el) => {
        if (!el) return false;
        try {
          const cs = getComputedStyle(el);
          if (cs.display === 'none' || cs.visibility === 'hidden' || cs.opacity === '0') return false;
          const r = el.getBoundingClientRect();
          return !!(r && r.width > 4 && r.height > 4);
        } catch (_) { return false; }
      };
      const guestEl = document.querySelector('ytlr-account-selector [idomkey="GuestButton"], [idomkey="GuestButton"]');
      const hasGuestBtn = isVis(guestEl);
      const isWhoHash = /who[_-]?is[_-]?watching|account[_-]?selector/i.test(location.hash || '');
      let whoRoot = null;
      let isWhoText = false;
      if (!hasGuestBtn && !isWhoHash) {
        const whoTags = walkDeep(document.documentElement, (el) => {
          const tag = (el.tagName || '').toLowerCase();
          return tag.includes('who-is-watching') || tag.includes('account-selector') || tag.includes('account-switcher') || tag.includes('profile-list') || tag.includes('user-picker');
        }, 600);
        whoRoot = whoTags.find((el) => isVis(el)) || null;
        if (!whoRoot && __ps5WhoChecks <= 8) {
          const bodyTxt = ((document.body && document.body.innerText) || '').slice(0, 3500);
          isWhoText = /who'?s watching|ai đang xem|watch as guest|xem với tư cách khách|use youtube signed out|chế độ đăng xuất|chế độ đã đăng xuất|without signing in|không cần đăng nhập|truy cập với tư cách|choose an account|chọn tài khoản/i.test(bodyTxt);
        }
      }
      if (whoRoot || hasGuestBtn || isWhoHash || isWhoText) {
        const now = Date.now();
        if (!window.__ps5WhoSkipAt || now - window.__ps5WhoSkipAt > 900) {
          window.__ps5WhoSkipAt = now;
          window.__ps5WhoTries = (window.__ps5WhoTries || 0) + 1;
          const scope = whoRoot || document.documentElement;
          const guestRe = /(\bguest\b|\bkhách\b|watch\s*as\s*guest|xem\s*với\s*tư\s*cách\s*khách|signed[\s-]*out|đăng\s*xuất|without\s*signing|without\s*an?\s*account|không\s*cần\s*đăng\s*nhập|không\s*đăng\s*nhập|không\s*cần\s*tài\s*khoản|chế\s*độ\s*khách|tư\s*cách\s*khách)/i;
          const signInCtxRe = /(sign\s*in|đăng\s*nhập|quét\s*mã|scan\s*(the\s*)?qr|add\s*account|thêm\s*tài\s*khoản|tài\s*khoản\s*khác|link\s*with\s*tv)/i;
          const titleRe = /(who'?s\s*watching|ai\s*đang\s*xem|choose\s*an\s*account|chọn\s*tài\s*khoản)/i;
          let target = hasGuestBtn ? (guestEl.querySelector('yt-button-container, [role="button"], button') || guestEl) : null;
          let safeProfile = null;
          if (!target) {
            const btns = walkDeep(scope, (b) => {
              if (!isVis(b)) return false;
              const tag = (b.tagName || '').toLowerCase();
              return tag.startsWith('ytlr-') || tag === 'yt-button-container' || tag === 'button' || tag === 'a' || tag === 'yt-formatted-string' || tag === 'span' || b.getAttribute('role') === 'button';
            }, 1400);
            const guestMatches = btns.filter((b) => {
              const txt = (b.innerText || b.textContent || b.getAttribute('aria-label') || '').trim();
              if (!txt || txt.length > 90 || titleRe.test(txt)) return false;
              return guestRe.test(txt);
            }).sort((a, b) => ((a.innerText || a.textContent || '').trim().length) - ((b.innerText || b.textContent || '').trim().length));
            target = guestMatches[0] || null;
            if (!target) {
              safeProfile = btns.find((b) => {
                const tag = (b.tagName || '').toLowerCase();
                if (tag !== 'ytlr-profile-card-renderer' && tag !== 'ytlr-account-item-renderer') return false;
                const txt = (b.innerText || b.textContent || b.getAttribute('aria-label') || '').trim();
                return txt && !signInCtxRe.test(txt);
              }) || null;
              target = safeProfile;
            }
          }
          if (target) {
            const clickEl = target.closest('yt-button-container, ytlr-button-renderer, ytlr-button, ytlr-tile-renderer, ytlr-profile-card-renderer, ytlr-account-item-renderer, ytlr-compact-link-renderer, [role="button"], button') || target;
            const clickTxt = (clickEl.innerText || clickEl.textContent || clickEl.getAttribute('aria-label') || '').trim();
            if (hasGuestBtn || !signInCtxRe.test(clickTxt) || guestRe.test(clickTxt)) {
              try { clickEl.focus(); } catch (_) {}
              for (const evName of ['mousedown', 'mouseup', 'click']) {
                try { clickEl.dispatchEvent(new MouseEvent(evName, { bubbles: true, cancelable: true, view: window })); } catch (_) {}
              }
              try { clickEl.click(); } catch (_) {}
              if (window.__ps5WhoTries >= 2 && window.__ps5WhoTries <= 5) {
                const r = clickEl.getBoundingClientRect();
                if (r && r.width > 4 && r.height > 4 && window.innerWidth > 0 && window.innerHeight > 0) {
                  const fx = ((r.left + r.width / 2) / window.innerWidth).toFixed(4);
                  const fy = ((r.top + r.height / 2) / window.innerHeight).toFixed(4);
                  try { window.location.href = 'https://ps5.local/yt-click/' + fx + '/' + fy; } catch (_) {}
                } else if (safeProfile) {
                  try { window.location.href = 'https://ps5.local/yt-enter'; } catch (_) {}
                }
              }
            }
          }
        }
      }
    } catch (_) {}
  }, 600);

  window.addEventListener('keydown', (e) => {
    if (window.__ps5BgPaused) return;
    if (e.key === 'F1' && !e.ctrlKey && !e.metaKey && !e.altKey) {
      e.preventDefault();
      if (!e.repeat) {
        try { window.location.href = 'https://ps5.local/quick'; } catch (_) {}
      }
    }
  }, true);
})();
"##;

const BROWSER_HELPER_SCRIPT: &str = r##"
(function() {
  if (window.__ps5BrowserHelper) return;
  window.__ps5BrowserHelper = true;
  if (navigator.getGamepads) {
    const _origGetGamepads = navigator.getGamepads.bind(navigator);
    try {
      Object.defineProperty(navigator, 'getGamepads', {
        configurable: true,
        value: () => (window.__ps5BgPaused ? [null, null, null, null] : _origGetGamepads()),
      });
    } catch (_) {}
  }

  const style = document.createElement('style');
  style.textContent = `
    ::-webkit-scrollbar { width: 8px; height: 8px; }
    ::-webkit-scrollbar-track { background: rgba(12,15,24,0.85); }
    ::-webkit-scrollbar-thumb { background: rgba(255,255,255,0.28); border-radius: 4px; }
    #__ps5_cursor {
      position: fixed;
      left: 0; top: 0;
      width: 28px; height: 28px;
      pointer-events: none;
      z-index: 2147483647;
      will-change: transform, opacity;
      transition: opacity 0.15s ease;
      filter: drop-shadow(0 2px 6px rgba(0, 114, 255, 0.75));
      opacity: 0;
    }
    #__ps5_cursor.active { opacity: 1; }
    #__ps5_cursor.clicking svg { transform: scale(0.85); }
    #__ps5_cursor svg { width: 100%; height: 100%; transition: transform 0.08s ease; }
  `;
  const mountBrowserStyle = () => {
    try {
      const root = document.head || document.documentElement;
      if (root) {
        if (!style.isConnected) root.appendChild(style);
      } else {
        setTimeout(mountBrowserStyle, 50);
      }
    } catch (_) {}
  };
  mountBrowserStyle();

  let cx = Math.round(window.innerWidth / 2);
  let cy = Math.round(window.innerHeight / 2);
  let cursorVisible = false;
  let prevBtns = {};

  function ensureCursor() {
    let el = document.getElementById('__ps5_cursor');
    if (el) return el;
    if (!document.body) return null;
    el = document.createElement('div');
    el.id = '__ps5_cursor';
    el.innerHTML = `<svg viewBox="0 0 28 28" fill="none" xmlns="http://www.w3.org/2000/svg">
      <path d="M4 3L23 14.5L13.5 16.5L10.5 25L4 3Z" fill="#FFFFFF" stroke="#0B1220" stroke-width="2.2" stroke-linejoin="round"/>
    </svg>`;
    document.body.appendChild(el);
    return el;
  }

  function showCursor() {
    const el = ensureCursor();
    if (!el) return;
    if (!cursorVisible) {
      cursorVisible = true;
      el.classList.add('active');
    }
    el.style.transform = `translate3d(${cx - 3}px, ${cy - 2}px, 0)`;
  }

  window.addEventListener('mousemove', (e) => {
    if (!e.isTrusted) return;
    cx = e.clientX;
    cy = e.clientY;
    const el = ensureCursor();
    if (el && cursorVisible) {
      cursorVisible = false;
      el.classList.remove('active');
    }
  }, { passive: true });

  function clickAtCursor() {
    const el = ensureCursor();
    if (el) {
      el.classList.add('clicking');
      setTimeout(() => el.classList.remove('clicking'), 120);
    }
    const target = document.elementFromPoint(cx, cy);
    if (!target) return;
    try {
      if (target.focus) target.focus();
      const opts = { bubbles: true, cancelable: true, view: window, clientX: cx, clientY: cy, button: 0 };
      target.dispatchEvent(new MouseEvent('mousedown', opts));
      target.dispatchEvent(new MouseEvent('mouseup', opts));
      target.dispatchEvent(new MouseEvent('click', opts));
      if (typeof target.click === 'function') target.click();
    } catch (_) {}
  }

  function pressed(pad, idx) {
    const b = pad.buttons && pad.buttons[idx];
    return !!(b && (b.pressed || b.value > 0.6));
  }

  window.addEventListener('keydown', (e) => {
    if (window.__ps5BgPaused) return;
    if (e.key === 'F1' && !e.ctrlKey && !e.metaKey && !e.altKey) {
      e.preventDefault();
      if (!e.repeat) {
        try { window.location.href = 'https://ps5.local/quick'; } catch (_) {}
      }
    }
  }, true);

  let lastTs = performance.now();
  function tick(now) {
    if (document.hidden || window.__ps5BgPaused) {
      prevBtns = {};
      lastTs = now;
      requestAnimationFrame(tick);
      return;
    }
    const dt = Math.min(0.05, Math.max(0.001, (now - lastTs) / 1000));
    lastTs = now;
    const pads = navigator.getGamepads ? navigator.getGamepads() : [];
    for (let i = 0; i < pads.length; i++) {
      const p = pads[i];
      if (!p || !p.connected) continue;

      // Left stick -> GPU-composited PS5 Console Cursor (delta-time + smooth curve)
      const lx = p.axes[0] || 0;
      const ly = p.axes[1] || 0;
      const lMag = Math.hypot(lx, ly);
      if (lMag > 0.14) {
        const norm = Math.min(1, (lMag - 0.14) / 0.86);
        const speedPxPerSec = 980 * Math.pow(norm, 1.55);
        const step = speedPxPerSec * dt;
        cx = Math.max(0, Math.min(window.innerWidth - 2, cx + (lx / lMag) * step));
        cy = Math.max(0, Math.min(window.innerHeight - 2, cy + (ly / lMag) * step));
        showCursor();
      }

      // Right stick -> Smooth page scroll
      const rx = p.axes[2] || 0;
      const ry = p.axes[3] || 0;
      const rMag = Math.hypot(rx, ry);
      if (rMag > 0.16) {
        const rNorm = Math.min(1, (rMag - 0.16) / 0.84);
        const rStep = 1400 * Math.pow(rNorm, 1.4) * dt;
        window.scrollBy((rx / rMag) * rStep, (ry / rMag) * rStep);
      }

      // D-pad up/down -> Smooth scroll
      if (pressed(p, 12)) window.scrollBy(0, -900 * dt);
      if (pressed(p, 13)) window.scrollBy(0, 900 * dt);

      // Edge-triggered buttons
      const prev = prevBtns[p.index] || {};
      const edge = (idx) => {
        const now = pressed(p, idx);
        const hit = now && !prev[idx];
        prev[idx] = now;
        return hit;
      };

      if (edge(0)) { showCursor(); clickAtCursor(); } // Cross (X) -> Click
      if (edge(4)) history.back();                    // L1 -> Back
      if (edge(5)) history.forward();                 // R1 -> Forward
      if (edge(3)) window.location.href = 'https://ps5.local/osk';       // Triangle -> URL/Search OSK
      if (edge(9)) window.location.href = 'https://ps5.local/bookmarks'; // Create/Options -> Bookmarks
      if (edge(8) || edge(17)) window.location.href = 'https://ps5.local/select'; // Select / Touchpad -> Menu
      if (edge(1)) window.location.href = 'https://ps5.local/back';      // Circle -> Back

      prevBtns[p.index] = prev;
    }
    requestAnimationFrame(tick);
  }
  requestAnimationFrame(tick);
})();
"##;

fn encode_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(*b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn normalize_url(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty() {
        return "https://www.google.com".to_string();
    }
    if s.starts_with("http://") || s.starts_with("https://") {
        return s.to_string();
    }
    if !s.contains(' ') && s.contains('.') {
        return format!("https://{s}");
    }
    format!("https://www.google.com/search?q={}", encode_query(s))
}

fn physical_bounds(app: &AppHandle, top_offset: f64) -> (PhysicalPosition<i32>, PhysicalSize<u32>) {
    if let Some(w) = app.get_window("main") {
        let scale = w.scale_factor().unwrap_or(1.0);
        let phys = w.inner_size().unwrap_or(PhysicalSize::new(1600, 900));
        let top_px = (top_offset * scale).round().max(0.0) as u32;
        return (
            PhysicalPosition::new(0, top_px as i32),
            PhysicalSize::new(phys.width.max(320), phys.height.saturating_sub(top_px).max(160)),
        );
    }
    (PhysicalPosition::new(0, top_offset as i32), PhysicalSize::new(1600, 900_u32.saturating_sub(top_offset as u32)))
}

pub async fn open(app: &AppHandle, url: &str, mode: &str, top_offset: f64) -> Result<(), String> {
    let _ = unpin_side(app);
    let mut target = normalize_url(url);
    let mut resume_vid: Option<(String, u64)> = None;
    let is_yt = mode == "youtube";
    if is_yt {
        if let Some(vid) = extract_yt_vid(&target) {
            let sec = extract_yt_time(&target).unwrap_or(0);
            resume_vid = Some((vid, sec));
        }
        // Always boot YouTube TV at Home (https://www.youtube.com/tv) so it never triggers the cold-boot #/watch Account Selector gate;
        // resume_script navigates via location.hash once the Home shell is ready.
        target = "https://www.youtube.com/tv".to_string();
    }
    let parsed: tauri::Url = target.parse().map_err(|e| format!("Invalid URL: {e}"))?;
    let mut resume_script = String::new();
    if is_yt {
        if let Some((vid, sec)) = resume_vid {
            *LAST_YT_VID.lock().unwrap() = (vid.clone(), sec);
            let hash_target = if sec > 2 {
                format!("#/watch?v={vid}&t={sec}s")
            } else {
                format!("#/watch?v={vid}")
            };
            resume_script = format!(
                r#"(function(){{
                  if (window.__ps5YtResumeInit) return;
                  window.__ps5YtResumeInit = true;
                  var targetHash = "{hash_target}";
                  var targetVid = "{vid}";
                  var tries = 0;
                  var navigated = false;
                  var iv = setInterval(function(){{
                    tries++;
                    if (tries > 180) {{ clearInterval(iv); return; }}
                    var acct = document.querySelector('ytlr-account-selector, ytlr-who-is-watching-renderer, ytlr-welcome');
                    if (acct) {{
                      var r = acct.getBoundingClientRect();
                      if (r && r.width > 10 && r.height > 10) return;
                    }}
                    var vidEl = document.querySelector('video');
                    if (location.href.indexOf(targetVid) !== -1 && vidEl && vidEl.readyState >= 1) {{
                      if (vidEl.paused) {{ try {{ vidEl.play().catch(function(){{}}); }} catch(e) {{}} }}
                      clearInterval(iv);
                      return;
                    }}
                    var hasShell = !!document.querySelector('ytlr-browse-renderer, ytlr-tv-filmstrip-renderer, ytlr-guide-response, ytlr-pivot, ytlr-watch-default');
                    if (hasShell && (!navigated || location.hash.indexOf(targetVid) === -1)) {{
                      navigated = true;
                      location.hash = targetHash;
                    }}
                  }}, 250);
                }})();"#
            );
        }
    }
    TOP_OFFSET_BITS.store(top_offset.to_bits(), Ordering::Relaxed);
    let mode_str = if is_yt { "youtube" } else { "browser" }.to_string();
    *ACTIVE_BROWSER_MODE.lock().unwrap() = mode_str;
    *ACTIVE_BROWSER_URL.lock().unwrap() = normalize_url(url);
    MINIMIZED.store(false, Ordering::SeqCst);
    emit_minimized(app);

    let app_c = app.clone();
    let (tx, rx) = tokio::sync::oneshot::channel::<Result<(), String>>();
    app.run_on_main_thread(move || {
        if let Some(existing) = app_c.get_webview(WEBVIEW_LABEL) {
            let _ = existing.close();
        }
        let Some(main_win) = app_c.get_window("main") else {
            let _ = tx.send(Err("Main window not found".into()));
            return;
        };
        let (pos, size) = physical_bounds(&app_c, top_offset);
        *LAST_BOUNDS.lock().unwrap() = Some((pos.x, pos.y, size.width, size.height));
        let app_nav = app_c.clone();
        let app_act = app_c.clone();
        let app_dl = app_c.clone();
        let builder = WebviewBuilder::new(WEBVIEW_LABEL, WebviewUrl::External(parsed))
            .user_agent(if is_yt { TV_UA } else { DESKTOP_UA })
            .initialization_script(if is_yt { YT_ADBLOCK_SCRIPT } else { BROWSER_HELPER_SCRIPT })
            .initialization_script(&resume_script)
            .on_navigation(move |url| {
                if url.host_str() == Some("ps5.local") {
                    let p = url.path().trim_start_matches('/');
                    if let Some(rest) = p.strip_prefix("ytvid/") {
                        let mut parts = rest.split('/');
                        let vid = parts.next().unwrap_or("");
                        let sec = parts.next().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
                        if vid.len() == 11 {
                            *LAST_YT_VID.lock().unwrap() = (vid.to_string(), sec);
                        }
                        return false;
                    }
                    if p == "yt-enter" {
                        if let Some(wv) = app_act.get_webview(WEBVIEW_LABEL) {
                            let _ = wv.set_focus();
                        }
                        std::thread::spawn(|| {
                            std::thread::sleep(std::time::Duration::from_millis(30));
                            send_key("enter");
                        });
                        return false;
                    }
                    if let Some(rest) = p.strip_prefix("yt-click/") {
                        let mut parts = rest.split('/');
                        let fx = parts.next().and_then(|s| s.parse::<f64>().ok()).unwrap_or(-1.0);
                        let fy = parts.next().and_then(|s| s.parse::<f64>().ok()).unwrap_or(-1.0);
                        if (0.0..=1.0).contains(&fx) && (0.0..=1.0).contains(&fy) {
                            let top = f64::from_bits(TOP_OFFSET_BITS.load(Ordering::Relaxed));
                            let (bpos, bsize) = physical_bounds(&app_act, top);
                            let origin = app_act
                                .get_window("main")
                                .and_then(|w| w.inner_position().ok())
                                .unwrap_or(PhysicalPosition::new(0, 0));
                            let cx = origin.x + bpos.x + (fx * bsize.width as f64).round() as i32;
                            let cy = origin.y + bpos.y + (fy * bsize.height as f64).round() as i32;
                            if let Some(wv) = app_act.get_webview(WEBVIEW_LABEL) {
                                let _ = wv.set_focus();
                            }
                            std::thread::spawn(move || {
                                let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::SetCursorPos(cx, cy) };
                                std::thread::sleep(std::time::Duration::from_millis(25));
                                mouse_click();
                            });
                        }
                        return false;
                    }
                    send_to(&app_act, "main", "browser:action", json!(p));
                    return false;
                }
                true
            })
            .on_page_load(move |wv, payload| {
                if matches!(payload.event(), tauri::webview::PageLoadEvent::Finished) {
                    let u = wv.url().map(|x| x.to_string()).unwrap_or_default();
                    if !u.is_empty() && !u.starts_with("https://ps5.local/") {
                        *ACTIVE_BROWSER_URL.lock().unwrap() = u.clone();
                    }
                    send_to(&app_nav, "main", "browser:state", json!({ "url": u, "loading": false }));
                } else {
                    let u = payload.url().to_string();
                    send_to(&app_nav, "main", "browser:state", json!({ "url": u, "loading": true }));
                }
            })
            .on_download(move |_wv, event| {
                match event {
                    tauri::webview::DownloadEvent::Requested { url, destination } => {
                        if let Ok(dl_dir) = app_dl.path().download_dir() {
                            let _ = std::fs::create_dir_all(&dl_dir);
                            if let Some(fname) = destination.file_name().or_else(|| {
                                url.path_segments()
                                    .and_then(|s| s.last())
                                    .filter(|n| !n.is_empty())
                                    .map(std::ffi::OsStr::new)
                            }) {
                                *destination = dl_dir.join(fname);
                            }
                        }
                        let name = destination
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| "File".into());
                        crate::util::send(
                            &app_dl,
                            "notify",
                            json!({
                                "title": name,
                                "body": "Downloading…",
                                "icon": "download",
                                "kind": "downloads",
                                "template": "A"
                            }),
                        );
                        true
                    }
                    tauri::webview::DownloadEvent::Finished { url: _, path, success } => {
                        let name = path
                            .as_ref()
                            .and_then(|p| p.file_name())
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| "File".into());
                        crate::util::send(
                            &app_dl,
                            "notify",
                            json!({
                                "title": name,
                                "body": if success { "Download complete" } else { "Download failed" },
                                "icon": "download",
                                "kind": "downloads",
                                "template": "A",
                                "error": !success
                            }),
                        );
                        true
                    }
                    _ => true,
                }
            });
        let res = main_win
            .add_child(builder, pos, size)
            .map(|wv| {
                let _ = wv.set_focus();
                if !is_yt {
                    ensure_cursor_thread();
                    if let (Ok(wp), Ok(ws)) = (main_win.outer_position(), main_win.outer_size()) {
                        let cx = wp.x + (ws.width as i32) / 2;
                        let cy = wp.y + (ws.height as i32) / 2;
                        unsafe {
                            let _ = windows::Win32::UI::WindowsAndMessaging::SetCursorPos(cx, cy);
                        }
                    }
                }
            })
            .map_err(|e| format!("Failed to open browser webview: {e}"));
        let _ = tx.send(res);
    })
    .map_err(|e| format!("Main thread dispatch failed: {e}"))?;

    rx.await.map_err(|_| "Browser open cancelled".to_string())?
}

pub fn navigate(app: &AppHandle, target: &str) -> Result<(), String> {
    let Some(wv) = app.get_webview(WEBVIEW_LABEL) else {
        return Err("Browser is not open".into());
    };
    match target {
        "back" => wv.eval("history.back()").map_err(|e| e.to_string()),
        "forward" => wv.eval("history.forward()").map_err(|e| e.to_string()),
        "reload" => wv.eval("location.reload()").map_err(|e| e.to_string()),
        other => {
            let url = normalize_url(other);
            let parsed: tauri::Url = url.parse().map_err(|e| format!("Invalid URL: {e}"))?;
            wv.navigate(parsed).map_err(|e| e.to_string())
        }
    }
}

pub fn eval(app: &AppHandle, js: &str) -> Result<(), String> {
    let Some(wv) = app.get_webview(WEBVIEW_LABEL) else {
        return Ok(());
    };
    wv.eval(js).map_err(|e| e.to_string())
}

fn place_child_bounds(
    wv: &tauri::Webview,
    pos: PhysicalPosition<i32>,
    size: PhysicalSize<u32>,
    offscreen: bool,
) {
    let x = if offscreen { -32000 } else { pos.x };
    let y = if offscreen { -32000 } else { pos.y };
    let w_px = size.width.max(320) as i32;
    let h_px = size.height.max(160) as i32;
    let _ = wv.with_webview(move |w| unsafe {
        use windows::Win32::Foundation::{HWND, RECT};
        use windows::Win32::UI::WindowsAndMessaging::{
            SetWindowPos, HWND_BOTTOM, HWND_TOP, SWP_NOACTIVATE, SWP_SHOWWINDOW,
        };
        let c = w.controller();
        let _ = c.SetIsVisible(true);
        let _ = c.SetBounds(RECT {
            left: 0,
            top: 0,
            right: w_px,
            bottom: h_px,
        });
        let mut ch_raw = Default::default();
        if c.ParentWindow(&mut ch_raw).is_ok() {
            let ch = HWND(ch_raw.0 as _);
            let _ = SetWindowPos(
                ch,
                Some(if offscreen { HWND_BOTTOM } else { HWND_TOP }),
                x,
                y,
                w_px,
                h_px,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
        let _ = c.NotifyParentWindowPositionChanged();
    });
}

pub fn resize(app: &AppHandle, top_offset: Option<f64>) -> Result<(), String> {
    let top = match top_offset {
        Some(v) => {
            TOP_OFFSET_BITS.store(v.to_bits(), Ordering::Relaxed);
            v
        }
        None => f64::from_bits(TOP_OFFSET_BITS.load(Ordering::Relaxed)),
    };
    let Some(wv) = app.get_webview(WEBVIEW_LABEL) else {
        return Ok(());
    };
    let (pos, size) = physical_bounds(app, top);
    let target = (pos.x, pos.y, size.width, size.height);
    let mut last = LAST_BOUNDS.lock().unwrap();
    if *last != Some(target) {
        *last = Some(target);
        place_child_bounds(&wv, pos, size, MINIMIZED.load(Ordering::SeqCst));
    }
    Ok(())
}

fn emit_minimized(app: &AppHandle) {
    let active = MINIMIZED.load(Ordering::SeqCst);
    let mode = ACTIVE_BROWSER_MODE.lock().unwrap().clone();
    let url = ACTIVE_BROWSER_URL.lock().unwrap().clone();
    send_to(
        app,
        "main",
        "browser:minimized",
        json!({
            "active": active,
            "mode": if active { mode } else { String::new() },
            "url": if active { url } else { String::new() },
        }),
    );
}

fn focus_main_page(app: &AppHandle) {
    if let Some(w) = app.get_window("main") {
        let _ = w.set_focus();
    }
    if let Some(mw) = app.get_webview("main") {
        let _ = mw.set_focus();
        crate::webview2::focus_webview(&mw);
    }
}

pub fn set_visible(app: &AppHandle, visible: bool) -> Result<(), String> {
    let app_c = app.clone();
    let _ = app.run_on_main_thread(move || {
        let Some(wv) = app_c.get_webview(WEBVIEW_LABEL) else {
            if !visible {
                focus_main_page(&app_c);
            }
            return;
        };
        let top = f64::from_bits(TOP_OFFSET_BITS.load(Ordering::Relaxed));
        let (pos, size) = physical_bounds(&app_c, top);
        if visible {
            let _ = wv.eval("window.__ps5BgPaused = false;");
            *LAST_BOUNDS.lock().unwrap() = Some((pos.x, pos.y, size.width, size.height));
            place_child_bounds(&wv, pos, size, false);
            let _ = wv.set_focus();
            if ACTIVE_BROWSER_MODE.lock().unwrap().as_str() == "browser" {
                ensure_cursor_thread();
            }
        } else {
            CURSOR_VX.store(0, Ordering::Relaxed);
            CURSOR_VY.store(0, Ordering::Relaxed);
            CURSOR_X_UNTIL_MS.store(0, Ordering::Relaxed);
            CURSOR_Y_UNTIL_MS.store(0, Ordering::Relaxed);
            CURSOR_THREAD_RUNNING.store(false, Ordering::SeqCst);
            let _ = wv.eval("window.__ps5BgPaused = true;");
            place_child_bounds(&wv, pos, size, true);
            focus_main_page(&app_c);
        }
    });
    Ok(())
}

pub fn minimize(app: &AppHandle) -> Result<(), String> {
    CURSOR_VX.store(0, Ordering::Relaxed);
    CURSOR_VY.store(0, Ordering::Relaxed);
    CURSOR_X_UNTIL_MS.store(0, Ordering::Relaxed);
    CURSOR_Y_UNTIL_MS.store(0, Ordering::Relaxed);
    CURSOR_THREAD_RUNNING.store(false, Ordering::SeqCst);
    let app_c = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(wv) = app_c.get_webview(WEBVIEW_LABEL) {
            if let Ok(u) = wv.url() {
                let s = u.to_string();
                if !s.is_empty() && !s.starts_with("https://ps5.local/") {
                    *ACTIVE_BROWSER_URL.lock().unwrap() = s;
                }
            }
            let _ = wv.eval("window.__ps5BgPaused = true;");
            let top = f64::from_bits(TOP_OFFSET_BITS.load(Ordering::Relaxed));
            let (pos, size) = physical_bounds(&app_c, top);
            place_child_bounds(&wv, pos, size, true);
            MINIMIZED.store(true, Ordering::SeqCst);
        } else {
            MINIMIZED.store(false, Ordering::SeqCst);
        }
        focus_main_page(&app_c);
        emit_minimized(&app_c);
    });
    Ok(())
}

pub async fn resume(app: &AppHandle, top_offset: Option<f64>) -> Result<bool, String> {
    let top = match top_offset {
        Some(v) => {
            TOP_OFFSET_BITS.store(v.to_bits(), Ordering::Relaxed);
            v
        }
        None => f64::from_bits(TOP_OFFSET_BITS.load(Ordering::Relaxed)),
    };
    let app_c = app.clone();
    let (tx, rx) = tokio::sync::oneshot::channel::<bool>();
    app.run_on_main_thread(move || {
        let Some(wv) = app_c.get_webview(WEBVIEW_LABEL) else {
            MINIMIZED.store(false, Ordering::SeqCst);
            *LAST_BOUNDS.lock().unwrap() = None;
            emit_minimized(&app_c);
            let _ = tx.send(false);
            return;
        };
        let (pos, size) = physical_bounds(&app_c, top);
        *LAST_BOUNDS.lock().unwrap() = Some((pos.x, pos.y, size.width, size.height));
        let _ = wv.eval("window.__ps5BgPaused = false;");
        place_child_bounds(&wv, pos, size, false);
        let _ = wv.set_focus();
        if ACTIVE_BROWSER_MODE.lock().unwrap().as_str() == "browser" {
            ensure_cursor_thread();
        }
        MINIMIZED.store(false, Ordering::SeqCst);
        emit_minimized(&app_c);
        let _ = tx.send(true);
    })
    .map_err(|e| format!("Main thread dispatch failed: {e}"))?;
    rx.await.map_err(|_| "Browser resume cancelled".to_string())
}

pub fn close(app: &AppHandle) -> Result<(), String> {
    CURSOR_VX.store(0, Ordering::Relaxed);
    CURSOR_VY.store(0, Ordering::Relaxed);
    CURSOR_X_UNTIL_MS.store(0, Ordering::Relaxed);
    CURSOR_Y_UNTIL_MS.store(0, Ordering::Relaxed);
    CURSOR_THREAD_RUNNING.store(false, Ordering::SeqCst);
    MINIMIZED.store(false, Ordering::SeqCst);
    *LAST_BOUNDS.lock().unwrap() = None;
    *ACTIVE_BROWSER_MODE.lock().unwrap() = String::new();
    *ACTIVE_BROWSER_URL.lock().unwrap() = String::new();
    let app_c = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(wv) = app_c.get_webview(WEBVIEW_LABEL) {
            let _ = wv.close();
        }
        focus_main_page(&app_c);
        emit_minimized(&app_c);
    });
    Ok(())
}

pub fn mouse_move(dx: i32, dy: i32) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_MOVE, MOUSEINPUT,
    };
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: 0,
                dwFlags: MOUSEEVENTF_MOVE,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    unsafe {
        let _ = SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
    }
}

pub fn mouse_click() {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEINPUT,
    };
    let make = |flags| INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let inputs = [make(MOUSEEVENTF_LEFTDOWN), make(MOUSEEVENTF_LEFTUP)];
    unsafe {
        let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

pub fn send_key(name: &str) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VIRTUAL_KEY,
        VK_BACK, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_UP,
    };
    let vk: VIRTUAL_KEY = match name {
        "up" => VK_UP,
        "down" => VK_DOWN,
        "left" => VK_LEFT,
        "right" => VK_RIGHT,
        "enter" => VK_RETURN,
        "back" => VK_BACK,
        "escape" => VK_ESCAPE,
        _ => return,
    };
    let make = |flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let inputs = [make(Default::default()), make(KEYEVENTF_KEYUP)];
    unsafe {
        let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

const PIN_LABEL: &str = "pinned-side";

const PIN_WATCH_SCRIPT: &str = r##"
(function() {
  if (window.__ps5PinWatch) return;
  window.__ps5PinWatch = true;
  if (!location.pathname.startsWith('/watch')) return;
  const st = document.createElement('style');
  st.textContent = `
    html, body { overflow: hidden !important; background: #000 !important; margin: 0 !important; padding: 0 !important; }
    #masthead-container, #secondary, #below, #comments, #related,
    ytd-mini-guide-renderer, tp-yt-app-drawer, .ytp-chrome-top { display: none !important; }
    #movie_player, .html5-video-player {
      position: fixed !important;
      inset: 0 !important;
      width: 100vw !important;
      height: 100vh !important;
      max-width: 100vw !important;
      max-height: 100vh !important;
      z-index: 999999 !important;
      background: #000 !important;
    }
    .html5-video-container {
      position: relative !important;
      width: 100% !important;
      height: 100% !important;
    }
    video.html5-main-video {
      position: absolute !important;
      inset: 0 !important;
      width: 100% !important;
      height: 100% !important;
      left: 0 !important;
      top: 0 !important;
      object-fit: contain !important;
    }
  `;
  const mountPinStyle = () => {
    const root = document.head || document.documentElement;
    if (!root) {
      setTimeout(mountPinStyle, 30);
      return;
    }
    if (!st.isConnected) root.appendChild(st);
  };
  mountPinStyle();
  let tries = 0;
  const iv = setInterval(() => {
    tries++;
    if (window.__ps5PinStarted || window.__ps5PinUserPaused || tries > 30) {
      if (window.__ps5PinStarted || tries > 30) clearInterval(iv);
      return;
    }
    const v = document.querySelector('video.html5-main-video') || document.querySelector('video');
    if (v && v.readyState >= 1) {
      if (!v.paused && v.currentTime > 0.1) {
        window.__ps5PinStarted = true;
        clearInterval(iv);
        return;
      }
      if (v.paused) {
        v.play().then(() => {
          window.__ps5PinStarted = true;
          clearInterval(iv);
        }).catch(() => {});
      }
    }
  }, 400);
})();
"##;

fn extract_yt_vid(url: &str) -> Option<String> {
    for pat in ["v=", "/shorts/", "/live/", "youtu.be/"] {
        if let Some(i) = url.find(pat) {
            let rest = &url[i + pat.len()..];
            let vid: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .collect();
            if vid.len() == 11 {
                return Some(vid);
            }
        }
    }
    None
}

fn extract_yt_time(url: &str) -> Option<u64> {
    for pat in ["?t=", "&t="] {
        if let Some(i) = url.find(pat) {
            let rest = &url[i + pat.len()..];
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(sec) = digits.parse::<u64>() {
                return Some(sec);
            }
        }
    }
    None
}

pub async fn sync_yt_id(app: &AppHandle) -> Result<serde_json::Value, String> {
    let app_c = app.clone();
    let (tx, rx) = tokio::sync::oneshot::channel::<serde_json::Value>();
    let tx_slot = std::sync::Arc::new(std::sync::Mutex::new(Some(tx)));
    let tx_slot2 = tx_slot.clone();
    app.run_on_main_thread(move || {
        let Some(w) = app_c.get_webview(WEBVIEW_LABEL) else {
            if let Some(t) = tx_slot2.lock().unwrap().take() {
                let _ = t.send(json!({ "vid": "", "time": 0 }));
            }
            return;
        };
        let tx_cb = tx_slot2.clone();
        let js = "(function(){var vid=window.__ps5LastVid||'';if(!vid){var m=location.href.match(/[?&]v=([a-zA-Z0-9_-]{11})/);if(m)vid=m[1];}var vs=Array.from(document.querySelectorAll('video'));var v=vs.find(function(x){return isFinite(x.duration)&&x.duration>0&&(x.readyState>0||!x.paused);})||vs[0];var t=v&&isFinite(v.currentTime)?Math.floor(v.currentTime):0;return {vid:vid,time:t};})()";
        let res = w.with_webview(move |wv| unsafe {
            let Ok(core) = wv.controller().CoreWebView2() else {
                if let Some(t) = tx_cb.lock().unwrap().take() {
                    let _ = t.send(json!({ "vid": "", "time": 0 }));
                }
                return;
            };
            let handler = webview2_com::ExecuteScriptCompletedHandler::create(Box::new(move |err, result_json| {
                let val = if err.is_ok() {
                    serde_json::from_str::<serde_json::Value>(&result_json)
                        .ok()
                        .filter(|v| v.is_object())
                        .unwrap_or_else(|| json!({ "vid": "", "time": 0 }))
                } else {
                    json!({ "vid": "", "time": 0 })
                };
                if let Some(vid) = val["vid"].as_str().filter(|s| s.len() == 11) {
                    let sec = val["time"].as_u64().unwrap_or(0);
                    *LAST_YT_VID.lock().unwrap() = (vid.to_string(), sec);
                }
                if let Some(t) = tx_cb.lock().unwrap().take() {
                    let _ = t.send(val);
                }
                Ok(())
            }));
            if core.ExecuteScript(&windows::core::HSTRING::from(js), &handler).is_err() {
                if let Some(t) = tx_slot2.lock().unwrap().take() {
                    let _ = t.send(json!({ "vid": "", "time": 0 }));
                }
            }
        });
        if res.is_err() {
            if let Some(t) = tx_slot.lock().unwrap().take() {
                let _ = t.send(json!({ "vid": "", "time": 0 }));
            }
        }
    })
    .map_err(|e| format!("Main thread dispatch failed: {e}"))?;
    match tokio::time::timeout(std::time::Duration::from_millis(800), rx).await {
        Ok(Ok(v)) => Ok(v),
        _ => Ok(json!({ "vid": "", "time": 0 })),
    }
}

fn pin_dims(size: &str) -> (f64, f64) {
    match size {
        "sm" => (360.0, 205.0),
        "lg" => (640.0, 360.0),
        _ => (460.0, 265.0),
    }
}

fn pin_pos_for(mon: (f64, f64, f64, f64), pw: f64, ph: f64, corner: &str) -> (f64, f64) {
    let (mon_x, mon_y, mon_w, mon_h) = mon;
    let pad = 20.0_f64;
    match corner {
        "tl" => (mon_x + pad, mon_y + pad),
        "bl" => (mon_x + pad, mon_y + mon_h - ph - pad),
        "br" => (mon_x + mon_w - pw - pad, mon_y + mon_h - ph - pad),
        _ => (mon_x + mon_w - pw - pad, mon_y + pad),
    }
}

pub async fn pin_side(app: &AppHandle, url: &str, mode: &str, corner: &str, use_current: bool, size: &str, volume: Option<f64>) -> Result<String, String> {
    let fallback_url = normalize_url(url);
    let is_yt = mode == "youtube";
    let corner = corner.to_string();
    let size_key = size.to_string();
    let init_vol = volume.unwrap_or(100.0).clamp(0.0, 100.0);
    let app_c = app.clone();
    let (tx, rx) = tokio::sync::oneshot::channel::<Result<String, String>>();
    app.run_on_main_thread(move || {
        let live_url = app_c
            .get_webview(WEBVIEW_LABEL)
            .and_then(|w| w.url().ok())
            .map(|u| u.to_string())
            .filter(|u| !u.is_empty());
        if let Some(wv) = app_c.get_webview(WEBVIEW_LABEL) {
            let _ = wv.close();
        }
        MINIMIZED.store(false, Ordering::SeqCst);
        *ACTIVE_BROWSER_MODE.lock().unwrap() = String::new();
        *ACTIVE_BROWSER_URL.lock().unwrap() = String::new();
        emit_minimized(&app_c);

        let mut target = if use_current {
            if is_yt {
                let (vid, sec) = LAST_YT_VID.lock().unwrap().clone();
                if vid.len() == 11 {
                    if sec > 2 {
                        format!("https://www.youtube.com/watch?v={vid}&t={sec}s")
                    } else {
                        format!("https://www.youtube.com/watch?v={vid}")
                    }
                } else if let Some(u) = &live_url {
                    if let Some(v) = extract_yt_vid(u) {
                        format!("https://www.youtube.com/watch?v={v}")
                    } else {
                        u.clone()
                    }
                } else {
                    fallback_url
                }
            } else {
                live_url.unwrap_or(fallback_url)
            }
        } else {
            fallback_url
        };

        if is_yt && (target.contains("youtube.com/tv") || target.contains("/embed/")) {
            if let Some(vid) = extract_yt_vid(&target) {
                target = match extract_yt_time(&target) {
                    Some(sec) if sec > 2 => format!("https://www.youtube.com/watch?v={vid}&t={sec}s"),
                    _ => format!("https://www.youtube.com/watch?v={vid}"),
                };
            }
        }
        let use_tv_ua = is_yt && !target.contains("/watch");
        let parsed: tauri::Url = match target.parse() {
            Ok(u) => u,
            Err(e) => {
                let _ = tx.send(Err(format!("Invalid URL: {e}")));
                return;
            }
        };
        for (label, w) in app_c.webview_windows() {
            if label.starts_with(PIN_LABEL) {
                let _ = w.close();
            }
        }
        let new_label = format!("{PIN_LABEL}-{}", PIN_SEQ.fetch_add(1, Ordering::Relaxed));
        let (mon_x, mon_y, mon_w, mon_h) = app_c
            .get_window("main")
            .and_then(|w| w.current_monitor().ok().flatten())
            .map(|m| {
                let s = m.scale_factor();
                let p = m.position();
                let sz = m.size();
                (p.x as f64 / s, p.y as f64 / s, sz.width as f64 / s, sz.height as f64 / s)
            })
            .unwrap_or((0.0, 0.0, 1920.0, 1080.0));
        let (pw, ph) = pin_dims(&size_key);
        let (px, py) = pin_pos_for((mon_x, mon_y, mon_w, mon_h), pw, ph, &corner);
        let app_pin = app_c.clone();
        let vol_script = format!(
            "(function(){{var target={init_vol:.0};var apply=function(){{if(window.__ps5PinVolSet)return;var vs=Array.from(document.querySelectorAll('video'));var v=vs.find(function(x){{return isFinite(x.duration)&&x.duration>0;}})||vs[0];var mp=document.getElementById('movie_player');if(mp&&typeof mp.setVolume==='function'){{try{{mp.setVolume(target);}}catch(e){{}}}}if(v)v.volume=Math.max(0,Math.min(1,target/100));}};var n=0;var iv=setInterval(function(){{if(window.__ps5PinVolSet||++n>15){{clearInterval(iv);return;}}apply();}},400);apply();}})();"
        );
        let builder = crate::browser_args(tauri::WebviewWindowBuilder::new(&app_c, &new_label, WebviewUrl::External(parsed)))
            .title("PS5 Pin to Side")
            .inner_size(pw, ph)
            .position(px, py)
            .visible(true)
            .focused(false)
            .always_on_top(true)
            .decorations(false)
            .skip_taskbar(true)
            .resizable(true)
            .user_agent(if use_tv_ua { TV_UA } else { DESKTOP_UA })
            .initialization_script(if is_yt { YT_ADBLOCK_SCRIPT } else { BROWSER_HELPER_SCRIPT })
            .initialization_script(if is_yt { PIN_WATCH_SCRIPT } else { "" })
            .initialization_script(if init_vol < 99.5 { &vol_script } else { "" })
            .initialization_script(r##"
(function() {
  if (window.__ps5PinBtn) return;
  window.__ps5PinBtn = true;
  const add = () => {
    if (!document.body || document.getElementById('__ps5_unpin')) return;
    const btn = document.createElement('button');
    btn.id = '__ps5_unpin';
    btn.textContent = '✕';
    btn.title = 'Close';
    btn.style.cssText = 'position:fixed;top:10px;right:10px;z-index:2147483647;width:32px;height:32px;border-radius:999px;border:1.5px solid rgba(255,255,255,0.45);background:rgba(20,24,36,0.92);color:#fff;font-size:15px;font-weight:700;cursor:pointer;opacity:0.9;box-shadow:0 2px 10px rgba(0,0,0,0.6);transition:transform 0.12s,background 0.12s;';
    btn.onmouseenter = () => { btn.style.background = '#dc2626'; btn.style.transform = 'scale(1.1)'; };
    btn.onmouseleave = () => { btn.style.background = 'rgba(20,24,36,0.92)'; btn.style.transform = 'scale(1)'; };
    btn.onclick = (e) => {
      e.stopPropagation();
      const v = document.querySelector('video');
      const sec = v && isFinite(v.currentTime) ? Math.floor(v.currentTime) : 0;
      window.location.href = 'https://ps5.local/unpin?t=' + sec;
    };
    document.body.appendChild(btn);
  };
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', add);
  else add();
  let timer = setInterval(() => {
    add();
    if (document.getElementById('__ps5_unpin')) clearInterval(timer);
  }, 1500);
})();
"##)
            .on_navigation(move |url| {
                if url.host_str() == Some("ps5.local") && (url.path() == "/unpin" || url.path() == "/expand") {
                    let is_expand = url.path() == "/expand";
                    let mut final_url = PIN_ACTIVE_URL.lock().unwrap().clone();
                    let active_mode = PIN_ACTIVE_MODE.lock().unwrap().clone();
                    if let Some(q) = url.query() {
                        let mut sec_opt: Option<u64> = None;
                        let mut vid_opt: Option<String> = None;
                        for part in q.split('&') {
                            if let Some(s) = part.strip_prefix("t=") {
                                sec_opt = s.parse::<u64>().ok();
                            } else if let Some(v) = part.strip_prefix("v=") {
                                if v.len() == 11 {
                                    vid_opt = Some(v.to_string());
                                }
                            }
                        }
                        if let Some(sec) = sec_opt {
                            let mut cur = PIN_ACTIVE_URL.lock().unwrap();
                            if let Some(vid) = vid_opt.or_else(|| extract_yt_vid(&cur)) {
                                let updated = if sec > 2 {
                                    format!("https://www.youtube.com/watch?v={vid}&t={sec}s")
                                } else {
                                    format!("https://www.youtube.com/watch?v={vid}")
                                };
                                *LAST_YT_VID.lock().unwrap() = (vid, sec);
                                *cur = updated.clone();
                                final_url = updated.clone();
                                if !is_expand {
                                    send_to(&app_pin, "main", "browser:pinned", json!({ "active": false, "url": updated }));
                                }
                            }
                        }
                    }
                    let _ = unpin_side(&app_pin);
                    if is_expand {
                        send_to(
                            &app_pin,
                            "main",
                            "browser:expand-pin",
                            json!({ "url": final_url, "mode": if active_mode == "browser" { "browser" } else { "youtube" } }),
                        );
                    }
                    return false;
                }
                true
            });
        let res = builder
            .build()
            .map(|w| {
                let _ = w.show();
                let _ = w.set_always_on_top(true);
                *PIN_ACTIVE_URL.lock().unwrap() = target.clone();
                *PIN_ACTIVE_MODE.lock().unwrap() = if is_yt { "youtube".into() } else { "browser".into() };
                send_to(
                    &app_c,
                    "main",
                    "browser:pinned",
                    json!({ "active": true, "url": target, "mode": if is_yt { "youtube" } else { "browser" } }),
                );
                let app_ev = app_c.clone();
                let lbl = new_label.clone();
                w.on_window_event(move |e| {
                    if matches!(e, tauri::WindowEvent::Destroyed) {
                        let any_left = app_ev.webview_windows().keys().any(|k| k.starts_with(PIN_LABEL) && k != &lbl);
                        if !any_left {
                            send_to(&app_ev, "main", "browser:pinned", json!({ "active": false }));
                        }
                    }
                });
                target
            })
            .map_err(|e| format!("Failed to open Pin to Side: {e}"));
        let _ = tx.send(res);
    })
    .map_err(|e| format!("Main thread dispatch failed: {e}"))?;
    rx.await.map_err(|_| "Pin to Side cancelled".to_string())?
}

pub fn unpin_side(app: &AppHandle) -> Result<(), String> {
    let mut closed = false;
    for (label, w) in app.webview_windows() {
        if label.starts_with(PIN_LABEL) {
            let _ = w.close();
            closed = true;
        }
    }
    if closed {
        send_to(app, "main", "browser:pinned", json!({ "active": false }));
    }
    Ok(())
}

pub async fn pin_info(app: &AppHandle) -> Result<serde_json::Value, String> {
    let app_c = app.clone();
    let (tx, rx) = tokio::sync::oneshot::channel::<serde_json::Value>();
    let tx_slot = std::sync::Arc::new(std::sync::Mutex::new(Some(tx)));
    let tx_slot2 = tx_slot.clone();
    app.run_on_main_thread(move || {
        let Some((_, w)) = app_c.webview_windows().into_iter().find(|(label, _)| label.starts_with(PIN_LABEL)) else {
            if let Some(t) = tx_slot2.lock().unwrap().take() {
                let _ = t.send(json!({ "active": false }));
            }
            return;
        };
        let tx_cb = tx_slot2.clone();
        let js = "(function(){var vs=Array.from(document.querySelectorAll('video'));var v=vs.find(function(x){return isFinite(x.duration)&&x.duration>0&&(x.readyState>0||!x.paused);})||vs.find(function(x){return isFinite(x.duration)&&x.duration>0;})||vs[0];var mp=document.getElementById('movie_player');var t=(v&&isFinite(v.currentTime)?v.currentTime:0)||((mp&&typeof mp.getCurrentTime==='function')?(mp.getCurrentTime()||0):0);var d=(v&&isFinite(v.duration)?v.duration:0)||((mp&&typeof mp.getDuration==='function')?(mp.getDuration()||0):0);var p=v?!!v.paused:!!(mp&&typeof mp.getPlayerState==='function'&&mp.getPlayerState()===2);var m=v?!!v.muted:false;var vol=mp&&typeof mp.getVolume==='function'?Math.round(mp.getVolume()):(v?Math.round(v.volume*100):100);return {active:true,time:Math.floor(t),duration:Math.floor(d),paused:p,muted:m,volume:Math.max(0,Math.min(100,vol))};})()";
        let res = w.with_webview(move |wv| unsafe {
            let Ok(core) = wv.controller().CoreWebView2() else {
                if let Some(t) = tx_cb.lock().unwrap().take() {
                    let _ = t.send(json!({ "active": true, "time": 0, "duration": 0, "paused": false, "muted": false }));
                }
                return;
            };
            let handler = webview2_com::ExecuteScriptCompletedHandler::create(Box::new(move |err, result_json| {
                let val = if err.is_ok() {
                    serde_json::from_str::<serde_json::Value>(&result_json)
                        .ok()
                        .filter(|v| v.is_object())
                        .unwrap_or_else(|| json!({ "active": true, "time": 0, "duration": 0, "paused": false, "muted": false }))
                } else {
                    json!({ "active": true, "time": 0, "duration": 0, "paused": false, "muted": false })
                };
                if let Some(t) = tx_cb.lock().unwrap().take() {
                    let _ = t.send(val);
                }
                Ok(())
            }));
            if core.ExecuteScript(&windows::core::HSTRING::from(js), &handler).is_err() {
                if let Some(t) = tx_slot2.lock().unwrap().take() {
                    let _ = t.send(json!({ "active": true, "time": 0, "duration": 0, "paused": false, "muted": false }));
                }
            }
        });
        if res.is_err() {
            if let Some(t) = tx_slot.lock().unwrap().take() {
                let _ = t.send(json!({ "active": true, "time": 0, "duration": 0, "paused": false, "muted": false }));
            }
        }
    })
    .map_err(|e| format!("Main thread dispatch failed: {e}"))?;
    match tokio::time::timeout(std::time::Duration::from_millis(800), rx).await {
        Ok(Ok(v)) => Ok(v),
        _ => {
            let active = app.webview_windows().keys().any(|k| k.starts_with(PIN_LABEL));
            Ok(json!({ "active": active, "time": 0, "duration": 0, "paused": false, "muted": false }))
        }
    }
}

pub fn pin_control(app: &AppHandle, cmd: &str, corner: &str, time: Option<f64>, size: &str, volume: Option<f64>) -> Result<bool, String> {
    let Some((_, w)) = app.webview_windows().into_iter().find(|(label, _)| label.starts_with(PIN_LABEL)) else {
        return Ok(false);
    };
    const ACTIVE_VID: &str = "var vs=Array.from(document.querySelectorAll('video'));var v=vs.find(function(x){return isFinite(x.duration)&&x.duration>0&&(x.readyState>0||!x.paused);})||vs.find(function(x){return isFinite(x.duration)&&x.duration>0;})||vs[0];";
    match cmd {
        "volume" => {
            if let Some(lvl) = volume.or(time) {
                if lvl.is_finite() {
                    let clamped = lvl.clamp(0.0, 100.0);
                    let w_v = w.clone();
                    let js = format!(
                        "(function(){{window.__ps5PinVolSet=true;{ACTIVE_VID}var mp=document.getElementById('movie_player');if(mp&&typeof mp.setVolume==='function'){{try{{mp.setVolume({clamped:.0});}}catch(e){{}}}}if(v){{v.volume={:.3};if({clamped:.0}>0&&v.muted)v.muted=false;}}}})();",
                        clamped / 100.0
                    );
                    let _ = app.run_on_main_thread(move || { let _ = w_v.eval(&js); });
                }
            }
        }
        "resize" => {
            let (pw, ph) = pin_dims(size);
            let mon = app
                .get_window("main")
                .and_then(|mw| mw.current_monitor().ok().flatten())
                .map(|m| {
                    let s = m.scale_factor();
                    let p = m.position();
                    let sz = m.size();
                    (p.x as f64 / s, p.y as f64 / s, sz.width as f64 / s, sz.height as f64 / s)
                })
                .unwrap_or((0.0, 0.0, 1920.0, 1080.0));
            let (px, py) = pin_pos_for(mon, pw, ph, corner);
            let _ = w.set_size(tauri::LogicalSize::new(pw, ph));
            let _ = w.set_position(tauri::LogicalPosition::new(px, py));
        }
        "toggle" => {
            let w_t = w.clone();
            let js = format!("(function(){{{ACTIVE_VID}if(v){{if(v.paused){{window.__ps5PinUserPaused=false;v.play().catch(function(){{}});}}else{{window.__ps5PinUserPaused=true;v.pause();}}}}}})();");
            let _ = app.run_on_main_thread(move || { let _ = w_t.eval(&js); });
        }
        "seek" => {
            if let Some(sec) = time {
                if sec.is_finite() && sec >= 0.0 {
                    let w_seek = w.clone();
                    let js = format!(
                        "(function(){{{ACTIVE_VID}var mp=document.getElementById('movie_player');var d=(v&&isFinite(v.duration)?v.duration:0)||((mp&&typeof mp.getDuration==='function')?(mp.getDuration()||0):0);var tgt=d>0?Math.max(0,Math.min(d,{sec:.2})):Math.max(0,{sec:.2});if(mp&&typeof mp.seekTo==='function'){{try{{mp.seekTo(tgt,true);}}catch(e){{}}}}if(v&&isFinite(v.duration)&&Math.abs(v.currentTime-tgt)>2){{v.currentTime=Math.max(0,Math.min(v.duration,tgt));}}}})();"
                    );
                    let _ = app.run_on_main_thread(move || {
                        let _ = w_seek.eval(&js);
                    });
                }
            }
        }
        "back10" => {
            let w_b = w.clone();
            let js = format!("(function(){{{ACTIVE_VID}var mp=document.getElementById('movie_player');var cur=(v&&isFinite(v.currentTime)?v.currentTime:0)||((mp&&typeof mp.getCurrentTime==='function')?(mp.getCurrentTime()||0):0);var tgt=Math.max(0,cur-10);if(mp&&typeof mp.seekTo==='function'){{try{{mp.seekTo(tgt,true);}}catch(e){{}}}}if(v&&isFinite(v.duration)&&Math.abs(v.currentTime-tgt)>2)v.currentTime=tgt;}})();");
            let _ = app.run_on_main_thread(move || { let _ = w_b.eval(&js); });
        }
        "fwd10" => {
            let w_f = w.clone();
            let js = format!("(function(){{{ACTIVE_VID}var mp=document.getElementById('movie_player');var cur=(v&&isFinite(v.currentTime)?v.currentTime:0)||((mp&&typeof mp.getCurrentTime==='function')?(mp.getCurrentTime()||0):0);var d=(v&&isFinite(v.duration)?v.duration:0)||((mp&&typeof mp.getDuration==='function')?(mp.getDuration()||0):0);var tgt=d>0?Math.min(d,cur+10):cur+10;if(mp&&typeof mp.seekTo==='function'){{try{{mp.seekTo(tgt,true);}}catch(e){{}}}}if(v&&isFinite(v.duration)&&Math.abs(v.currentTime-tgt)>2)v.currentTime=tgt;}})();");
            let _ = app.run_on_main_thread(move || { let _ = w_f.eval(&js); });
        }
        "mute" => {
            let w_m = w.clone();
            let js = format!("(function(){{{ACTIVE_VID}if(v)v.muted=!v.muted;}})();");
            let _ = app.run_on_main_thread(move || { let _ = w_m.eval(&js); });
        }
        "move" => {
            let mon = app
                .get_window("main")
                .and_then(|mw| mw.current_monitor().ok().flatten())
                .map(|m| {
                    let s = m.scale_factor();
                    let p = m.position();
                    let sz = m.size();
                    (p.x as f64 / s, p.y as f64 / s, sz.width as f64 / s, sz.height as f64 / s)
                })
                .unwrap_or((0.0, 0.0, 1920.0, 1080.0));
            let s = w.scale_factor().unwrap_or(1.0);
            let (pw, ph) = w
                .outer_size()
                .map(|sz| (sz.width as f64 / s, sz.height as f64 / s))
                .unwrap_or((460.0, 265.0));
            let (px, py) = pin_pos_for(mon, pw, ph, corner);
            let _ = w.set_position(tauri::LogicalPosition::new(px, py));
        }
        "expand" => {
            let _ = w.eval("(function(){var v=document.querySelector('video');var sec=v&&isFinite(v.currentTime)?Math.floor(v.currentTime):0;var m=location.href.match(/[?&]v=([a-zA-Z0-9_-]{11})/);var vid=m?m[1]:(window.__ps5LastVid||'');location.href='https://ps5.local/expand?t='+sec+(vid?'&v='+vid:'');})();");
        }
        _ => return Ok(false),
    }
    Ok(true)
}
