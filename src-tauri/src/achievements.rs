//! Steam achievements for a game, shown the PS5's trophy way (port of
//! main/achievements.js): the hub's trophy chip and card, the list
//! (renderer/js/ui/achievements.js), and a trophy pop-up when one unlocks.
//! Nothing here touches the game.
//!
//! Read first from the Steam client's own files on this PC, which need no key
//! and no network: appcache\stats\UserGameStatsSchema_<app>.bin (the list)
//! and UserGameStats_<account>_<app>.bin (which are unlocked, as the bits of
//! a stat, and when), both Steam's binary KeyValues. Without a copy on this
//! PC, the Web API fills in with the Steam Friends key (GetSchemaForGame,
//! GetPlayerAchievements). Rarity comes from
//! GetGlobalAchievementPercentagesForApp, which needs no key. While a Steam
//! game runs its stats file is watched (and, with a key, the Web API asked
//! every minute); each newly unlocked one pops up as a trophy notification.

use crate::util::{now_ms, send, truthy};
use crate::{launcher, library, scanner, steamfriends};
use serde_json::{json, Map, Value};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tauri::AppHandle;

const API: &str = "https://api.steampowered.com";
const CDN: &str = "https://cdn.akamai.steamstatic.com/steamcommunity/public/images/apps";
const FRESH: i64 = 60 * 1000;
const RARITY_FRESH: i64 = 6 * 60 * 60 * 1000;
const RARITY_DISK_FRESH: i64 = 24 * 60 * 60 * 1000;
const SUMMARY_VERSION: u64 = 2;
const FILE_POLL: u64 = 2000;
const WEB_POLL: i64 = 60 * 1000;

struct Watch {
    stop: Arc<AtomicBool>,
}

#[derive(Default)]
pub struct Achievements {
    cache: Mutex<HashMap<String, Value>>,
    rarities: Mutex<HashMap<String, (i64, HashMap<String, f64>)>>,
    rarities_loaded: Mutex<bool>,
    watches: Mutex<HashMap<String, Watch>>,
    lang: Mutex<String>,
}

fn st(app: &AppHandle) -> &Achievements {
    &launcher(app).inner().achievements
}

fn steam_lang(code: &str) -> &'static str {
    match code {
        "de" => "german",
        "fr" => "french",
        "es" => "spanish",
        "pt" => "brazilian",
        "ru" => "russian",
        "vi" => "vietnamese",
        "zh" => "schinese",
        _ => "english",
    }
}

fn cur_lang(app: &AppHandle) -> String {
    let l = st(app).lang.lock().unwrap().clone();
    if l.is_empty() {
        "english".into()
    } else {
        l
    }
}

/* Steam's binary KeyValues ------------------------------------------- */

struct Kv<'a> {
    b: &'a [u8],
    o: usize,
}

impl Kv<'_> {
    fn cstr(&mut self) -> Option<String> {
        let rest = self.b.get(self.o..)?;
        let e = rest.iter().position(|&c| c == 0)?;
        let s = String::from_utf8_lossy(&rest[..e]).into_owned();
        self.o += e + 1;
        Some(s)
    }
    fn bytes<const N: usize>(&mut self) -> Option<[u8; N]> {
        let v: [u8; N] = self.b.get(self.o..self.o + N)?.try_into().ok()?;
        self.o += N;
        Some(v)
    }
    fn map(&mut self, depth: u32) -> Option<Value> {
        let mut out = Map::new();
        while self.o < self.b.len() {
            let t = self.b[self.o];
            self.o += 1;
            if t == 8 || t == 11 {
                return Some(Value::Object(out));
            }
            let k = self.cstr()?;
            let v = match t {
                0 => {
                    if depth < 32 {
                        self.map(depth + 1)?
                    } else {
                        json!({})
                    }
                }
                1 => Value::String(self.cstr()?),
                2 | 4 | 6 => json!(i32::from_le_bytes(self.bytes::<4>()?)),
                3 => json!(f32::from_le_bytes(self.bytes::<4>()?) as f64),
                7 | 10 => json!(u64::from_le_bytes(self.bytes::<8>()?)),
                5 => {
                    let mut units = Vec::new();
                    loop {
                        let u = u16::from_le_bytes(self.bytes::<2>()?);
                        if u == 0 {
                            break;
                        }
                        units.push(u);
                    }
                    Value::String(String::from_utf16_lossy(&units))
                }
                _ => return None,
            };
            out.insert(k, v);
        }
        Some(Value::Object(out))
    }
}

pub fn read_kv(b: &[u8]) -> Option<Value> {
    Kv { b, o: 0 }.map(0)
}

/// A text in the language wanted (Steam keeps one per language, plus a token).
fn pick(v: &Value, lang: &str) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Object(m) => {
            for k in [lang, "english"] {
                if let Some(s) = m.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    return s.to_string();
                }
            }
            m.iter().find(|(k, _)| k.as_str() != "token").and_then(|(_, v)| v.as_str()).unwrap_or_default().to_string()
        }
        other => other.to_string(),
    }
}

