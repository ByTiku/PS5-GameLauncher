//! Integrated Persistent PS5-style Steam Chat & Profile View (Tauri child WebView2).
//! Runs in its own child WebView2 ("steam-chat") completely independent of YouTube/Browser
//! and Apple Music/Spotify, uses the native WebView2 Edge User-Agent so Steam Web login +
//! Steam Guard work seamlessly, and adds automatic friend targeting, PS5 OSK message sending,
//! native zero-lag OS cursor support, and smart scrolling.

use crate::util::{send, send_to};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use tauri::webview::WebviewBuilder;
use tauri::{AppHandle, Manager, PhysicalPosition, PhysicalSize, WebviewUrl};

const WEBVIEW_LABEL: &str = "steam-chat";
const STEAM_CHAT_URL: &str = "https://steamcommunity.com/chat/";

static TOP_OFFSET_BITS: AtomicU64 = AtomicU64::new(0);
static LAST_BOUNDS: Mutex<Option<(i32, i32, u32, u32)>> = Mutex::new(None);
static ACTIVE: AtomicBool = AtomicBool::new(false);
static MINIMIZED: AtomicBool = AtomicBool::new(false);
static VISIBLE: AtomicBool = AtomicBool::new(false);
static MODE: Mutex<String> = Mutex::new(String::new());
static CURRENT_URL: Mutex<String> = Mutex::new(String::new());
static TARGET_ID: Mutex<String> = Mutex::new(String::new());
static TARGET_NAME: Mutex<String> = Mutex::new(String::new());

#[allow(dead_code)]
pub fn is_active(app: &AppHandle) -> bool {
    ACTIVE.load(Ordering::SeqCst) && VISIBLE.load(Ordering::SeqCst) && app.get_webview(WEBVIEW_LABEL).is_some()
}

pub fn state_snapshot() -> Value {
    let active = ACTIVE.load(Ordering::SeqCst);
    let minimized = MINIMIZED.load(Ordering::SeqCst);
    let visible = VISIBLE.load(Ordering::SeqCst);
    let mode = if active { MODE.lock().unwrap().clone() } else { String::new() };
    let url = if active { CURRENT_URL.lock().unwrap().clone() } else { String::new() };
    let target_id = if active { TARGET_ID.lock().unwrap().clone() } else { String::new() };
    let target_name = if active { TARGET_NAME.lock().unwrap().clone() } else { String::new() };
    json!({
        "active": active,
        "minimized": active && minimized,
        "visible": active && visible,
        "mode": mode,
        "url": url,
        "targetId": target_id,
        "targetName": target_name,
    })
}

fn emit_state(app: &AppHandle) {
    send(app, "steamchat:state", state_snapshot());
}

fn account_id_from_steam64(sid: &str) -> String {
    const BASE: u64 = 76_561_197_960_265_728;
    sid.parse::<u64>()
        .ok()
        .filter(|&v| v > BASE)
        .map(|v| (v - BASE).to_string())
        .unwrap_or_default()
}

