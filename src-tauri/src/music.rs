//! Integrated Persistent Console Music Player (Apple Music & Spotify WebView2).
//! Runs in its own child WebView2 ("music-player") independent of YouTube/Browser,
//! keeps audio playing smoothly in the background when minimized (or while gaming),
//! and uses the native Windows cursor (zero lag, full access to both web content and top bar).

use crate::util::{encode_uri_component, send, send_to};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use tauri::webview::WebviewBuilder;
use tauri::{AppHandle, Manager, PhysicalPosition, PhysicalSize, WebviewUrl};

const WEBVIEW_LABEL: &str = "music-player";

static TOP_OFFSET_BITS: AtomicU64 = AtomicU64::new(0);
static LAST_BOUNDS: Mutex<Option<(i32, i32, u32, u32)>> = Mutex::new(None);
static ACTIVE: AtomicBool = AtomicBool::new(false);
static MINIMIZED: AtomicBool = AtomicBool::new(false);
static VISIBLE: AtomicBool = AtomicBool::new(false);
static PLAYING: AtomicBool = AtomicBool::new(false);
static VOLUME_PCT: AtomicU64 = AtomicU64::new(100);
static SERVICE: Mutex<String> = Mutex::new(String::new());
static CURRENT_URL: Mutex<String> = Mutex::new(String::new());
static TRACK_TITLE: Mutex<String> = Mutex::new(String::new());
static TRACK_ARTIST: Mutex<String> = Mutex::new(String::new());

#[allow(dead_code)]
pub fn is_active(app: &AppHandle) -> bool {
    ACTIVE.load(Ordering::SeqCst) && VISIBLE.load(Ordering::SeqCst) && app.get_webview(WEBVIEW_LABEL).is_some()
}

pub fn default_url(service: &str) -> &'static str {
    match service {
        "spotify" => "https://open.spotify.com/",
        _ => "https://music.apple.com/",
    }
}

fn normalize_service(service: &str) -> &'static str {
    if service.eq_ignore_ascii_case("spotify") {
        "spotify"
    } else {
        "applemusic"
    }
}

pub fn state_snapshot() -> Value {
    let active = ACTIVE.load(Ordering::SeqCst);
    let minimized = MINIMIZED.load(Ordering::SeqCst);
    let visible = VISIBLE.load(Ordering::SeqCst);
    let playing = active && PLAYING.load(Ordering::SeqCst);
    let service = if active { SERVICE.lock().unwrap().clone() } else { String::new() };
    let url = if active { CURRENT_URL.lock().unwrap().clone() } else { String::new() };
    let title = if active { TRACK_TITLE.lock().unwrap().clone() } else { String::new() };
    let artist = if active { TRACK_ARTIST.lock().unwrap().clone() } else { String::new() };
    let volume = VOLUME_PCT.load(Ordering::Relaxed);
    json!({
        "active": active,
        "minimized": active && minimized,
        "visible": active && visible,
        "service": service,
        "url": url,
        "title": title,
        "artist": artist,
        "playing": playing,
        "volume": volume,
    })
}

fn emit_state(app: &AppHandle) {
    send(app, "music:state", state_snapshot());
}