fn num(v: &Value) -> i64 {
    v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)).or_else(|| v.as_str().and_then(|s| s.parse().ok())).unwrap_or(0)
}

/// Numeric keys in numeric order (Steam's own order).
fn sorted(m: &Map<String, Value>) -> Vec<(&String, &Value)> {
    let mut v: Vec<_> = m.iter().collect();
    v.sort_by_key(|(k, _)| k.parse::<u64>().unwrap_or(u64::MAX));
    v
}

/* Sources -------------------------------------------------------------- */

async fn paths(app: &AppHandle) -> Result<(PathBuf, Option<String>), String> {
    let sp = scanner::find_steam_path_cached().await.ok_or_else(|| "Steam was not found on this PC.".to_string())?;
    let app_c = app.clone();
    let sp2 = sp.clone();
    let active = tauri::async_runtime::spawn_blocking(move || crate::steamowned::active_profile_account_id(&app_c, &sp2))
        .await
        .unwrap_or(None);
    Ok((PathBuf::from(sp).join("appcache").join("stats"), active))
}

/// Clear cached Steam achievements and summary when switching profiles.
pub fn clear_account_cache(app: &AppHandle) {
    st(app).cache.lock().unwrap().clear();
    let summary_file = launcher(app).dirs.data.join("trophies-summary.json");
    let _ = std::fs::remove_file(summary_file);
    send(app, "achievements:changed", json!({ "reset": true }));
}

/// From the Steam client's files: (the list, whether this PC has the account's unlocks).
async fn local(app: &AppHandle, app_id: &str, lang: &str) -> Result<Option<(Vec<Value>, bool)>, String> {
    let (dir, account) = paths(app).await?;
    let Ok(schema_bytes) = tokio::fs::read(dir.join(format!("UserGameStatsSchema_{app_id}.bin"))).await else { return Ok(None) };
    let schema = read_kv(&schema_bytes).ok_or("Steam’s achievement list couldn’t be read.")?;
    let root = schema.get(app_id).cloned().or_else(|| schema.as_object().and_then(|m| m.values().find(|v| v.is_object()).cloned())).unwrap_or(json!({}));
    let mut user: Option<Value> = None;
    if let Some(acc) = &account {
        if let Ok(b) = tokio::fs::read(dir.join(format!("UserGameStats_{acc}_{app_id}.bin"))).await {
            user = read_kv(&b).and_then(|v| v.get("cache").cloned());
        }
    }
    let mut list = Vec::new();
    if let Some(stats) = root.get("stats").and_then(Value::as_object) {
        for (stat_id, stat) in sorted(stats) {
            let Some(bits) = stat.get("bits").and_then(Value::as_object) else { continue };
            let mine = user.as_ref().and_then(|u| u.get(stat_id)).cloned().unwrap_or(json!({}));
            let data = num(&mine["data"]) as u32;
            let times = mine["AchievementTimes"].clone();
            for (bit, a) in sorted(bits) {
                let Some(name) = a.get("name").and_then(Value::as_str) else { continue };
                let d = a.get("display").cloned().unwrap_or(json!({}));
                let b: u32 = bit.parse().unwrap_or(99);
                let achieved = b < 32 && (data >> b) & 1 == 1;
                let time = if achieved { num(&times[bit.as_str()]) * 1000 } else { 0 };
                let icon = d["icon"].as_str().filter(|s| !s.is_empty()).map(|s| format!("{CDN}/{app_id}/{s}"));
                let gray = d["icon_gray"].as_str().filter(|s| !s.is_empty()).map(|s| format!("{CDN}/{app_id}/{s}"));
                let title = pick(&d["name"], lang);
                list.push(json!({
                    "id": name,
                    "name": if title.is_empty() { name.to_string() } else { title },
                    "desc": pick(&d["desc"], lang),
                    "hidden": num(&d["hidden"]) == 1,
                    "icon": icon,
                    "iconGray": gray,
                    "achieved": achieved,
                    "time": time,
                }));
            }
        }
    }
    Ok(Some((list, user.is_some())))
}

struct WebError {
    msg: String,
    none: bool,
}

async fn api(method: &str, params: &[(&str, String)]) -> Result<Value, WebError> {
    let err = |msg: &str| WebError { msg: msg.into(), none: false };
    let res = crate::metadata::client()
        .get(format!("{API}/{method}/"))
        .query(params)
        .timeout(Duration::from_secs(12))
        .send()
        .await
        .map_err(|_| err("Steam can’t be reached. Check the internet connection."))?;
    match res.status().as_u16() {
        401 | 403 => return Err(err("Steam didn’t share your achievements. In Steam › Profile › Edit Profile › Privacy Settings, set Game Details to Public.")),
        429 => return Err(err("Steam asked to slow down. Try again in a minute.")),
        400 => return Err(WebError { msg: "This game has no achievements on Steam.".into(), none: true }),
        s if !(200..300).contains(&s) => return Err(err(&format!("Steam answered {s}. Try again in a moment."))),
        _ => {}
    }
    res.json::<Value>().await.map_err(|e| err(&e.to_string()))
}