const STEAMCHAT_HELPER_SCRIPT: &str = r##"
(function() {
  // Never run inside embedded iframes so login/auth frames stay untouched.
  if (window.top !== window.self) return;
  if (window.__ps5SteamChatHelper) return;
  window.__ps5SteamChatHelper = true;

  if (navigator.getGamepads) {
    const _origGetGamepads = navigator.getGamepads.bind(navigator);
    try {
      Object.defineProperty(navigator, 'getGamepads', {
        configurable: true,
        value: () => (window.__ps5BgPaused ? [null, null, null, null] : _origGetGamepads()),
      });
    } catch (_) {}
  }

  const isChatPage = () =>
    (location.hostname || '').toLowerCase() === 'steamcommunity.com' &&
    (location.pathname || '').toLowerCase().startsWith('/chat');

  // Subtle PS5 dark glass polish ONLY on steamcommunity.com/chat (never touch login pages)
  const style = document.createElement('style');
  style.textContent = `
    ::-webkit-scrollbar { width: 8px; height: 8px; }
    ::-webkit-scrollbar-track { background: rgba(10, 14, 24, 0.85); }
    ::-webkit-scrollbar-thumb { background: rgba(255, 255, 255, 0.24); border-radius: 4px; }
    body.ps5-chat-skin {
      background: #0b0f19 !important;
    }
    body.ps5-chat-skin .chatWindow,
    body.ps5-chat-skin .chatHistoryScroll,
    body.ps5-chat-skin .MultiUserChat,
    body.ps5-chat-skin .friendsListContainer {
      background-color: #0e1320 !important;
    }
    body.ps5-chat-skin .chatEntry {
      background-color: #131a2b !important;
      border-top: 1px solid rgba(255, 255, 255, 0.08) !important;
    }
  `;
  const syncSkin = () => {
    try {
      const root = document.head || document.documentElement;
      if (root && !style.isConnected) root.appendChild(style);
      if (document.body) document.body.classList.toggle('ps5-chat-skin', isChatPage());
    } catch (_) {}
  };
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', syncSkin);
  else syncSkin();
  setInterval(syncSkin, 1500);

  let mx = Math.round((window.innerWidth || 1280) / 2);
  let my = Math.round((window.innerHeight || 720) / 2);
  let prevBtns = {};

  window.addEventListener('mousemove', (e) => {
    mx = e.clientX;
    my = e.clientY;
  }, { passive: true });

  function scrollSmart(dx, dy) {
    let el = document.elementFromPoint(mx, my);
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
      el = el.parentElement;
    }
    const fallbacks = [
      '.chatHistoryScroll',
      '[class*="chatHistory"]',
      '.friendListContainer',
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

  window.__ps5ChatScroll = function(dx, dy) {
    scrollSmart(dx, dy);
  };

  function sendAct(name) {
    try { window.location.href = 'https://ps5.local/chat-act/' + name; } catch (_) {}
  }

  window.__ps5ChatBack = function() {
    if (isChatPage() || history.length <= 1) {
      sendAct('menu');
      return;
    }
    const before = location.href;
    history.back();
    setTimeout(() => {
      if (location.href === before) sendAct('menu');
    }, 180);
  };

  // Trigger a clean double-click / click on a Steam friend row to open their DM conversation
  function triggerFriendRow(el) {
    if (!el) return false;
    try {
      const row = el.closest('.friend, [class*="friendRow"], [class*="Friend"], [data-miniprofile], [role="button"], button, a') || el;
      row.scrollIntoView({ block: 'center', behavior: 'instant' });
      const r = row.getBoundingClientRect();
      const x = r.left + Math.min(r.width * 0.5, 80);
      const y = r.top + r.height * 0.5;
      const opts = { bubbles: true, cancelable: true, view: window, clientX: x, clientY: y, button: 0 };
      row.dispatchEvent(new MouseEvent('mousedown', opts));
      row.dispatchEvent(new MouseEvent('mouseup', opts));
      row.dispatchEvent(new MouseEvent('click', opts));
      row.dispatchEvent(new MouseEvent('dblclick', { ...opts, detail: 2 }));
      return true;
    } catch (_) {
      return false;
    }
  }

  function findFriendRow(steamId64, accountId, name) {
    if (accountId) {
      const byMini = document.querySelector(`[data-miniprofile="${accountId}"]`);
      if (byMini) return byMini;
    }
    if (steamId64) {
      const bySid = document.querySelector(`[data-steamid="${steamId64}"], a[href*="/profiles/${steamId64}"]`);
      if (bySid) return bySid;
    }
    const target = (name || '').trim().toLowerCase();
    if (!target) return null;
    const selectors = [
      '.friend .playerName',
      '.friend [class*="playerName"]',
      '[class*="friendlist"] [class*="playerName"]',
      '[class*="Friend"] [class*="Name"]',
      '[class*="personaname"]',
      '.friendStatusHover',
    ];
    let fallbackPartial = null;
    for (const sel of selectors) {
      const nodes = document.querySelectorAll(sel);
      for (const n of nodes) {
        const txt = (n.textContent || '').trim().toLowerCase();
        if (!txt) continue;
        if (txt === target) return n;
        if (!fallbackPartial && (txt.includes(target) || target.includes(txt))) fallbackPartial = n;
      }
    }
    return fallbackPartial;
  }

  let selectTimer = 0;
  window.__ps5ChatSelectFriend = function(steamId64, accountId, name) {
    clearInterval(selectTimer);
    if (!steamId64 && !accountId && !name) return;
    let tries = 0;
    const attempt = () => {
      tries++;
      if (!isChatPage()) {
        if (tries > 50) clearInterval(selectTimer);
        return;
      }
      // If Steam's internal WebChat store is exposed, prefer its direct API first
      try {
        const store = window.g_FriendsUIApp && window.g_FriendsUIApp.FriendStore;
        const chatStore = window.g_FriendsUIApp && window.g_FriendsUIApp.ChatStore;
        if (accountId && store && chatStore) {
          const aid = Number(accountId);
          const fr = (store.GetFriend && store.GetFriend(aid)) || null;
          if (fr && chatStore.GetFriendChat && typeof chatStore.GetFriendChat === 'function') {
            const chat = chatStore.GetFriendChat(aid);
            if (chat && typeof chat.Show === 'function') {
              chat.Show();
              clearInterval(selectTimer);
              return;
            }
          }
        }
      } catch (_) {}

      const hit = findFriendRow(steamId64, accountId, name);
      if (hit && triggerFriendRow(hit)) {
        clearInterval(selectTimer);
        return;
      }
      if (tries >= 36) clearInterval(selectTimer);
    };
    attempt();
    selectTimer = setInterval(attempt, 350);
  };

  // Send a message composed on the launcher's PS5 On-Screen Keyboard directly into Steam Web Chat
  let lastSendAt = 0;
  let lastSendMsg = '';
  window.__ps5ChatSendText = function(text) {
    const msg = String(text || '').trim();
    if (!msg) return false;
    const now = Date.now();
    if (now - lastSendAt < 350 && lastSendMsg === msg) return false;
    lastSendAt = now;
    lastSendMsg = msg;
    try {
      const inputs = Array.from(document.querySelectorAll('textarea, [contenteditable="true"]')).filter((el) => {
        const r = el.getBoundingClientRect();
        return r && r.width > 40 && r.height > 14 && getComputedStyle(el).visibility !== 'hidden';
      });
      const input =
        inputs.find((el) => /chat|message|entry|input/i.test(`${el.className || ''} ${el.placeholder || ''} ${el.getAttribute('aria-label') || ''}`)) ||
        inputs[inputs.length - 1];
      if (!input) return false;
      input.focus();

      if (input.tagName === 'TEXTAREA' || input.tagName === 'INPUT') {
        const proto = input.tagName === 'TEXTAREA' ? window.HTMLTextAreaElement.prototype : window.HTMLInputElement.prototype;
        const setter = Object.getOwnPropertyDescriptor(proto, 'value')?.set;
        if (setter) setter.call(input, msg);
        else input.value = msg;
        input.dispatchEvent(new Event('input', { bubbles: true }));
      } else {
        input.textContent = msg;
        input.dispatchEvent(new InputEvent('input', { bubbles: true, data: msg, inputType: 'insertText' }));
      }

      setTimeout(() => {
        try {
          // Dispatch a single Enter keydown on the textarea (exact equivalent of pressing Enter in Steam Chat).
          // Avoids button.click() firing both button onClick and form onSubmit in Steam's React form.
          input.dispatchEvent(
            new KeyboardEvent('keydown', {
              bubbles: true,
              cancelable: true,
              key: 'Enter',
              code: 'Enter',
              keyCode: 13,
              which: 13,
            })
          );
          // Only if Enter did not clear the input after React flushed, trigger form submit once.
          setTimeout(() => {
            try {
              const still = (input.value || input.textContent || '').trim();
              if (still === msg) {
                const form = input.closest('form');
                if (form) form.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
              }
            } catch (_) {}
          }, 180);
        } catch (_) {}
      }, 70);
      return true;
    } catch (_) {
      return false;
    }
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

  function pressed(pad, idx) {
    const b = pad.buttons && pad.buttons[idx];
    return !!(b && (b.pressed || b.value > 0.6));
  }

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

      if (edge(0)) sendAct('click');      // Cross (X) -> Native OS click at real cursor
      if (edge(1)) sendAct('back');       // Circle (O) -> Back / Chat menu
      if (edge(3)) sendAct('compose');    // Triangle -> Open PS5 OSK to write message
      if (edge(4)) sendAct('friends');    // L1 -> Switch Steam friend
      if (edge(10)) sendAct('focusbar');  // L3 -> Toggle top bar D-pad focus
      if (edge(8) || edge(9) || edge(17)) sendAct('menu'); // Options/Create/Touchpad -> Menu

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

pub fn select_friend(app: &AppHandle, steam_id: &str, name: &str) -> Result<bool, String> {
    *TARGET_ID.lock().unwrap() = steam_id.to_string();
    *TARGET_NAME.lock().unwrap() = name.to_string();
    let Some(wv) = app.get_webview(WEBVIEW_LABEL) else {
        return Ok(false);
    };
    let acc_id = account_id_from_steam64(steam_id);
    let js = format!(
        "window.__ps5ChatSelectFriend && window.__ps5ChatSelectFriend({}, {}, {});",
        serde_json::to_string(steam_id).unwrap_or_else(|_| "\"\"".into()),
        serde_json::to_string(&acc_id).unwrap_or_else(|_| "\"\"".into()),
        serde_json::to_string(name).unwrap_or_else(|_| "\"\"".into()),
    );
    wv.eval(&js).map_err(|e| e.to_string())?;
    emit_state(app);
    Ok(true)
}

pub fn send_message(app: &AppHandle, text: &str) -> Result<bool, String> {
    let Some(wv) = app.get_webview(WEBVIEW_LABEL) else {
        return Ok(false);
    };
    let js = format!(
        "window.__ps5ChatSendText && window.__ps5ChatSendText({});",
        serde_json::to_string(text).unwrap_or_else(|_| "\"\"".into()),
    );
    wv.eval(&js).map_err(|e| e.to_string())?;
    Ok(true)
}

pub async fn open(
    app: &AppHandle,
    mode: &str,
    url: Option<&str>,
    friend_id: Option<&str>,
    friend_name: Option<&str>,
    top_offset: f64,
) -> Result<(), String> {
    let clean_mode = if mode == "profile" { "profile" } else { "chat" };
    let fid = friend_id.unwrap_or("").trim().to_string();
    let fname = friend_name.unwrap_or("").trim().to_string();
    let target = url
        .filter(|u| !u.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            if clean_mode == "profile" && fid.len() == 17 && fid.chars().all(|c| c.is_ascii_digit()) {
                format!("https://steamcommunity.com/profiles/{fid}/")
            } else {
                STEAM_CHAT_URL.to_string()
            }
        });
    let parsed: tauri::Url = target.parse().map_err(|e| format!("Invalid URL: {e}"))?;

    TOP_OFFSET_BITS.store(top_offset.to_bits(), Ordering::Relaxed);
    *MODE.lock().unwrap() = clean_mode.to_string();
    *CURRENT_URL.lock().unwrap() = target.clone();
    *TARGET_ID.lock().unwrap() = fid.clone();
    *TARGET_NAME.lock().unwrap() = fname.clone();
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
            .initialization_script(STEAMCHAT_HELPER_SCRIPT)
            .on_navigation(move |url| {
                if url.host_str() == Some("ps5.local") {
                    let p = url.path().trim_start_matches('/');
                    if let Some(act) = p.strip_prefix("chat-act/") {
                        send_to(&app_act, "main", "steamchat:action", json!(act));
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
                    if u.to_ascii_lowercase().starts_with("https://steamcommunity.com/chat") {
                        let tid = TARGET_ID.lock().unwrap().clone();
                        let tname = TARGET_NAME.lock().unwrap().clone();
                        if !tid.is_empty() || !tname.is_empty() {
                            let acc = account_id_from_steam64(&tid);
                            let js = format!(
                                "window.__ps5ChatSelectFriend && window.__ps5ChatSelectFriend({}, {}, {});",
                                serde_json::to_string(&tid).unwrap_or_else(|_| "\"\"".into()),
                                serde_json::to_string(&acc).unwrap_or_else(|_| "\"\"".into()),
                                serde_json::to_string(&tname).unwrap_or_else(|_| "\"\"".into()),
                            );
                            let _ = wv.eval(&js);
                        }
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
            .map_err(|e| format!("Failed to open steam chat webview: {e}"));
        if res.is_err() {
            ACTIVE.store(false, Ordering::SeqCst);
            VISIBLE.store(false, Ordering::SeqCst);
        }
        emit_state(&app_c);
        let _ = tx.send(res);
    })
    .map_err(|e| format!("Main thread dispatch failed: {e}"))?;

    rx.await.map_err(|_| "Steam chat open cancelled".to_string())?
}

pub fn navigate(app: &AppHandle, target: &str) -> Result<(), String> {
    let Some(wv) = app.get_webview(WEBVIEW_LABEL) else {
        return Err("Steam chat is not open".into());
    };
    match target {
        "back" => wv.eval("window.__ps5ChatBack ? window.__ps5ChatBack() : history.back()").map_err(|e| e.to_string()),
        "forward" => wv.eval("history.forward()").map_err(|e| e.to_string()),
        "reload" => wv.eval("location.reload()").map_err(|e| e.to_string()),
        other => {
            let parsed: tauri::Url = other.parse().map_err(|e| format!("Invalid URL: {e}"))?;
            let is_prof = other.contains("/profiles/");
            *MODE.lock().unwrap() = if is_prof { "profile".into() } else { "chat".into() };
            wv.navigate(parsed).map_err(|e| e.to_string())?;
            emit_state(app);
            Ok(())
        }
    }
}

pub fn eval(app: &AppHandle, js: &str) -> Result<(), String> {
    let Some(wv) = app.get_webview(WEBVIEW_LABEL) else {
        return Ok(());
    };
    wv.eval(js).map_err(|e| e.to_string())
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

pub async fn resume(
    app: &AppHandle,
    mode: Option<&str>,
    friend_id: Option<&str>,
    friend_name: Option<&str>,
    top_offset: Option<f64>,
) -> Result<bool, String> {
    let top = match top_offset {
        Some(v) => {
            TOP_OFFSET_BITS.store(v.to_bits(), Ordering::Relaxed);
            v
        }
        None => f64::from_bits(TOP_OFFSET_BITS.load(Ordering::Relaxed)),
    };
    let want_mode = mode.map(str::to_string);
    let fid = friend_id.unwrap_or("").trim().to_string();
    let fname = friend_name.unwrap_or("").trim().to_string();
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
        let cur_url = wv.url().map(|x| x.to_string()).unwrap_or_default();
        let target_is_profile = want_mode.as_deref() == Some("profile") && fid.len() == 17 && fid.chars().all(|c| c.is_ascii_digit());
        if target_is_profile {
            let prof_url = format!("https://steamcommunity.com/profiles/{fid}/");
            if let Ok(parsed) = prof_url.parse::<tauri::Url>() {
                let _ = wv.navigate(parsed);
                *MODE.lock().unwrap() = "profile".into();
                *CURRENT_URL.lock().unwrap() = prof_url;
            }
        } else if want_mode.as_deref() == Some("chat") && !cur_url.to_ascii_lowercase().starts_with("https://steamcommunity.com/chat") {
            if let Ok(parsed) = STEAM_CHAT_URL.parse::<tauri::Url>() {
                let _ = wv.navigate(parsed);
                *MODE.lock().unwrap() = "chat".into();
                *CURRENT_URL.lock().unwrap() = STEAM_CHAT_URL.into();
            }
        }
        if !fid.is_empty() || !fname.is_empty() {
            *TARGET_ID.lock().unwrap() = fid.clone();
            *TARGET_NAME.lock().unwrap() = fname.clone();
            if !target_is_profile {
                let acc = account_id_from_steam64(&fid);
                let js = format!(
                    "window.__ps5ChatSelectFriend && window.__ps5ChatSelectFriend({}, {}, {});",
                    serde_json::to_string(&fid).unwrap_or_else(|_| "\"\"".into()),
                    serde_json::to_string(&acc).unwrap_or_else(|_| "\"\"".into()),
                    serde_json::to_string(&fname).unwrap_or_else(|_| "\"\"".into()),
                );
                let _ = wv.eval(&js);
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
    rx.await.map_err(|_| "Steam chat resume cancelled".to_string())
}

pub fn close(app: &AppHandle) -> Result<(), String> {
    ACTIVE.store(false, Ordering::SeqCst);
    MINIMIZED.store(false, Ordering::SeqCst);
    VISIBLE.store(false, Ordering::SeqCst);
    *LAST_BOUNDS.lock().unwrap() = None;
    *MODE.lock().unwrap() = String::new();
    *CURRENT_URL.lock().unwrap() = String::new();
    *TARGET_ID.lock().unwrap() = String::new();
    *TARGET_NAME.lock().unwrap() = String::new();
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