const MUSIC_HELPER_SCRIPT: &str = r##"
(function() {
  // Never run inside embedded iframes (e.g. Apple ID idmsa.apple.com / OAuth frames).
  if (window.top !== window.self) return;
  if (window.__ps5MusicHelper) return;
  window.__ps5MusicHelper = true;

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
  `;
  const mountStyle = () => {
    try {
      const root = document.head || document.documentElement;
      if (root) {
        if (!style.isConnected) root.appendChild(style);
      } else {
        setTimeout(mountStyle, 60);
      }
    } catch (_) {}
  };
  mountStyle();

  let mx = Math.round((window.innerWidth || 1280) / 2);
  let my = Math.round((window.innerHeight || 720) / 2);
  let prevBtns = {};

  window.addEventListener('mousemove', (e) => {
    mx = e.clientX;
    my = e.clientY;
  }, { passive: true });

  function deepElementFromPoint(x, y) {
    let el = document.elementFromPoint(x, y);
    let guard = 0;
    while (el && el.shadowRoot && guard++ < 12) {
      const inner = el.shadowRoot.elementFromPoint(x, y);
      if (!inner || inner === el) break;
      el = inner;
    }
    return el;
  }

  function queryDeep(selector, root) {
    const base = root || document;
    try {
      const direct = base.querySelector(selector);
      if (direct) return direct;
    } catch (_) {}
    const stack = [base];
    let seen = 0;
    while (stack.length && seen < 1200) {
      const node = stack.pop();
      seen++;
      if (node.shadowRoot) {
        try {
          const hit = node.shadowRoot.querySelector(selector);
          if (hit) return hit;
        } catch (_) {}
        const sc = node.shadowRoot.children;
        for (let i = sc.length - 1; i >= 0; i--) stack.push(sc[i]);
      }
      const ch = node.children;
      if (ch) {
        for (let i = ch.length - 1; i >= 0; i--) stack.push(ch[i]);
      }
    }
    return null;
  }

  function scrollSmart(dx, dy) {
    let el = deepElementFromPoint(mx, my);
    while (el && el !== document.body && el !== document.documentElement) {
      try {
        const cs = getComputedStyle(el);
        const canY = Math.abs(dy) > 0 && el.scrollHeight > el.clientHeight + 8 && /auto|scroll|overlay/i.test(cs.overflowY);
        const canX = Math.abs(dx) > 0 && el.scrollWidth > el.clientWidth + 8 && /auto|scroll|overlay/i.test(cs.overflowX);
        if (canY || canX) {
          el.scrollBy({ left: canX ? dx : 0, top: canY ? dy : 0, behavior: 'auto' });
          return;
        }
      } catch (_) {}
      el = el.parentElement || (el.getRootNode && el.getRootNode().host) || null;
    }
    const fallbacks = [
      '.main-view-container__scroll-node .os-viewport',
      '[data-overlayscrollbars-viewport]',
      '#scrollable-page',
      'main',
    ];
    for (const sel of fallbacks) {
      const box = document.querySelector(sel);
      if (box && box.scrollHeight > box.clientHeight + 8) {
        box.scrollBy({ left: dx, top: dy, behavior: 'auto' });
        return;
      }
    }
    window.scrollBy(dx, dy);
  }

  window.__ps5MusicScroll = function(dx, dy) {
    scrollSmart(dx, dy);
  };

  function sendAct(name) {
    try { window.location.href = 'https://ps5.local/music-act/' + name; } catch (_) {}
  }

  window.__ps5MusicBack = function() {
    const before = location.href;
    if (history.length <= 1) {
      sendAct('menu');
      return;
    }
    history.back();
    setTimeout(() => {
      if (location.href === before) sendAct('menu');
    }, 180);
  };

  function getMusicKit() {
    try {
      return window.MusicKit && typeof window.MusicKit.getInstance === 'function' ? window.MusicKit.getInstance() : null;
    } catch (_) {
      return null;
    }
  }

  window.__ps5MusicCmd = function(cmd, val) {
    try {
      const host = location.hostname || '';
      const mk = getMusicKit();
      if (mk) {
        if (cmd === 'toggle') {
          if (mk.isPlaying) mk.pause();
          else mk.play();
          return true;
        }
        if (cmd === 'play') { mk.play(); return true; }
        if (cmd === 'pause') { mk.pause(); return true; }
        if (cmd === 'next') { mk.skipToNextItem(); return true; }
        if (cmd === 'prev') { mk.skipToPreviousItem(); return true; }
        if (cmd === 'volume' && typeof val === 'number') {
          mk.volume = Math.max(0, Math.min(1, val / 100));
          return true;
        }
      }

      if (host.includes('spotify.com')) {
        const clickSel = (sel) => {
          const b = document.querySelector(sel);
          if (b) { b.click(); return true; }
          return false;
        };
        if (cmd === 'toggle' || cmd === 'play' || cmd === 'pause') {
          if (clickSel('button[data-testid="control-button-playpause"]')) return true;
        } else if (cmd === 'next') {
          if (clickSel('button[data-testid="control-button-skip-forward"]')) return true;
        } else if (cmd === 'prev') {
          if (clickSel('button[data-testid="control-button-skip-back"]')) return true;
        } else if (cmd === 'shuffle') {
          if (clickSel('button[data-testid="control-button-shuffle"]')) return true;
        } else if (cmd === 'repeat') {
          if (clickSel('button[data-testid="control-button-repeat"]')) return true;
        }
      }

      if (host.includes('music.apple.com')) {
        const clickDeep = (sels) => {
          for (const sel of sels) {
            const b = queryDeep(sel);
            if (b) { b.click(); return true; }
          }
          return false;
        };
        if (cmd === 'toggle' || cmd === 'play' || cmd === 'pause') {
          if (clickDeep(['button.playback-play__play', 'button.playback-play__pause', 'button[aria-label*="Play"]', 'button[aria-label*="Pause"]', 'button[aria-label*="Reproducir"]', 'button[aria-label*="Pausar"]'])) return true;
        } else if (cmd === 'next') {
          if (clickDeep(['button.playback-control__next', 'button[aria-label*="Next"]', 'button[aria-label*="Siguiente"]'])) return true;
        } else if (cmd === 'prev') {
          if (clickDeep(['button.playback-control__previous', 'button[aria-label*="Previous"]', 'button[aria-label*="Anterior"]'])) return true;
        }
      }

      const media = Array.from(document.querySelectorAll('audio, video'));
      if (media.length) {
        for (const m of media) {
          if (cmd === 'toggle') { if (m.paused) m.play().catch(() => {}); else m.pause(); }
          else if (cmd === 'play') m.play().catch(() => {});
          else if (cmd === 'pause') m.pause();
          else if (cmd === 'volume' && typeof val === 'number') m.volume = Math.max(0, Math.min(1, val / 100));
        }
        return true;
      }
    } catch (_) {}
    return false;
  };

  window.addEventListener('keydown', (e) => {
    if (window.__ps5BgPaused) return;
    if (e.key === 'F1' && !e.ctrlKey && !e.metaKey && !e.altKey) {
      e.preventDefault();
      if (!e.repeat) sendAct('quick');
    } else if (e.key === 'Escape' && !e.ctrlKey && !e.metaKey && !e.altKey) {
      const ae = document.activeElement;
      const inInput = ae && (ae.tagName === 'INPUT' || ae.tagName === 'TEXTAREA' || ae.isContentEditable);
      if (!inInput && !e.repeat) {
        e.preventDefault();
        sendAct('menu');
      }
    }
  }, true);

  let lastMetaSig = '0||';
  setInterval(() => {
    try {
      const host = (location.hostname || '').toLowerCase();
      if (host !== 'music.apple.com' && host !== 'open.spotify.com') return;
      let playing = false;
      let title = '';
      let artist = '';
      const mk = getMusicKit();
      if (mk) {
        playing = !!mk.isPlaying;
        const attr = mk.nowPlayingItem && mk.nowPlayingItem.attributes;
        if (attr) {
          title = attr.name || '';
          artist = attr.artistName || '';
        }
      }
      if (!title && navigator.mediaSession && navigator.mediaSession.metadata) {
        title = navigator.mediaSession.metadata.title || '';
        artist = navigator.mediaSession.metadata.artist || '';
      }
      if (!playing && navigator.mediaSession && navigator.mediaSession.playbackState === 'playing') {
        playing = true;
      }
      if (!title && location.hostname.includes('spotify.com')) {
        const tEl = document.querySelector('[data-testid="context-item-link"]');
        const aEl = document.querySelector('[data-testid="context-item-info-subtitles"]');
        if (tEl) title = (tEl.textContent || '').trim();
        if (aEl) artist = (aEl.textContent || '').trim();
        const pp = document.querySelector('button[data-testid="control-button-playpause"]');
        if (pp) {
          const al = (pp.getAttribute('aria-label') || '').toLowerCase();
          if (al.includes('pause') || al.includes('pausa')) playing = true;
        }
      }
      if (!playing) {
        const media = document.querySelectorAll('audio, video');
        for (const m of media) {
          if (!m.paused && !m.ended && m.readyState >= 2) { playing = true; break; }
        }
      }
      const sig = `${playing ? 1 : 0}|${title.slice(0, 80)}|${artist.slice(0, 80)}`;
      if (sig !== lastMetaSig) {
        lastMetaSig = sig;
        const q = `p=${playing ? 1 : 0}&t=${encodeURIComponent(title.slice(0, 120))}&a=${encodeURIComponent(artist.slice(0, 120))}`;
        window.location.href = 'https://ps5.local/music-meta?' + q;
      }
    } catch (_) {}
  }, 1500);

  function pressed(pad, idx) {
    const b = pad.buttons && pad.buttons[idx];
    return !!(b && (b.pressed || b.value > 0.6));
  }

  // Handle right-stick / D-pad scroll and controller shortcuts when this child webview owns focus.
  // Cursor movement is handled natively via Win32 SendInput from Rust/music.js (zero lag, real cursor).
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

      const rx = p.axes[2] || 0;
      const ry = p.axes[3] || 0;
      const rMag = Math.hypot(rx, ry);
      if (rMag > 0.16) {
        const rNorm = Math.min(1, (rMag - 0.16) / 0.84);
        const rStep = 1400 * Math.pow(rNorm, 1.4) * dt;
        scrollSmart((rx / rMag) * rStep, (ry / rMag) * rStep);
      }

      if (pressed(p, 12)) scrollSmart(0, -900 * dt);
      if (pressed(p, 13)) scrollSmart(0, 900 * dt);

      const prev = prevBtns[p.index] || {};
      const edge = (idx) => {
        const cur = pressed(p, idx);
        const hit = cur && !prev[idx];
        prev[idx] = cur;
        return hit;
      };

      if (edge(0)) sendAct('click');       // Cross (X) -> Native OS click at real cursor
      if (edge(1)) sendAct('back');        // Circle (O) -> Back (or Music menu if on root)
      if (edge(2)) sendAct('toggle');      // Square -> Play/Pause
      if (edge(3)) sendAct('search');      // Triangle -> Search OSK
      if (edge(4)) sendAct('prev');        // L1 -> Previous track
      if (edge(5)) sendAct('next');        // R1 -> Next track
      if (edge(10)) sendAct('focusbar');   // L3 -> Toggle top bar D-pad focus
      if (edge(8) || edge(9) || edge(17)) sendAct('menu'); // Options/Create/Touchpad -> Music menu

      prevBtns[p.index] = prev;
    }
    requestAnimationFrame(tick);
  }
  requestAnimationFrame(tick);
})();
"##;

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

fn focus_main_page(app: &AppHandle) {
    if let Some(w) = app.get_window("main") {
        let _ = w.set_focus();
    }
    if let Some(mw) = app.get_webview("main") {
        let _ = mw.set_focus();
        crate::webview2::focus_webview(&mw);
    }
}

fn center_cursor_in_main(app: &AppHandle) {
    if let Some(w) = app.get_window("main") {
        if let (Ok(wp), Ok(ws)) = (w.outer_position(), w.outer_size()) {
            let cx = wp.x + (ws.width as i32) / 2;
            let cy = wp.y + (ws.height as i32) / 2;
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::SetCursorPos(cx, cy);
            }
        }
    }
}

pub fn focus_bar(app: &AppHandle, on_bar: bool) -> Result<(), String> {
    let app_c = app.clone();
    let _ = app.run_on_main_thread(move || {
        if on_bar {
            if let Some(wv) = app_c.get_webview(WEBVIEW_LABEL) {
                let _ = wv.eval("window.__ps5BgPaused = true;");
            }
            focus_main_page(&app_c);
        } else if let Some(wv) = app_c.get_webview(WEBVIEW_LABEL) {
            if !MINIMIZED.load(Ordering::SeqCst) && VISIBLE.load(Ordering::SeqCst) {
                let _ = wv.eval("window.__ps5BgPaused = false;");
                let _ = wv.set_focus();
            }
        }
    });
    Ok(())
}

pub async fn open(app: &AppHandle, service: &str, url: Option<&str>, top_offset: f64) -> Result<(), String> {
    let svc = normalize_service(service);
    let target = url.filter(|u| !u.trim().is_empty()).unwrap_or_else(|| default_url(svc)).to_string();
    let parsed: tauri::Url = target.parse().map_err(|e| format!("Invalid URL: {e}"))?;

    TOP_OFFSET_BITS.store(top_offset.to_bits(), Ordering::Relaxed);
    *SERVICE.lock().unwrap() = svc.to_string();
    *CURRENT_URL.lock().unwrap() = target.clone();
    *TRACK_TITLE.lock().unwrap() = String::new();
    *TRACK_ARTIST.lock().unwrap() = String::new();
    PLAYING.store(false, Ordering::SeqCst);
    ACTIVE.store(true, Ordering::SeqCst);
    MINIMIZED.store(false, Ordering::SeqCst);
    VISIBLE.store(true, Ordering::SeqCst);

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
        let builder = WebviewBuilder::new(WEBVIEW_LABEL, WebviewUrl::External(parsed))
            .initialization_script(MUSIC_HELPER_SCRIPT)
            .on_navigation(move |url| {
                if url.host_str() == Some("ps5.local") {
                    let p = url.path().trim_start_matches('/');
                    if let Some(act) = p.strip_prefix("music-act/") {
                        send_to(&app_act, "main", "music:action", json!(act));
                        return false;
                    }
                    if p == "music-meta" {
                        let mut playing = false;
                        let mut title = String::new();
                        let mut artist = String::new();
                        for (k, v) in url.query_pairs() {
                            match k.as_ref() {
                                "p" => playing = v == "1",
                                "t" => title = v.into_owned(),
                                "a" => artist = v.into_owned(),
                                _ => {}
                            }
                        }
                        PLAYING.store(playing, Ordering::SeqCst);
                        *TRACK_TITLE.lock().unwrap() = title;
                        *TRACK_ARTIST.lock().unwrap() = artist;
                        emit_state(&app_act);
                        return false;
                    }
                    return false;
                }
                true
            })
            .on_page_load(move |wv, payload| {
                if matches!(payload.event(), tauri::webview::PageLoadEvent::Finished) {
                    let u = wv.url().map(|x| x.to_string()).unwrap_or_default();
                    if !u.is_empty() && !u.starts_with("https://ps5.local/") {
                        *CURRENT_URL.lock().unwrap() = u.clone();
                    }
                    emit_state(&app_nav);
                }
            });

        let res = main_win
            .add_child(builder, pos, size)
            .map(|wv| {
                let _ = wv.set_focus();
                center_cursor_in_main(&app_c);
            })
            .map_err(|e| format!("Failed to open music webview: {e}"));
        if res.is_err() {
            ACTIVE.store(false, Ordering::SeqCst);
            VISIBLE.store(false, Ordering::SeqCst);
        }
        emit_state(&app_c);
        let _ = tx.send(res);
    })
    .map_err(|e| format!("Main thread dispatch failed: {e}"))?;

    rx.await.map_err(|_| "Music open cancelled".to_string())?
}

pub fn navigate(app: &AppHandle, target: &str) -> Result<(), String> {
    let Some(wv) = app.get_webview(WEBVIEW_LABEL) else {
        return Err("Music player is not open".into());
    };
    match target {
        "back" => wv.eval("window.__ps5MusicBack ? window.__ps5MusicBack() : history.back()").map_err(|e| e.to_string()),
        "forward" => wv.eval("history.forward()").map_err(|e| e.to_string()),
        "reload" => wv.eval("location.reload()").map_err(|e| e.to_string()),
        other => {
            let parsed: tauri::Url = other.parse().map_err(|e| format!("Invalid URL: {e}"))?;
            wv.navigate(parsed).map_err(|e| e.to_string())
        }
    }
}

pub fn search(app: &AppHandle, query: &str) -> Result<(), String> {
    let q = query.trim();
    if q.is_empty() {
        return Ok(());
    }
    let svc = SERVICE.lock().unwrap().clone();
    let enc = encode_uri_component(q);
    let url = if svc == "spotify" {
        format!("https://open.spotify.com/search/{enc}")
    } else {
        format!("https://music.apple.com/search?term={enc}")
    };
    navigate(app, &url)
}

pub fn eval(app: &AppHandle, js: &str) -> Result<(), String> {
    let Some(wv) = app.get_webview(WEBVIEW_LABEL) else {
        return Ok(());
    };
    wv.eval(js).map_err(|e| e.to_string())
}

pub fn cmd(app: &AppHandle, action: &str, value: Option<f64>) -> Result<bool, String> {
    let Some(wv) = app.get_webview(WEBVIEW_LABEL) else {
        return Ok(false);
    };
    let safe_act: String = action.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    if safe_act.is_empty() {
        return Ok(false);
    }
    let js = match value {
        Some(v) => {
            if safe_act == "volume" {
                VOLUME_PCT.store(v.clamp(0.0, 100.0).round() as u64, Ordering::Relaxed);
            }
            format!("window.__ps5MusicCmd && window.__ps5MusicCmd('{safe_act}', {v});")
        }
        None => format!("window.__ps5MusicCmd && window.__ps5MusicCmd('{safe_act}');"),
    };
    wv.eval(&js).map_err(|e| e.to_string())?;
    if safe_act == "play" {
        PLAYING.store(true, Ordering::SeqCst);
        emit_state(app);
    } else if safe_act == "pause" {
        PLAYING.store(false, Ordering::SeqCst);
        emit_state(app);
    } else if safe_act == "toggle" {
        let next = !PLAYING.load(Ordering::SeqCst);
        PLAYING.store(next, Ordering::SeqCst);
        emit_state(app);
    }
    Ok(true)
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
        let offscreen = MINIMIZED.load(Ordering::SeqCst) || !VISIBLE.load(Ordering::SeqCst);
        place_child_bounds(&wv, pos, size, offscreen);
    }
    Ok(())
}

pub fn set_visible(app: &AppHandle, visible: bool) -> Result<(), String> {
    VISIBLE.store(visible, Ordering::SeqCst);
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
        if visible && !MINIMIZED.load(Ordering::SeqCst) {
            let _ = wv.eval("window.__ps5BgPaused = false;");
            *LAST_BOUNDS.lock().unwrap() = Some((pos.x, pos.y, size.width, size.height));
            place_child_bounds(&wv, pos, size, false);
            let _ = wv.set_focus();
        } else {
            let _ = wv.eval("window.__ps5BgPaused = true;");
            place_child_bounds(&wv, pos, size, true);
            focus_main_page(&app_c);
        }
    });
    Ok(())
}

pub fn minimize(app: &AppHandle) -> Result<(), String> {
    let app_c = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(wv) = app_c.get_webview(WEBVIEW_LABEL) {
            if let Ok(u) = wv.url() {
                let s = u.to_string();
                if !s.is_empty() && !s.starts_with("https://ps5.local/") {
                    *CURRENT_URL.lock().unwrap() = s;
                }
            }
            let _ = wv.eval("window.__ps5BgPaused = true;");
            let top = f64::from_bits(TOP_OFFSET_BITS.load(Ordering::Relaxed));
            let (pos, size) = physical_bounds(&app_c, top);
            place_child_bounds(&wv, pos, size, true);
            ACTIVE.store(true, Ordering::SeqCst);
            MINIMIZED.store(true, Ordering::SeqCst);
            VISIBLE.store(false, Ordering::SeqCst);
        } else {
            ACTIVE.store(false, Ordering::SeqCst);
            MINIMIZED.store(false, Ordering::SeqCst);
            VISIBLE.store(false, Ordering::SeqCst);
        }
        focus_main_page(&app_c);
        emit_state(&app_c);
    });
    Ok(())
}

pub async fn resume(app: &AppHandle, service: Option<&str>, top_offset: Option<f64>) -> Result<bool, String> {
    let top = match top_offset {
        Some(v) => {
            TOP_OFFSET_BITS.store(v.to_bits(), Ordering::Relaxed);
            v
        }
        None => f64::from_bits(TOP_OFFSET_BITS.load(Ordering::Relaxed)),
    };
    let want_svc = service.map(|s| normalize_service(s).to_string());
    let app_c = app.clone();
    let (tx, rx) = tokio::sync::oneshot::channel::<bool>();
    app.run_on_main_thread(move || {
        let Some(wv) = app_c.get_webview(WEBVIEW_LABEL) else {
            ACTIVE.store(false, Ordering::SeqCst);
            MINIMIZED.store(false, Ordering::SeqCst);
            VISIBLE.store(false, Ordering::SeqCst);
            *LAST_BOUNDS.lock().unwrap() = None;
            emit_state(&app_c);
            let _ = tx.send(false);
            return;
        };
        if let Some(ref want) = want_svc {
            let cur = SERVICE.lock().unwrap().clone();
            if cur != *want {
                let _ = tx.send(false);
                return;
            }
        }
        let (pos, size) = physical_bounds(&app_c, top);
        *LAST_BOUNDS.lock().unwrap() = Some((pos.x, pos.y, size.width, size.height));
        let _ = wv.eval("window.__ps5BgPaused = false;");
        place_child_bounds(&wv, pos, size, false);
        let _ = wv.set_focus();
        center_cursor_in_main(&app_c);
        ACTIVE.store(true, Ordering::SeqCst);
        MINIMIZED.store(false, Ordering::SeqCst);
        VISIBLE.store(true, Ordering::SeqCst);
        emit_state(&app_c);
        let _ = tx.send(true);
    })
    .map_err(|e| format!("Main thread dispatch failed: {e}"))?;
    rx.await.map_err(|_| "Music resume cancelled".to_string())
}

pub fn close(app: &AppHandle) -> Result<(), String> {
    ACTIVE.store(false, Ordering::SeqCst);
    MINIMIZED.store(false, Ordering::SeqCst);
    VISIBLE.store(false, Ordering::SeqCst);
    PLAYING.store(false, Ordering::SeqCst);
    *LAST_BOUNDS.lock().unwrap() = None;
    *SERVICE.lock().unwrap() = String::new();
    *CURRENT_URL.lock().unwrap() = String::new();
    *TRACK_TITLE.lock().unwrap() = String::new();
    *TRACK_ARTIST.lock().unwrap() = String::new();
    let app_c = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(wv) = app_c.get_webview(WEBVIEW_LABEL) {
            let _ = wv.close();
        }
        focus_main_page(&app_c);
        emit_state(&app_c);
    });
    Ok(())
}