/// Which are unlocked, from the Web API (None without a key).
async fn web_unlocked(app: &AppHandle, app_id: &str) -> Result<Option<HashMap<String, (bool, i64)>>, WebError> {
    let Some(key) = steamfriends::api_key(app) else { return Ok(None) };
    let me = steamfriends::my_steam_id(app).await.map_err(|msg| WebError { msg, none: false })?;
    let j = api("ISteamUserStats/GetPlayerAchievements/v1", &[("key", key), ("steamid", me), ("appid", app_id.to_string())]).await?;
    let ps = &j["playerstats"];
    if !ps.is_object() || ps["success"] == json!(false) {
        return Err(WebError { msg: "Steam didn’t share your achievements. In Steam › Profile › Edit Profile › Privacy Settings, set Game Details to Public.".into(), none: false });
    }
    let mut out = HashMap::new();
    for a in ps["achievements"].as_array().cloned().unwrap_or_default() {
        let id = a["apiname"].as_str().unwrap_or_default().to_string();
        out.insert(id, (num(&a["achieved"]) == 1, num(&a["unlocktime"]) * 1000));
    }
    Ok(Some(out))
}

/// The list from the Web API (None without a key).
async fn web_schema(app: &AppHandle, app_id: &str, lang: &str) -> Result<Option<Vec<Value>>, WebError> {
    let Some(key) = steamfriends::api_key(app) else { return Ok(None) };
    let j = api("ISteamUserStats/GetSchemaForGame/v2", &[("key", key), ("appid", app_id.to_string()), ("l", lang.to_string())]).await?;
    let defs = j["game"]["availableGameStats"]["achievements"].as_array().cloned().unwrap_or_default();
    Ok(Some(
        defs.iter()
            .map(|a| {
                let id = a["name"].as_str().unwrap_or_default();
                json!({
                    "id": id,
                    "name": a["displayName"].as_str().filter(|s| !s.is_empty()).unwrap_or(id),
                    "desc": a["description"].as_str().unwrap_or_default(),
                    "hidden": num(&a["hidden"]) == 1,
                    "icon": a["icon"].as_str(),
                    "iconGray": a["icongray"].as_str(),
                    "achieved": false,
                    "time": 0,
                })
            })
            .collect(),
    ))
}

async fn ensure_rarities_loaded(app: &AppHandle) {
    if *st(app).rarities_loaded.lock().unwrap() {
        return;
    }
    let path = launcher(app).dirs.data.join("steam-rarities.json");
    if let Ok(raw) = tokio::fs::read_to_string(&path).await {
        if let Ok(disk) = serde_json::from_str::<HashMap<String, (i64, HashMap<String, f64>)>>(&raw) {
            let mut lock = st(app).rarities.lock().unwrap();
            for (k, v) in disk {
                lock.entry(k).or_insert(v);
            }
        }
    }
    *st(app).rarities_loaded.lock().unwrap() = true;
}

async fn save_rarities(app: &AppHandle) {
    let snap: HashMap<String, (i64, HashMap<String, f64>)> = st(app).rarities.lock().unwrap().clone();
    let path = launcher(app).dirs.data.join("steam-rarities.json");
    if let Ok(text) = serde_json::to_string(&snap) {
        let _ = tokio::fs::write(&path, text).await;
    }
}

/// How many players have each one (percent), kept on disk and in memory.
async fn rarity_ttl(app: &AppHandle, app_id: &str, max_age: i64, persist: bool) -> (Option<HashMap<String, f64>>, bool) {
    ensure_rarities_loaded(app).await;
    let old = st(app).rarities.lock().unwrap().get(app_id).cloned();
    if let Some((at, m)) = &old {
        if now_ms() - at < max_age {
            return (Some(m.clone()), false);
        }
    }
    match api("ISteamUserStats/GetGlobalAchievementPercentagesForApp/v2", &[("gameid", app_id.to_string())]).await {
        Ok(j) => {
            let mut m = HashMap::new();
            for a in j["achievementpercentages"]["achievements"].as_array().cloned().unwrap_or_default() {
                let p = a["percent"].as_f64().or_else(|| a["percent"].as_str().and_then(|s| s.parse().ok()));
                if let (Some(n), Some(p)) = (a["name"].as_str(), p) {
                    m.insert(n.to_string(), p);
                }
            }
            st(app).rarities.lock().unwrap().insert(app_id.to_string(), (now_ms(), m.clone()));
            if persist {
                save_rarities(app).await;
            }
            (Some(m), true)
        }
        Err(_) => (old.map(|(_, m)| m), false),
    }
}

async fn rarity(app: &AppHandle, app_id: &str) -> (Option<HashMap<String, f64>>, bool) {
    rarity_ttl(app, app_id, RARITY_FRESH, true).await
}

async fn read(app: &AppHandle, app_id: &str, lang: &str, refresh: bool) -> Value {
    let mut error: Option<String> = None;
    let mut source = "local";
    let loc = match local(app, app_id, lang).await {
        Ok(l) => l,
        Err(e) => {
            error = Some(e);
            None
        }
    };
    let local_known = loc.as_ref().is_some_and(|l| l.1);
    let mut list = loc.map(|l| l.0).unwrap_or_default();
    let mut known = local_known;
    let key = steamfriends::api_key(app).is_some();
    if key && list.is_empty() {
        match web_schema(app, app_id, lang).await {
            Ok(Some(w)) if !w.is_empty() => {
                list = w;
                source = "steam";
            }
            Ok(_) => {}
            Err(e) => {
                if !e.none {
                    error = Some(e.msg);
                }
            }
        }
    }
    if key && !list.is_empty() && (!known || refresh) {
        match web_unlocked(app, app_id).await {
            Ok(Some(got)) => {
                // Either side unlocked it: the PC's copy can be behind, or ahead of Steam's servers.
                for a in list.iter_mut() {
                    if let Some((true, t)) = a["id"].as_str().and_then(|id| got.get(id)).copied() {
                        a["achieved"] = json!(true);
                        a["time"] = json!(num(&a["time"]).max(t));
                    }
                }
                known = true;
                if !local_known {
                    source = "steam";
                }
            }
            Ok(None) => {}
            Err(e) => {
                if !known {
                    error = Some(e.msg);
                }
            }
        }
    }
    let unlocked = list.iter().filter(|a| truthy(&a["achieved"])).count();
    let total = list.len();
    json!({
        "appId": app_id,
        "total": total,
        "unlocked": unlocked,
        "percent": if total > 0 { unlocked * 100 / total } else { 0 },
        "known": known,
        "source": source,
        "key": key,
        "list": list,
        "updated": now_ms(),
        "error": if total > 0 && known { None } else { error },
    })
}

/// achievements:get (appId or "game:<id>", { refresh, lang, rarity }).
pub async fn get(app: &AppHandle, app_id: &str, opts: &Value) -> Result<Value, String> {
    if let Some(gid) = app_id.strip_prefix("game:") {
        return crate::emu_achievements::get(app, gid, opts).await;
    }
    if app_id.is_empty() || !app_id.chars().all(|c| c.is_ascii_digit()) {
        return Err("Not a Steam game.".into());
    }
    let lang = steam_lang(opts["lang"].as_str().unwrap_or("en")).to_string();
    *st(app).lang.lock().unwrap() = lang.clone();
    let ck = format!("{app_id}|{lang}");
    let refresh = truthy(&opts["refresh"]);
    let cached = st(app).cache.lock().unwrap().get(&ck).cloned();
    let mut out = match cached {
        Some(c) if !refresh && now_ms() - c["updated"].as_i64().unwrap_or(0) <= FRESH => c,
        _ => read(app, app_id, &lang, refresh).await,
    };
    if truthy(&opts["rarity"]) && out["total"].as_u64().unwrap_or(0) > 0 {
        let (rm, fetched) = rarity(app, app_id).await;
        if let Some(m) = rm {
            if let Some(list) = out["list"].as_array_mut() {
                for a in list.iter_mut() {
                    let r = a["id"].as_str().and_then(|id| m.get(id)).copied();
                    a["rarity"] = json!(r);
                }
            }
            if fetched {
                let _ = tokio::fs::remove_file(launcher(app).dirs.data.join("trophies-summary.json")).await;
            }
        }
    }
    st(app).cache.lock().unwrap().insert(ck, out.clone());
    Ok(out)
}

/* Unlocks while a game runs --------------------------------------------- */

/// The monitor's running games changed: watch the Steam and emulator ones, stop the rest (after a last look).
pub fn on_running(app: &AppHandle, list: &Value) {
    crate::emu_achievements::on_running(app, list);
    let mut now: HashMap<String, Value> = HashMap::new();
    for r in list.as_array().cloned().unwrap_or_default() {
        let Some(g) = r["id"].as_str().and_then(|id| library::find(app, id)) else { continue };
        let sid = crate::util::js_str(&g["steamAppId"]);
        if !sid.is_empty() && sid.chars().all(|c| c.is_ascii_digit()) {
            now.insert(sid, g);
        }
    }
    // Settings › Users and Accounts › Achievements.
    if crate::setting(app, "steamAchievements") == Value::Bool(false) {
        now.clear();
    }
    let mut watches = st(app).watches.lock().unwrap();
    let gone: Vec<String> = watches.keys().filter(|k| !now.contains_key(*k)).cloned().collect();
    for app_id in gone {
        if let Some(w) = watches.remove(&app_id) {
            w.stop.store(true, Ordering::SeqCst);
        }
    }
    for (app_id, g) in now {
        if watches.contains_key(&app_id) {
            continue;
        }
        let stop = Arc::new(AtomicBool::new(false));
        watches.insert(app_id.clone(), Watch { stop: stop.clone() });
        let app = app.clone();
        tauri::async_runtime::spawn(async move { watch(app, app_id, g, stop).await });
    }
}

async fn resolve_stats_file(app: &AppHandle, app_id: &str) -> Option<PathBuf> {
    let (dir, account) = paths(app).await.ok()?;
    let acc = account?;
    Some(dir.join(format!("UserGameStats_{acc}_{app_id}.bin")))
}

async fn file_mtime(path: &std::path::Path) -> Option<std::time::SystemTime> {
    tokio::fs::metadata(path).await.ok()?.modified().ok()
}

async fn watch(app: AppHandle, app_id: String, g: Value, stop: Arc<AtomicBool>) {
    let lang = cur_lang(&app);
    let first = read(&app, &app_id, &lang, false).await;
    if first["total"].as_u64().unwrap_or(0) > 0 {
        let _ = rarity(&app, &app_id).await;
    }
    let mut seeded = truthy(&first["known"]);
    let mut have: HashSet<String> = first["list"].as_array().cloned().unwrap_or_default().iter().filter(|a| truthy(&a["achieved"])).filter_map(|a| a["id"].as_str().map(String::from)).collect();
    // Resolve UserGameStats path once so the 2-second poll doesn't re-read loginusers.vdf from disk.
    let mut stats_file = resolve_stats_file(&app, &app_id).await;
    let mut mtime = match &stats_file {
        Some(p) => file_mtime(p).await,
        None => None,
    };
    let mut last_web = now_ms();
    loop {
        tokio::time::sleep(Duration::from_millis(FILE_POLL)).await;
        let ended = stop.load(Ordering::SeqCst);
        if ended {
            // Steam writes the stats as the game closes, too.
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
        if stats_file.is_none() {
            stats_file = resolve_stats_file(&app, &app_id).await;
        }
        let m = match &stats_file {
            Some(p) => file_mtime(p).await,
            None => None,
        };
        let web = !ended && steamfriends::api_key(&app).is_some() && now_ms() - last_web >= WEB_POLL;
        if web {
            last_web = now_ms();
        }
        if ended || web || (m.is_some() && m != mtime) {
            mtime = m;
            check(&app, &app_id, &g, &mut have, &mut seeded, web).await;
        }
        if ended {
            return;
        }
    }
}

/// Read the game's achievements again; each one unlocked since pops up.
async fn check(app: &AppHandle, app_id: &str, g: &Value, have: &mut HashSet<String>, seeded: &mut bool, web: bool) {
    let lang = cur_lang(app);
    let now = read(app, app_id, &lang, web).await;
    if now["total"].as_u64().unwrap_or(0) == 0 || !truthy(&now["known"]) {
        return;
    }
    st(app).cache.lock().unwrap().insert(format!("{app_id}|{lang}"), now.clone());
    // If initial read was unknown (Steam hadn't synced yet), seed `have` silently
    // so previously unlocked achievements don't flood trophy pop-ups.
    if !*seeded {
        *seeded = true;
        for a in now["list"].as_array().into_iter().flatten() {
            if truthy(&a["achieved"]) {
                if let Some(id) = a["id"].as_str() {
                    have.insert(id.to_string());
                }
            }
        }
        send(app, "achievements:changed", json!({ "appId": app_id, "gameId": g["id"] }));
    let _ = std::fs::remove_file(launcher(app).dirs.data.join("trophies-summary.json"));
        return;
    }
    let mut fresh: Vec<Value> = now["list"].as_array().cloned().unwrap_or_default().into_iter().filter(|a| truthy(&a["achieved"]) && a["id"].as_str().is_some_and(|id| !have.contains(id))).collect();
    if fresh.is_empty() {
        return;
    }
    for a in &fresh {
        have.insert(a["id"].as_str().unwrap_or_default().to_string());
    }
    send(app, "achievements:changed", json!({ "appId": app_id, "gameId": g["id"] }));
    let _ = std::fs::remove_file(launcher(app).dirs.data.join("trophies-summary.json"));
    crate::obs::on_trophy_unlocked(app, g["name"].as_str().unwrap_or(""));
    // The newest last (the pop-ups stack newest on top).
    fresh.sort_by_key(|a| num(&a["time"]));
    // The one that completes the game pops up as the PS5's platinum does.
    let (rar_map, _) = rarity(app, app_id).await;
    let all = num(&now["unlocked"]) >= num(&now["total"]);
    let last = fresh.len() - 1;
    for (i, a) in fresh.into_iter().enumerate() {
        let is_plat = all && i == last;
        let rar = a["id"].as_str().and_then(|id| rar_map.as_ref().and_then(|m| m.get(id).copied()));
        let grade = if is_plat {
            "platinum"
        } else if let Some(r) = rar {
            if r < 15.0 { "gold" } else if r < 45.0 { "silver" } else { "bronze" }
        } else {
            "bronze"
        };
        send(
            app,
            "notify",
            json!({
                "title": g["name"],
                "body": a["name"],
                "desc": a["desc"],
                "image": a["icon"],
                "icon": "trophy",
                "kind": "trophy",
                "grade": grade,
                "rarity": rar,
                "percent": now["percent"],
                "unlocked": now["unlocked"],
                "total": now["total"],
                "gameId": g["id"],
                "appId": app_id,
                "achievementId": a["id"],
                "complete": is_plat,
            }),
        );
    }
}

pub fn stop(app: &AppHandle) {
    crate::emu_achievements::stop(app);
    for (_, w) in st(app).watches.lock().unwrap().drain() {
        w.stop.store(true, Ordering::SeqCst);
    }
}

fn count_tiers(list: &[Value], total: usize, unlocked: usize, known: bool, rarity_map: Option<&HashMap<String, f64>>) -> (usize, usize, usize, usize, i64) {
    let mut plat = 0_usize;
    let mut gold = 0_usize;
    let mut silver = 0_usize;
    let mut bronze = 0_usize;
    let mut last_unlocked = 0_i64;
    for a in list {
        if !truthy(&a["achieved"]) {
            continue;
        }
        last_unlocked = last_unlocked.max(num(&a["time"]));
        match a["grade"].as_str().map(|s| s.to_ascii_lowercase()).as_deref() {
            Some("platinum") => plat += 1,
            Some("gold") => gold += 1,
            Some("silver") => silver += 1,
            Some("bronze") => bronze += 1,
            _ => {
                let r = a["rarity"]
                    .as_f64()
                    .or_else(|| rarity_map.and_then(|m| a["id"].as_str().and_then(|id| m.get(id)).copied()));
                match r {
                    Some(pct) if pct < 15.0 => gold += 1,
                    Some(pct) if pct < 45.0 => silver += 1,
                    _ => bronze += 1,
                }
            }
        }
    }
    if known && total > 0 && unlocked >= total && plat == 0 {
        plat = 1;
    }
    (plat, gold, silver, bronze, last_unlocked)
}

fn summary_item(game: &Value, app_key: &str, ach: &Value, rarity_map: Option<&HashMap<String, f64>>) -> Option<Value> {
    let total = num(&ach["total"]).max(0) as usize;
    let unlocked = num(&ach["unlocked"]).max(0) as usize;
    if total == 0 || unlocked == 0 {
        return None;
    }
    let known = truthy(&ach["known"]);
    let list = ach["list"].as_array().map(|v| v.as_slice()).unwrap_or(&[]);
    let (plat, gold, silver, bronze, last_unlocked) = count_tiers(list, total, unlocked, known, rarity_map);
    Some(json!({
        "gameId": game["id"],
        "appId": app_key,
        "total": total,
        "unlocked": unlocked,
        "percent": unlocked * 100 / total,
        "platinum": plat,
        "gold": gold,
        "silver": silver,
        "bronze": bronze,
        "lastUnlocked": last_unlocked,
        "source": ach["source"],
    }))
}

/// Fast local binary summary for one Steam app without needing Web API.
fn read_local_summary_sync(dir: &std::path::Path, acc: &str, app_id: &str) -> Option<(usize, usize, i64, Vec<Value>)> {
    let schema_bytes = std::fs::read(dir.join(format!("UserGameStatsSchema_{app_id}.bin"))).ok()?;
    let schema = read_kv(&schema_bytes)?;
    let root = schema
        .get(app_id)
        .cloned()
        .or_else(|| schema.as_object().and_then(|m| m.values().find(|v| v.is_object()).cloned()))?;
    let user_bytes = std::fs::read(dir.join(format!("UserGameStats_{acc}_{app_id}.bin"))).ok()?;
    let user = read_kv(&user_bytes).and_then(|v| v.get("cache").cloned())?;
    let mut total = 0_usize;
    let mut unlocked = 0_usize;
    let mut last_unlocked = 0_i64;
    let mut list = Vec::new();
    if let Some(stats) = root.get("stats").and_then(Value::as_object) {
        for (stat_id, stat) in sorted(stats) {
            let Some(bits) = stat.get("bits").and_then(Value::as_object) else { continue };
            let mine = user.get(stat_id).cloned().unwrap_or(json!({}));
            let data = num(&mine["data"]) as u32;
            let times = &mine["AchievementTimes"];
            for (bit, a) in sorted(bits) {
                let Some(name) = a.get("name").and_then(Value::as_str) else { continue };
                let b: u32 = bit.parse().unwrap_or(99);
                let achieved = b < 32 && (data >> b) & 1 == 1;
                let time = if achieved { num(&times[bit.as_str()]) * 1000 } else { 0 };
                total += 1;
                if achieved {
                    unlocked += 1;
                    last_unlocked = last_unlocked.max(time);
                }
                list.push(json!({ "id": name, "achieved": achieved, "time": time }));
            }
        }
    }
    Some((total, unlocked, last_unlocked, list))
}

/// achievements:summary ({ refresh, lang }) -> aggregate + per-game summaries for games with >0 unlocked.
pub async fn summary(app: &AppHandle, opts: &Value) -> Result<Value, String> {
    let refresh = truthy(&opts["refresh"]);
    let lang = steam_lang(opts["lang"].as_str().unwrap_or("en")).to_string();
    let steam_on = crate::setting(app, "steamAchievements") != Value::Bool(false);
    let emu_on = crate::setting(app, "emulatorAchievements") != Value::Bool(false);
    let cache_path = launcher(app).dirs.data.join("trophies-summary.json");
    const SUMMARY_FRESH: i64 = 5 * 60 * 1000;

    if !refresh {
        if let Ok(raw) = tokio::fs::read_to_string(&cache_path).await {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                let age = now_ms() - v["updated"].as_i64().unwrap_or(0);
                if v["v"].as_u64() == Some(SUMMARY_VERSION)
                    && age >= 0
                    && age <= SUMMARY_FRESH
                    && v["steamOn"] == json!(steam_on)
                    && v["emuOn"] == json!(emu_on)
                {
                    return Ok(v);
                }
            }
        }
    }

    let games_raw: Vec<Value> = {
        let l = launcher(app);
        let lib = l.library.lock().unwrap();
        lib.data["games"].as_array().cloned().unwrap_or_default()
    };

    // Deduplicate Steam appIds (prefer installed / highest playtime) and collect emulator candidates.
    let mut steam_by_app: HashMap<String, Value> = HashMap::new();
    let mut emu_games: Vec<Value> = Vec::new();
    for g in games_raw {
        if g["category"].as_str() == Some("media") || truthy(&g["hidden"]) {
            continue;
        }
        if emu_on && crate::emu_achievements::supports_game(&g) {
            emu_games.push(g);
            continue;
        }
        if steam_on {
            let sid = crate::util::js_str(&g["steamAppId"]);
            if !sid.is_empty() && sid.chars().all(|c| c.is_ascii_digit()) {
                let replace = match steam_by_app.get(&sid) {
                    None => true,
                    Some(prev) => {
                        let p_inst = prev["installed"].as_bool().unwrap_or(false) || prev["source"].as_str() == Some("steam");
                        let n_inst = g["installed"].as_bool().unwrap_or(false) || g["source"].as_str() == Some("steam");
                        (!p_inst && n_inst) || (p_inst == n_inst && num(&g["playtime"]) > num(&prev["playtime"]))
                    }
                };
                if replace {
                    steam_by_app.insert(sid, g);
                }
            }
        }
    }

    let mut entries: Vec<Value> = Vec::new();

    if steam_on && !steam_by_app.is_empty() {
        ensure_rarities_loaded(app).await;
        let steam_paths = paths(app).await.ok();
        let mem_cache: HashMap<String, Value> = st(app).cache.lock().unwrap().clone();

        // Fast local scan in one blocking pass.
        let mut need_web: Vec<(String, Value)> = Vec::new();
        let app_ids: Vec<String> = steam_by_app.keys().cloned().collect();
        let local_hits: HashMap<String, (usize, usize, i64, Vec<Value>)> = if let Some((dir, Some(acc))) = steam_paths {
            let ids_c = app_ids.clone();
            tauri::async_runtime::spawn_blocking(move || {
                let mut m = HashMap::new();
                for aid in ids_c {
                    if let Some(hit) = read_local_summary_sync(&dir, &acc, &aid) {
                        m.insert(aid, hit);
                    }
                }
                m
            })
            .await
            .unwrap_or_default()
        } else {
            HashMap::new()
        };

        // Collect all unlocked Steam candidates before counting tiers so we can batch-fetch missing rarities.
        let mut steam_items: Vec<(String, Value, Value)> = Vec::new();
        for (sid, g) in &steam_by_app {
            if let Some(cached) = mem_cache.get(&format!("{sid}|{lang}")).or_else(|| {
                mem_cache.iter().find(|(k, _)| k.starts_with(&format!("{sid}|"))).map(|(_, v)| v)
            }) {
                let total = num(&cached["total"]).max(0) as usize;
                let unlocked = num(&cached["unlocked"]).max(0) as usize;
                if total > 0 && unlocked > 0 {
                    steam_items.push((sid.clone(), g.clone(), cached.clone()));
                    continue;
                }
            }
            if let Some((total, unlocked, last_unlocked, list)) = local_hits.get(sid) {
                if *total > 0 && *unlocked > 0 {
                    steam_items.push((
                        sid.clone(),
                        g.clone(),
                        json!({
                            "total": total,
                            "unlocked": unlocked,
                            "known": true,
                            "lastUnlocked": last_unlocked,
                            "list": list,
                            "source": "steam-local",
                        }),
                    ));
                    continue;
                }
            }
            if refresh && (num(&g["playtime"]) > 0 || num(&g["lastPlayed"]) > 0) {
                need_web.push((sid.clone(), g.clone()));
            }
        }

        if refresh && !need_web.is_empty() && steamfriends::api_key(app).is_some() {
            use futures_util::stream::{self, StreamExt};
            let app_c = app.clone();
            let lang_c = lang.clone();
            let fetched: Vec<(String, Value, Value)> = stream::iter(need_web.into_iter().take(40))
                .map(|(sid, g)| {
                    let a = app_c.clone();
                    let l = lang_c.clone();
                    async move {
                        let ach = read(&a, &sid, &l, false).await;
                        (sid, g, ach)
                    }
                })
                .buffer_unordered(6)
                .collect()
                .await;
            for (sid, g, ach) in fetched {
                let total = num(&ach["total"]).max(0) as usize;
                let unlocked = num(&ach["unlocked"]).max(0) as usize;
                if total > 0 && unlocked > 0 {
                    steam_items.push((sid, g, ach));
                }
            }
        }

        // Fetch Steam global achievement percentages (no API key needed) for any unlocked game lacking a fresh rarity cache.
        let rarity_ttl_ms = if refresh { RARITY_FRESH } else { RARITY_DISK_FRESH };
        let need_rarity: Vec<String> = {
            let lock = st(app).rarities.lock().unwrap();
            let now = now_ms();
            steam_items
                .iter()
                .filter_map(|(sid, _, ach)| {
                    let has_inline = ach["list"]
                        .as_array()
                        .and_then(|l| l.first())
                        .and_then(|a| a["rarity"].as_f64())
                        .is_some();
                    if has_inline {
                        return None;
                    }
                    let fresh = lock.get(sid).is_some_and(|(at, m)| !m.is_empty() && now - at < rarity_ttl_ms);
                    if fresh { None } else { Some(sid.clone()) }
                })
                .collect()
        };
        if !need_rarity.is_empty() {
            use futures_util::stream::{self, StreamExt};
            let app_c = app.clone();
            let results: Vec<bool> = stream::iter(need_rarity)
                .map(|sid| {
                    let a = app_c.clone();
                    async move {
                        let (_, changed) = rarity_ttl(&a, &sid, rarity_ttl_ms, false).await;
                        changed
                    }
                })
                .buffer_unordered(8)
                .collect()
                .await;
            if results.into_iter().any(|c| c) {
                save_rarities(app).await;
            }
        }

        let rarity_cache: HashMap<String, HashMap<String, f64>> = st(app)
            .rarities
            .lock()
            .unwrap()
            .iter()
            .map(|(k, (_, m))| (k.clone(), m.clone()))
            .collect();

        for (sid, g, ach) in steam_items {
            let rmap = rarity_cache.get(&sid);
            if let Some(mut item) = summary_item(&g, &sid, &ach, rmap) {
                if let Some(lu) = ach.get("lastUnlocked").and_then(|v| v.as_i64()) {
                    if lu > num(&item["lastUnlocked"]) {
                        item["lastUnlocked"] = json!(lu);
                    }
                }
                entries.push(item);
            }
        }
    }

    if emu_on && !emu_games.is_empty() {
        let ra_ok = crate::emu_achievements::ra_state(app)["configured"].as_bool().unwrap_or(false);
        for g in emu_games {
            let gid = g["id"].as_str().unwrap_or("");
            if gid.is_empty() {
                continue;
            }
            let emu = g["emu"].as_str().unwrap_or("");
            let is_local_emu = matches!(emu, "rpcs3" | "shadps4");
            if !is_local_emu && !(refresh && ra_ok) {
                continue;
            }
            if let Ok(ach) = crate::emu_achievements::get(app, gid, &json!({ "lang": lang })).await {
                if let Some(item) = summary_item(&g, &format!("game:{gid}"), &ach, None) {
                    entries.push(item);
                }
            }
        }
    }

    entries.sort_by(|a, b| {
        let la = num(&a["lastUnlocked"]);
        let lb = num(&b["lastUnlocked"]);
        lb.cmp(&la)
            .then_with(|| num(&b["percent"]).cmp(&num(&a["percent"])))
            .then_with(|| num(&b["unlocked"]).cmp(&num(&a["unlocked"])))
    });

    let mut total_earned = 0_usize;
    let mut platinum = 0_usize;
    let mut gold = 0_usize;
    let mut silver = 0_usize;
    let mut bronze = 0_usize;
    for e in &entries {
        total_earned += num(&e["unlocked"]) as usize;
        platinum += num(&e["platinum"]) as usize;
        gold += num(&e["gold"]) as usize;
        silver += num(&e["silver"]) as usize;
        bronze += num(&e["bronze"]) as usize;
    }

    let out = json!({
        "v": SUMMARY_VERSION,
        "totalEarned": total_earned,
        "platinum": platinum,
        "gold": gold,
        "silver": silver,
        "bronze": bronze,
        "gamesCount": entries.len(),
        "steamOn": steam_on,
        "emuOn": emu_on,
        "updated": now_ms(),
        "games": entries,
    });
    if let Ok(text) = serde_json::to_string(&out) {
        let _ = tokio::fs::write(&cache_path, text).await;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_tiers_from_rarity_map_and_awards_platinum() {
        let list = vec![
            json!({ "id": "A", "achieved": true, "time": 100 }),
            json!({ "id": "B", "achieved": true, "time": 200 }),
            json!({ "id": "C", "achieved": true, "time": 300 }),
            json!({ "id": "D", "achieved": true, "time": 400 }),
        ];
        let mut rmap = HashMap::new();
        rmap.insert("A".into(), 4.2);   // Gold (< 15%)
        rmap.insert("B".into(), 25.0);  // Silver (< 45%)
        rmap.insert("C".into(), 44.99); // Silver (< 45%)
        rmap.insert("D".into(), 78.0);  // Bronze (>= 45%)

        let (plat, gold, silver, bronze, last) = count_tiers(&list, 4, 4, true, Some(&rmap));
        assert_eq!((plat, gold, silver, bronze, last), (1, 1, 2, 1, 400));
    }
}
