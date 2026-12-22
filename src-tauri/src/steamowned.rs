//! Steam games the user owns but hasn't installed (port of main/steamowned.js),
//! read from the Steam client's own caches (no sign-in, no Web API key,
//! nothing sent anywhere):
//!
//!  - appcache\packageinfo.vdf: the packages (licences) the client knows, each
//!    with the app ids it grants. Package 0 is Steam's own base package. The
//!    cache is shared by every account used on the PC, so with several accounts
//!    the list is narrowed to apps the signed-in account has in its own
//!    userdata\<account>\config\localconfig.vdf.
//!  - appcache\appinfo.vdf: name, type, supported systems, install folder and
//!    depot sizes of every app the client knows. Since late 2026 Steam splits
//!    it into 256 shards, appcache\appinfo\appinfo_00.vdf … appinfo_ff.vdf
//!    (format 42), and deletes appinfo.vdf.

use crate::vdf;
use regex::Regex;
use serde_json::{json, Map, Value};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        LazyLock, Mutex,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tauri::AppHandle;

/// Binary KeyValues reader (types 0 = section, 1 = string, 2 = int32, 3 = float, 7 = uint64, 8 = end).
struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
    strings: Option<&'a [String]>,
}

const MAX_KV_DEPTH: usize = 64;

impl Reader<'_> {
    fn u32_at(&self, at: usize) -> Result<u32, String> {
        let end = at.checked_add(4).ok_or("truncated file")?;
        self.buf.get(at..end).map(|b| u32::from_le_bytes(b.try_into().unwrap())).ok_or_else(|| "truncated file".to_string())
    }
    fn cstr(&mut self) -> Result<String, String> {
        let rest = self.buf.get(self.pos..).ok_or("truncated file")?;
        let e = rest.iter().position(|&b| b == 0).ok_or("truncated file")?;
        let s = String::from_utf8_lossy(&rest[..e]).into_owned();
        self.pos = self.pos.checked_add(e + 1).ok_or("truncated file")?;
        Ok(s)
    }
    fn key(&mut self) -> Result<String, String> {
        match self.strings {
            None => self.cstr(),
            Some(strings) => {
                let i = self.u32_at(self.pos)? as usize;
                self.pos = self.pos.checked_add(4).ok_or("truncated file")?;
                Ok(strings.get(i).cloned().unwrap_or_else(|| "undefined".into()))
            }
        }
    }
    fn kv(&mut self) -> Result<Map<String, Value>, String> {
        self.kv_depth(0)
    }
    fn kv_depth(&mut self, depth: usize) -> Result<Map<String, Value>, String> {
        if depth >= MAX_KV_DEPTH {
            return Err("KeyValues nesting too deep".into());
        }
        let mut obj = Map::new();
        loop {
            let Some(&t) = self.buf.get(self.pos) else { return Ok(obj) };
            self.pos += 1;
            if t == 0x08 {
                return Ok(obj);
            }
            let name = self.key()?;
            let v = match t {
                0x00 => Value::Object(self.kv_depth(depth + 1)?),
                0x01 => Value::String(self.cstr()?),
                0x02 => {
                    let v = self.u32_at(self.pos)? as i32;
                    self.pos += 4;
                    json!(v)
                }
                0x03 => {
                    let v = f32::from_bits(self.u32_at(self.pos)?);
                    self.pos += 4;
                    json!(v as f64)
                }
                0x07 => {
                    let end = self.pos.checked_add(8).ok_or("truncated file")?;
                    let b = self.buf.get(self.pos..end).ok_or("truncated file")?;
                    self.pos = end;
                    json!(u64::from_le_bytes(b.try_into().unwrap()).to_string())
                }
                other => return Err(format!("unknown KeyValues type {other}")),
            };
            obj.insert(name, v);
        }
    }
}

fn u32_at(buf: &[u8], at: usize) -> Result<u32, String> {
    let end = at.checked_add(4).ok_or("truncated file")?;
    buf.get(at..end).map(|b| u32::from_le_bytes(b.try_into().unwrap())).ok_or_else(|| "truncated file".to_string())
}

fn now_unix_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Detect subscription / recurring (EA Play, etc.), rental, guest pass, free weekend,
/// disabled, or expired Steam packages in packageinfo.vdf. Normal purchased games and
/// Steam Family shared games use permanent SinglePurchase packages and are NEVER skipped.
fn get_ci_val<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    let obj = v.as_object()?;
    if let Some(hit) = obj.get(key) {
        return Some(hit);
    }
    obj.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, val)| val)
}

fn is_subscription_or_expired_package(p: &Value, now_secs: u64) -> bool {
    let lt = get_ci_val(p, "licensetype").map(crate::util::num).unwrap_or(0.0) as i64;
    // 3=RecurringCharge, 4=RecurringChargeLimitedUse, 5=RecurringChargeLimitedUseWithOverages,
    // 6=RecurringOption, 7=LimitedUseDelayedStart
    if lt >= 3 {
        return true;
    }
    let bt = get_ci_val(p, "billingtype").map(crate::util::num).unwrap_or(0.0) as i64;
    // 2=BillMonthly (EA Play / recurring sub), 4=GuestPass, 7=FreeWeekend, 9=RecurringOption, 11=Rental
    if matches!(bt, 2 | 4 | 7 | 9 | 11) {
        return true;
    }
    let status = get_ci_val(p, "status").map(crate::util::num).unwrap_or(0.0) as i64;
    if status == 2 {
        return true;
    }
    if let Some(ext) = get_ci_val(p, "extended").and_then(|v| v.as_object()) {
        for (k, v) in ext {
            let kl = k.to_ascii_lowercase();
            if kl == "mastersubscriptionappid"
                || kl == "subscriptionappid"
                || kl.contains("subscription")
                || kl.contains("eaplay")
                || kl.contains("ea_play")
            {
                if crate::util::num(v) > 0.0 || v.as_str().is_some_and(|s| !s.is_empty() && s != "0") {
                    return true;
                }
            } else if kl == "freeweekend" || kl == "disabledownload" {
                if crate::util::num(v) >= 1.0 || v.as_str() == Some("1") {
                    return true;
                }
            } else if kl == "expirytime" || kl == "expirytimeclient" {
                let exp = crate::util::num(v) as u64;
                if exp > 0 && exp < now_secs {
                    return true;
                }
            }
        }
    }
    false
}

/// Package id -> app ids, from packageinfo.vdf (format 27 / 28).
fn read_packages(buf: &[u8], filter_subs: bool) -> Result<Vec<(u32, Vec<u32>)>, String> {
    let magic = u32_at(buf, 0)?;
    if magic != 0x06565527 && magic != 0x06565528 {
        return Err("unknown packageinfo.vdf format".into());
    }
    let now_secs = now_unix_secs();
    let mut r = Reader { buf, pos: 8, strings: None };
    let mut out = Vec::new();
    loop {
        let id = r.u32_at(r.pos)?;
        r.pos += 4;
        if id == 0xffff_ffff {
            break;
        }
        r.pos += 20 + 4 + if magic == 0x06565528 { 8 } else { 0 }; // sha1, change number, PICS token
        let data = r.kv()?;
        let p = data.get(&id.to_string()).or_else(|| data.values().next()).cloned().unwrap_or(json!({}));
        if filter_subs && is_subscription_or_expired_package(&p, now_secs) {
            continue;
        }
        let apps = p["appids"].as_object().map(|a| a.values().map(|v| crate::util::num(v) as u32).collect()).unwrap_or_default();
        out.push((id, apps));
    }
    Ok(out)
}

fn first_appinfo(data: Map<String, Value>) -> Value {
    data.get("appinfo").cloned().or_else(|| data.values().next().cloned()).unwrap_or(json!({}))
}

/// Calls f(id, appinfo) for the apps in `wanted`, from appinfo.vdf (format 28 / 29) or one shard (format 2A).
fn each_app(buf: &[u8], wanted: &HashSet<u32>, f: &mut dyn FnMut(u32, Value)) -> Result<(), String> {
    let magic = u32_at(buf, 0)?;
    if magic == 0x0756442a {
        return each_shard_app(buf, wanted, f);
    }
    let mut strings: Vec<String> = Vec::new();
    let mut start = 8;
    if magic == 0x07564429 {
        // Format 29: key names come from a string table at the offset after the universe.
        let raw_p = buf.get(8..16).map(|b| i64::from_le_bytes(b.try_into().unwrap())).ok_or("truncated file")?;
        if raw_p < 0 {
            return Err("invalid string table offset".into());
        }
        let mut p = raw_p as usize;
        let count = u32_at(buf, p)? as usize;
        p = p.checked_add(4).ok_or("truncated file")?;
        strings.reserve(count.min(buf.len().saturating_sub(p)));
        for _ in 0..count {
            let rest = buf.get(p..).ok_or("truncated file")?;
            let rel = rest.iter().position(|&b| b == 0).ok_or("truncated file")?;
            strings.push(String::from_utf8_lossy(&rest[..rel]).into_owned());
            p = p.checked_add(rel + 1).ok_or("truncated file")?;
        }
        start = 16;
    } else if magic != 0x07564428 {
        return Err("unknown appinfo.vdf format".into());
    }
    let mut r = Reader { buf, pos: start, strings: (magic == 0x07564429).then_some(strings.as_slice()) };
    loop {
        let id = r.u32_at(r.pos)?;
        if id == 0 {
            break;
        }
        let size = r.u32_at(r.pos.checked_add(4).ok_or("truncated file")?)? as usize;
        let end = r.pos.checked_add(8).and_then(|v| v.checked_add(size)).ok_or("truncated file")?;
        if end > buf.len() {
            return Err("truncated file".into());
        }
        if wanted.contains(&id) {
            // info state, last updated, PICS token, sha1, change number, binary sha1
            r.pos = r.pos.checked_add(8 + 4 + 4 + 8 + 20 + 4 + 20).ok_or("truncated file")?;
            if r.pos < end {
                if let Ok(data) = r.kv() {
                    f(id, first_appinfo(data));
                }
            }
        }
        r.pos = end;
    }
    Ok(())
}

/// One appinfo shard (format 42, see github.com/xPaw/SteamAppInfo): a 44-byte
/// header, an index of apps, the shard's string table, then each app's data
/// (a 20-byte SHA-1 and its binary KeyValues, keys from the string table).
fn each_shard_app(buf: &[u8], wanted: &HashSet<u32>, f: &mut dyn FnMut(u32, Value)) -> Result<(), String> {
    let count = u32_at(buf, 16)?;
    let index_size = u32_at(buf, 20)? as usize;
    let string_count = u32_at(buf, 24)? as usize;
    let table_size = u32_at(buf, 28)? as usize;
    let index = 44usize;
    let mut p = index.checked_add(index_size).ok_or("truncated file")?;
    let data = p.checked_add(table_size).ok_or("truncated file")?;
    if data > buf.len() {
        return Err("truncated file".into());
    }
    let mut strings = Vec::with_capacity(string_count.min(table_size));
    for _ in 0..string_count {
        let rest = buf.get(p..).ok_or("truncated file")?;
        let rel = rest.iter().position(|&b| b == 0).ok_or("truncated file")?;
        strings.push(String::from_utf8_lossy(&rest[..rel]).into_owned());
        p = p.checked_add(rel + 1).ok_or("truncated file")?;
    }
    let mut r = Reader { buf, pos: 0, strings: Some(&strings) };
    let mut p = index;
    for _ in 0..count {
        let id = u32_at(buf, p)?;
        let offset = u32_at(buf, p.checked_add(4).ok_or("truncated file")?)? as usize;
        let summary = u32_at(buf, p.checked_add(12).ok_or("truncated file")?)? as usize;
        p = p.checked_add(16).and_then(|v| v.checked_add(summary)).ok_or("truncated file")?;
        if !wanted.contains(&id) {
            continue;
        }
        let pos = data.checked_add(offset).and_then(|v| v.checked_add(20)).ok_or("truncated file")?;
        if pos >= buf.len() {
            continue;
        }
        r.pos = pos; // binary SHA-1
        if let Ok(kv) = r.kv() {
            f(id, first_appinfo(kv));
        }
    }
    Ok(())
}

/// The shard an app's info is in: low byte of the MurmurHash3 finalizer of its id.
fn shard_of(appid: u32) -> String {
    let mut h = appid;
    h ^= h >> 16;
    h = h.wrapping_mul(0x85eb_ca6b);
    h ^= h >> 13;
    h = h.wrapping_mul(0xc2b2_ae35);
    h ^= h >> 16;
    format!("{:02x}", h & 0xff)
}

/// Calls f(id, appinfo) for the apps in `wanted`, from the shards when Steam
/// has them (only the shards those apps are in), else from appinfo.vdf.
fn read_apps(steam_path: &str, wanted: &HashSet<u32>, f: &mut dyn FnMut(u32, Value)) -> Result<(), String> {
    let cache = Path::new(steam_path).join("appcache");
    let dir = cache.join("appinfo");
    static SHARD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^appinfo_[0-9a-f]{2}\.vdf$").unwrap());
    let shards: Vec<String> = fs::read_dir(&dir).map(|rd| rd.flatten().filter_map(|e| e.file_name().into_string().ok()).filter(|n| SHARD.is_match(n)).collect()).unwrap_or_default();
    if shards.is_empty() {
        let buf = fs::read(cache.join("appinfo.vdf")).map_err(|e| e.to_string())?;
        return each_app(&buf, wanted, f);
    }
    let need: HashSet<String> = wanted.iter().map(|&id| shard_of(id)).collect();
    let mut seen: HashSet<u32> = HashSet::new();
    let first: Vec<&String> = shards.iter().filter(|s| need.contains(&s[8..10].to_lowercase())).collect();
    for s in &first {
        let Ok(buf) = fs::read(dir.join(s)) else { continue };
        let _ = each_app(&buf, wanted, &mut |id, a| {
            seen.insert(id);
            f(id, a)
        });
    }
    // Fallback only if zero wanted apps matched the MurmurHash3-predicted shards
    // (meaning a future Steam build changed its shard mapping). Delisted/DLC IDs
    // from packageinfo.vdf are routinely absent from every shard, so scanning
    // all 256 shards whenever `left` is non-empty wastes huge disk I/O and RAM.
    if seen.is_empty() && !wanted.is_empty() {
        for s in shards.iter().filter(|s| !first.contains(s)) {
            let Ok(buf) = fs::read(dir.join(s)) else { continue };
            let _ = each_app(&buf, wanted, f);
        }
    }
    Ok(())
}

/* Accounts -------------------------------------------------------------- */

const ID64_BASE: u64 = 76561197960265728;

/// The account Steam is (or was last) signed in with, and how many accounts
/// have been used on this PC. From logs\connection_log.txt ("[Logged On, …]
/// [U:1:<account>]"), else the newest entry of config\loginusers.vdf.
pub fn steam_accounts(steam_path: &str) -> (Option<String>, usize) {
    let mut active = None;
    let mut count = 0;
    if let Ok(text) = fs::read_to_string(Path::new(steam_path).join("config").join("loginusers.vdf")) {
        let root = vdf::parse(&text);
        if let Some(users) = vdf::get_ci(&root, &["users"]).and_then(|u| u.as_object()) {
            let mut list: Vec<(String, bool, f64)> = users
                .iter()
                .filter_map(|(id64, u)| {
                    let acc = id64.parse::<u64>().ok()?.checked_sub(ID64_BASE)?.to_string();
                    Some((acc, vdf::str_ci(u, &["MostRecent"]) == Some("1"), vdf::str_ci(u, &["Timestamp"]).and_then(|t| t.parse().ok()).unwrap_or(0.0)))
                })
                .collect();
            count = users.len();
            let pick = list.iter().find(|u| u.1).cloned().or_else(|| {
                list.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
                list.first().cloned()
            });
            active = pick.map(|p| p.0);
        }
    }
    if let Ok(mut f) = fs::File::open(Path::new(steam_path).join("logs").join("connection_log.txt")) {
        use std::io::{Read, Seek, SeekFrom};
        let size = f.metadata().map(|m| m.len()).unwrap_or(0);
        let len = size.min(256 * 1024);
        let mut buf = vec![0u8; len as usize];
        if f.seek(SeekFrom::Start(size - len)).is_ok() && f.read_exact(&mut buf).is_ok() {
            static LOGGED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[Logged On, [^\]]*\] \[U:1:(\d+)\]").unwrap());
            let text = String::from_utf8_lossy(&buf);
            if let Some(c) = LOGGED.captures_iter(&text).last() {
                active = Some(c[1].to_string());
            }
        }
    }
    (active, count)
}

pub fn account_id_from_steam64(sid64: &str) -> Option<String> {
    sid64.trim().parse::<u64>().ok()?.checked_sub(ID64_BASE).map(|a| a.to_string())
}

pub fn steam64_from_account_id(acc: &str) -> Option<String> {
    let n = acc.trim().parse::<u64>().ok()?;
    if n >= ID64_BASE {
        Some(n.to_string())
    } else {
        Some((n + ID64_BASE).to_string())
    }
}

/// All local Steam accounts found in config\loginusers.vdf on this PC.
pub fn list_steam_accounts(steam_path: &str) -> Vec<Value> {
    let (active_in_steam, _) = steam_accounts(steam_path);
    let mut out: Vec<(bool, f64, Value)> = Vec::new();
    if let Ok(text) = fs::read_to_string(Path::new(steam_path).join("config").join("loginusers.vdf")) {
        let root = vdf::parse(&text);
        if let Some(users) = vdf::get_ci(&root, &["users"]).and_then(|u| u.as_object()) {
            for (id64, u) in users {
                let Some(acc) = account_id_from_steam64(id64) else { continue };
                let account_name = vdf::str_ci(u, &["AccountName"]).unwrap_or("").to_string();
                let persona = vdf::str_ci(u, &["PersonaName"])
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| if !account_name.is_empty() { account_name.clone() } else { id64.clone() });
                let remember = vdf::str_ci(u, &["RememberPassword"]) == Some("1");
                let most_recent = vdf::str_ci(u, &["MostRecent"]) == Some("1");
                let ts = vdf::str_ci(u, &["Timestamp"]).and_then(|t| t.parse::<f64>().ok()).unwrap_or(0.0);
                let is_active = active_in_steam.as_deref() == Some(acc.as_str());
                let has_local = Path::new(steam_path)
                    .join("userdata")
                    .join(&acc)
                    .join("config")
                    .join("localconfig.vdf")
                    .is_file();
                out.push((
                    is_active,
                    ts,
                    json!({
                        "steamId64": id64,
                        "accountId": acc,
                        "accountName": account_name,
                        "persona": persona,
                        "rememberPassword": remember,
                        "mostRecent": most_recent,
                        "activeInSteam": is_active,
                        "hasLocalConfig": has_local,
                    }),
                ));
            }
        }
    }
    out.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal))
    });
    out.into_iter().map(|(_, _, v)| v).collect()
}

/// Steam 32-bit account id linked to the launcher's currently active profile (if any).
pub fn profile_account_id(app: &AppHandle) -> Option<String> {
    let settings = crate::launcher(app).settings.lock().unwrap().data.clone();
    if let Some(a) = settings["profileSteamAccountId"].as_str().filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())) {
        return Some(a.to_string());
    }
    if let Some(s64) = settings["profileSteamId64"].as_str().filter(|s| s.len() == 17 && s.chars().all(|c| c.is_ascii_digit())) {
        return account_id_from_steam64(s64);
    }
    let pid = settings["profileId"].as_str().unwrap_or("");
    if let Some(list) = settings["profiles"].as_array() {
        if let Some(p) = list.iter().find(|x| x["id"].as_str() == Some(pid)) {
            if let Some(a) = p["steamAccountId"].as_str().filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())) {
                return Some(a.to_string());
            }
            if let Some(s64) = p["steamId64"].as_str().filter(|s| s.len() == 17 && s.chars().all(|c| c.is_ascii_digit())) {
                return account_id_from_steam64(s64);
            }
        }
    }
    None
}

/// Active profile's Steam 32-bit account id, falling back to Steam's current account when unlinked.
pub fn active_profile_account_id(app: &AppHandle, steam_path: &str) -> Option<String> {
    profile_account_id(app).or_else(|| steam_accounts(steam_path).0)
}

/// App ids the account has local records for: localconfig.vdf, sharedconfig.vdf, and UserGameStats_<account>_<app>.bin.
pub fn account_known_apps(steam_path: &str, account: &str) -> HashSet<String> {
    let mut apps = HashSet::new();
    let base = Path::new(steam_path).join("userdata").join(account);
    if let Ok(text) = fs::read_to_string(base.join("config").join("localconfig.vdf")) {
        let root = vdf::parse(&text);
        if let Some(m) = vdf::get_ci(&root, &["UserLocalConfigStore", "Software", "Valve", "Steam", "apps"]).and_then(|a| a.as_object()) {
            apps.extend(m.keys().filter(|k| !k.is_empty() && k.chars().all(|c| c.is_ascii_digit())).cloned());
        }
    }
    if let Ok(text) = fs::read_to_string(base.join("7").join("remote").join("sharedconfig.vdf")) {
        let root = vdf::parse(&text);
        for root_key in ["UserRoamingConfigStore", "UserLocalConfigStore"] {
            if let Some(m) = vdf::get_ci(&root, &[root_key, "Software", "Valve", "Steam", "apps"]).and_then(|a| a.as_object()) {
                apps.extend(m.keys().filter(|k| !k.is_empty() && k.chars().all(|c| c.is_ascii_digit())).cloned());
            }
        }
    }
    let prefix = format!("usergamestats_{account}_");
    if let Ok(rd) = fs::read_dir(Path::new(steam_path).join("appcache").join("stats")) {
        for ent in rd.flatten() {
            if let Ok(name) = ent.file_name().into_string() {
                let low = name.to_ascii_lowercase();
                if let Some(rest) = low.strip_prefix(&prefix) {
                    if let Some(appid) = rest.strip_suffix(".bin") {
                        if !appid.is_empty() && appid.chars().all(|c| c.is_ascii_digit()) {
                            apps.insert(appid.to_string());
                        }
                    }
                }
            }
        }
    }
    apps
}

static WEB_OWNED_CACHE: LazyLock<Mutex<HashMap<String, (Instant, HashSet<String>)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Fetch directly-owned app IDs via Steam Web API (cached 10 minutes, skips free subscriptions).
pub async fn fetch_web_owned_apps(api_key: &str, steam_id64: &str) -> Option<HashSet<String>> {
    if api_key.is_empty() || steam_id64.len() != 17 || !steam_id64.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if let Some((at, set)) = WEB_OWNED_CACHE.lock().unwrap().get(steam_id64).cloned() {
        if at.elapsed() < Duration::from_secs(600) {
            return Some(set);
        }
    }
    let url = format!(
        "https://api.steampowered.com/IPlayerService/GetOwnedGames/v1/?key={}&steamid={}&include_appinfo=0&include_played_free_games=1&include_free_sub=0&format=json",
        crate::util::encode_uri_component(api_key),
        steam_id64
    );
    let resp = crate::metadata::client()
        .get(&url)
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let j: Value = resp.json().await.ok()?;
    let games = j["response"]["games"].as_array()?;
    let set: HashSet<String> = games
        .iter()
        .filter_map(|g| g["appid"].as_u64().map(|n| n.to_string()))
        .collect();
    WEB_OWNED_CACHE
        .lock()
        .unwrap()
        .insert(steam_id64.to_string(), (Instant::now(), set.clone()));
    Some(set)
}

/* Owned games ----------------------------------------------------------- */

// Not games to show: test and experimental servers, dedicated servers, playtests.
static NOT_GAMES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(test server|experimental server|public test|dedicated server|playtest)\b").unwrap());

pub struct Owned {
    pub appid: String,
    pub name: String,
}

/// Owned games (and demos) that aren't installed, filtered for a specific Steam account
/// (preserving that account's Steam Family games while isolating other accounts and
/// filtering expired subscriptions such as EA Play).
fn snapshot_path(data_dir: &Path) -> PathBuf {
    data_dir.join("steam-account-apps.json")
}

/// Authoritative per-account app list captured from a clean Steam `packageinfo.vdf` sync.
pub fn load_account_snapshot(data_dir: &Path, account_id: &str) -> Option<HashSet<String>> {
    if account_id.is_empty() {
        return None;
    }
    let raw = fs::read_to_string(snapshot_path(data_dir)).ok()?;
    let v: Value = serde_json::from_str(&raw).ok()?;
    let arr = v.get(account_id)?.as_array()?;
    let set: HashSet<String> = arr
        .iter()
        .filter_map(|x| x.as_str().map(str::to_string).or_else(|| x.as_u64().map(|n| n.to_string())))
        .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
        .collect();
    (!set.is_empty()).then_some(set)
}

fn save_account_snapshot(data_dir: &Path, account_id: &str, apps: &HashSet<String>) -> Result<(), String> {
    if account_id.is_empty() {
        return Err("Missing Steam account ID.".into());
    }
    let path = snapshot_path(data_dir);
    let mut map: Map<String, Value> = fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let mut sorted: Vec<String> = apps.iter().cloned().collect();
    sorted.sort();
    map.insert(account_id.to_string(), json!(sorted));
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    fs::write(&path, Value::Object(map).to_string()).map_err(|e| format!("Could not save Steam library snapshot: {e}"))
}

pub fn owned_not_installed_for(
    steam_path: &str,
    target_account: Option<&str>,
    filter_subs: bool,
    snapshot_mine: Option<&HashSet<String>>,
    web_mine: Option<&HashSet<String>>,
    web_others: Option<&HashSet<String>>,
    installed: &HashSet<String>,
    exclude: impl Fn(&str, &str) -> bool,
) -> Result<Vec<Owned>, String> {
    let mut owned: HashSet<u32> = HashSet::new();
    let mut others: HashSet<String> = HashSet::new();

    if let Some(snap) = snapshot_mine {
        // Strict authoritative allowlist captured cleanly for this Steam account + its Steam Family.
        for s in snap {
            if let Ok(n) = s.parse::<u32>() {
                owned.insert(n);
            }
        }
        if let Some(wm) = web_mine {
            for s in wm {
                if let Ok(n) = s.parse::<u32>() {
                    owned.insert(n);
                }
            }
        }
    } else {
        let cache = Path::new(steam_path).join("appcache");
        let pk = fs::read(cache.join("packageinfo.vdf")).map_err(|e| e.to_string())?;
        for (id, apps) in read_packages(&pk, filter_subs)? {
            if id != 0 {
                owned.extend(apps);
            }
        }
        if let Some(wm) = web_mine {
            for s in wm {
                if let Ok(n) = s.parse::<u32>() {
                    owned.insert(n);
                }
            }
        }

        let (fallback_active, count) = steam_accounts(steam_path);
        let active = target_account.map(str::to_string).or(fallback_active);
        let mut mine: HashSet<String> = HashSet::new();
        if let Some(ref a) = active {
            mine.extend(account_known_apps(steam_path, a));
        }
        if let Some(wm) = web_mine {
            mine.extend(wm.iter().cloned());
        }

        if let Some(ref active_acc) = active {
            if count > 1 || target_account.is_some() {
                for d in fs::read_dir(Path::new(steam_path).join("userdata"))
                    .map(|rd| rd.flatten().filter_map(|e| e.file_name().into_string().ok()).collect::<Vec<_>>())
                    .unwrap_or_default()
                {
                    if d == *active_acc || !d.chars().all(|c| c.is_ascii_digit()) || d.is_empty() {
                        continue;
                    }
                    for id in account_known_apps(steam_path, &d) {
                        if !mine.contains(&id) {
                            others.insert(id);
                        }
                    }
                }
                if let Some(wo) = web_others {
                    for id in wo {
                        if !mine.contains(id) {
                            others.insert(id.clone());
                        }
                    }
                }
            }
        }
    }

    let mut out: Vec<(u32, Owned)> = Vec::new();
    read_apps(steam_path, &owned, &mut |id, a| {
        let c = &a["common"];
        let kind = crate::util::js_str(&c["type"]).to_lowercase();
        let name = match &c["name"] {
            Value::String(s) if !s.is_empty() => s.clone(),
            _ => return,
        };
        if kind != "game" && kind != "demo" {
            return;
        }
        if crate::util::truthy(&c["oslist"]) && !crate::util::js_str(&c["oslist"]).to_lowercase().contains("windows") {
            return;
        }
        let sid = id.to_string();
        if installed.contains(&sid) || NOT_GAMES.is_match(&name) || exclude(&sid, &name) || others.contains(&sid) {
            return;
        }
        out.push((id, Owned { appid: sid, name }));
    })?;
    Ok(out.into_iter().map(|(_, o)| o).collect())
}

#[allow(dead_code)]
pub fn owned_not_installed(steam_path: &str, installed: &HashSet<String>, exclude: impl Fn(&str, &str) -> bool) -> Result<Vec<Owned>, String> {
    owned_not_installed_for(steam_path, None, true, None, None, None, installed, exclude)
}

/* Smart Auto-Steam Account Switch --------------------------------------- */

static SWITCHING_STEAM: AtomicBool = AtomicBool::new(false);

fn is_steam_running() -> bool {
    crate::winapi::processes().iter().any(|(_, _, n)| n.eq_ignore_ascii_case("steam.exe"))
}

fn update_loginusers_most_recent(steam_path: &str, target_id64: &str) {
    let path = Path::new(steam_path).join("config").join("loginusers.vdf");
    let Ok(raw) = fs::read_to_string(&path) else { return };
    let mut out_lines: Vec<String> = Vec::with_capacity(raw.lines().count());
    let mut depth: i32 = 0;
    let mut current_uid: Option<String> = None;
    let mut pending_uid: Option<String> = None;
    let uid_re = Regex::new(r#"^\s*"(7656119\d{10})"\s*$"#).unwrap();
    let mr_re = Regex::new(r#"^(\s*"MostRecent"\s*")([^"]*)(".*)$"#).unwrap();

    for line in raw.lines() {
        let trimmed = line.trim();
        if depth == 1 {
            if let Some(c) = uid_re.captures(line) {
                pending_uid = Some(c[1].to_string());
            }
        }
        if trimmed == "{" {
            depth += 1;
            if depth == 2 && pending_uid.is_some() {
                current_uid = pending_uid.take();
            }
            out_lines.push(line.to_string());
            continue;
        }
        if trimmed == "}" {
            if depth == 2 {
                current_uid = None;
            }
            depth = (depth - 1).max(0);
            out_lines.push(line.to_string());
            continue;
        }
        if depth == 2 {
            if let Some(ref uid) = current_uid {
                if let Some(c) = mr_re.captures(line) {
                    let val = if uid == target_id64 { "1" } else { "0" };
                    out_lines.push(format!("{}{val}{}", &c[1], &c[3]));
                    continue;
                }
            }
        }
        out_lines.push(line.to_string());
    }
    let joined = out_lines.join("\n") + if raw.ends_with('\n') { "\n" } else { "" };
    let _ = fs::write(&path, joined);
}

fn set_steam_autologin_reg(account_name: &str, remember: bool) -> Result<(), String> {
    use winreg::{enums::*, RegKey};
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let key = hkcu
        .open_subkey_with_flags(r"Software\Valve\Steam", KEY_SET_VALUE)
        .map_err(|e| format!("Could not open Steam registry key: {e}"))?;
    key.set_value("AutoLoginUser", &account_name)
        .map_err(|e| format!("Could not update AutoLoginUser: {e}"))?;
    if remember {
        let _ = key.set_value("RememberPassword", &1u32);
    }
    Ok(())
}

/// Quietly switch the Windows Steam client to `target_steam_id64` in the background.
/// Never interrupts an active game or active Steam download, and is a no-op if Steam is
/// already signed into that account.
pub async fn switch_steam_account(app: &AppHandle, target_steam_id64: &str) -> Result<Value, String> {
    let sid64 = target_steam_id64.trim().to_string();
    if sid64.len() != 17 || !sid64.chars().all(|c| c.is_ascii_digit()) {
        return Err("Invalid Steam ID.".into());
    }
    let Some(steam_path) = crate::scanner::find_steam_path_cached().await else {
        return Err("Steam was not found on this PC.".into());
    };
    let sp_c = steam_path.clone();
    let accounts = tauri::async_runtime::spawn_blocking(move || list_steam_accounts(&sp_c))
        .await
        .unwrap_or_default();
    let Some(target) = accounts.iter().find(|a| a["steamId64"].as_str() == Some(sid64.as_str())).cloned() else {
        return Err("That Steam account has not signed in on this PC yet.".into());
    };
    let account_id = target["accountId"].as_str().unwrap_or("").to_string();
    let account_name = target["accountName"].as_str().unwrap_or("").to_string();
    let persona = target["persona"].as_str().unwrap_or("").to_string();
    let remember = target["rememberPassword"] == true;
    if account_name.is_empty() {
        return Err("Missing Steam account username.".into());
    }

    // Already active in Steam? Zero restart needed.
    if target["activeInSteam"] == true {
        return Ok(json!({ "switched": false, "reason": "already-active", "persona": persona, "steamId64": sid64 }));
    }

    // Protect running games.
    let running = crate::launcher(app).monitor.list();
    if running.as_array().is_some_and(|a| !a.is_empty()) {
        let res = json!({ "switched": false, "reason": "game-running", "persona": persona, "steamId64": sid64 });
        crate::util::send(app, "steam:account-switched", res.clone());
        return Ok(res);
    }

    // Protect active Steam downloads.
    let dl_state = crate::steamdownloads::public_state(app);
    let dl_busy = dl_state["items"].as_array().is_some_and(|arr| {
        arr.iter().any(|it| {
            matches!(it["status"].as_str().unwrap_or(""), "downloading" | "updating" | "installing" | "verifying")
        })
    });
    if dl_busy {
        let res = json!({ "switched": false, "reason": "download-active", "persona": persona, "steamId64": sid64 });
        crate::util::send(app, "steam:account-switched", res.clone());
        return Ok(res);
    }

    if SWITCHING_STEAM.swap(true, Ordering::SeqCst) {
        return Ok(json!({ "switched": false, "reason": "busy", "persona": persona, "steamId64": sid64 }));
    }

    let sp2 = steam_path.clone();
    let sid2 = sid64.clone();
    let acc_id2 = account_id.clone();
    let acc_name2 = account_name.clone();
    let switch_res = tauri::async_runtime::spawn_blocking(move || -> Result<bool, String> {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let steam_exe = PathBuf::from(&sp2).join("steam.exe");
        if !steam_exe.is_file() {
            return Err("steam.exe not found.".into());
        }
        if is_steam_running() {
            let _ = std::process::Command::new(&steam_exe)
                .arg("-shutdown")
                .creation_flags(CREATE_NO_WINDOW)
                .spawn();
            for _ in 0..40 {
                std::thread::sleep(Duration::from_millis(500));
                if !is_steam_running() {
                    std::thread::sleep(Duration::from_millis(350));
                    break;
                }
            }
            if is_steam_running() {
                return Err("Steam did not close in time.".into());
            }
        }
        set_steam_autologin_reg(&acc_name2, remember)?;
        update_loginusers_most_recent(&sp2, &sid2);

        let mut cmd = std::process::Command::new(&steam_exe);
        if remember {
            cmd.arg("-silent");
        }
        cmd.creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("Failed to start Steam: {e}"))?;

        // Wait up to 18s for Steam to log into the target account (when password is remembered)
        if remember {
            for _ in 0..36 {
                std::thread::sleep(Duration::from_millis(500));
                let (cur, _) = steam_accounts(&sp2);
                if cur.as_deref() == Some(acc_id2.as_str()) {
                    std::thread::sleep(Duration::from_millis(1200));
                    break;
                }
            }
        }
        Ok(true)
    })
    .await
    .map_err(|e| e.to_string())
    .and_then(|r| r);

    SWITCHING_STEAM.store(false, Ordering::SeqCst);

    match switch_res {
        Ok(_) => {
            let res = json!({
                "switched": true,
                "reason": if remember { "ok" } else { "needs-login" },
                "persona": persona,
                "steamId64": sid64,
                "accountId": account_id,
            });
            crate::util::send(app, "steam:account-switched", res.clone());
            // Refresh library/friends/trophies quietly once Steam has settled on the new account
            let app_c = app.clone();
            tauri::async_runtime::spawn(async move {
                crate::achievements::clear_account_cache(&app_c);
                crate::library::scan(&app_c, true).await;
                crate::steamfriends::reload_for_profile(&app_c).await;
            });
            Ok(res)
        }
        Err(e) => {
            let res = json!({ "switched": false, "reason": "error", "error": e, "persona": persona, "steamId64": sid64 });
            crate::util::send(app, "steam:account-switched", res);
            Err(e)
        }
    }
}

/// What installing a game needs: its install folder and sizes (Windows, public branch).
pub fn app_details(steam_path: &str, appid: &str) -> Option<Value> {
    let id: u32 = appid.parse().ok()?;
    let mut found: Option<Value> = None;
    let _ = read_apps(steam_path, &HashSet::from([id]), &mut |_, a| found = Some(a));
    let found = found?;
    let c = &found["common"];
    let (mut size, mut download) = (0f64, 0f64);
    if let Some(depots) = found["depots"].as_object() {
        for (id, d) in depots {
            if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) || !d.is_object() {
                continue;
            }
            if crate::util::truthy(&d["dlcappid"]) || crate::util::truthy(&d["depotfromapp"]) || crate::util::truthy(&d["sharedinstall"]) {
                continue; // DLC, redistributables
            }
            let os = &d["config"]["oslist"];
            if crate::util::truthy(os) && !crate::util::js_str(os).to_lowercase().contains("windows") {
                continue;
            }
            let m = &d["manifests"]["public"];
            if !m.is_object() {
                continue;
            }
            size += crate::util::num(&m["size"]);
            download += crate::util::num(&m["download"]);
        }
    }
    let name = c["name"].as_str().unwrap_or("").to_string();
    let installdir = found["config"]["installdir"].as_str().filter(|s| !s.is_empty()).map(str::to_string).unwrap_or_else(|| name.clone());
    Some(json!({ "name": name, "installdir": installdir, "size": size, "download": download }))
}


fn wait_for_fresh_packageinfo(pkg_path: &Path, filter_subs: bool, max_wait_ms: u64) -> Option<HashSet<String>> {
    let steps = (max_wait_ms / 500).max(1);
    let mut prev_len: u64 = 0;
    let mut stable: u32 = 0;
    for _ in 0..steps {
        std::thread::sleep(Duration::from_millis(500));
        let Ok(meta) = fs::metadata(pkg_path) else {
            prev_len = 0;
            stable = 0;
            continue;
        };
        let len = meta.len();
        if len < 256 {
            continue;
        }
        if len == prev_len {
            stable += 1;
        } else {
            prev_len = len;
            stable = 0;
        }
        if stable >= 3 {
            if let Ok(buf) = fs::read(pkg_path) {
                if let Ok(pkgs) = read_packages(&buf, filter_subs) {
                    let mut apps = HashSet::new();
                    for (pid, list) in pkgs {
                        if pid != 0 {
                            for aid in list {
                                apps.insert(aid.to_string());
                            }
                        }
                    }
                    if !apps.is_empty() {
                        return Some(apps);
                    }
                }
            }
        }
    }
    None
}

/// Cleanly rebuilds Steam's local `appcache\packageinfo.vdf` while signed into the active
/// profile's Steam account so expired subscriptions (EA Play) and other accounts/families
/// are completely eliminated, and saves an authoritative per-account snapshot.
pub async fn sync_account_library(app: &AppHandle, target_steam_id64: Option<&str>) -> Result<Value, String> {
    let Some(steam_path) = crate::scanner::find_steam_path_cached().await else {
        return Err("Steam was not found on this PC.".into());
    };

    // Protect running games & active Steam downloads.
    let running = crate::launcher(app).monitor.list();
    if running.as_array().is_some_and(|a| !a.is_empty()) {
        return Err("Close the running game before syncing your Steam library.".into());
    }
    let dl_state = crate::steamdownloads::public_state(app);
    let dl_busy = dl_state["items"].as_array().is_some_and(|arr| {
        arr.iter().any(|it| {
            matches!(it["status"].as_str().unwrap_or(""), "downloading" | "updating" | "installing" | "verifying")
        })
    });
    if dl_busy {
        return Err("Wait for Steam downloads to finish before syncing.".into());
    }

    if SWITCHING_STEAM.swap(true, Ordering::SeqCst) {
        return Err("Steam is already switching or syncing. Please wait a moment.".into());
    }

    let filter_subs = crate::setting(app, "filterSteamSubs") != Value::Bool(false);
    let profile_acc = profile_account_id(app);
    let req_sid64 = target_steam_id64
        .map(str::trim)
        .filter(|s| s.len() == 17 && s.chars().all(|c| c.is_ascii_digit()))
        .map(str::to_string)
        .or_else(|| profile_acc.as_deref().and_then(steam64_from_account_id));

    let data_dir = crate::launcher(app).dirs.data.clone();
    let sp_c = steam_path.clone();
    let sync_res = tauri::async_runtime::spawn_blocking(move || -> Result<(String, String, HashSet<String>), String> {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let accounts = list_steam_accounts(&sp_c);
        let picked = if let Some(ref s64) = req_sid64 {
            accounts.iter().find(|a| a["steamId64"].as_str() == Some(s64.as_str())).cloned()
        } else {
            accounts.iter().find(|a| a["activeInSteam"] == true).cloned().or_else(|| accounts.first().cloned())
        };
        let Some(target) = picked else {
            return Err("Sign in to Steam once on this PC first.".into());
        };
        let sid64 = target["steamId64"].as_str().unwrap_or("").to_string();
        let acc_id = target["accountId"].as_str().unwrap_or("").to_string();
        let acc_name = target["accountName"].as_str().unwrap_or("").to_string();
        let persona = target["persona"].as_str().unwrap_or("").to_string();
        let remember = target["rememberPassword"] == true;
        if acc_id.is_empty() || acc_name.is_empty() {
            return Err("Could not read Steam account details from loginusers.vdf.".into());
        }

        let steam_exe = PathBuf::from(&sp_c).join("steam.exe");
        if !steam_exe.is_file() {
            return Err("steam.exe not found.".into());
        }

        // 1. Cleanly close Steam so packageinfo.vdf is unlocked.
        if is_steam_running() {
            let _ = std::process::Command::new(&steam_exe)
                .arg("-shutdown")
                .creation_flags(CREATE_NO_WINDOW)
                .spawn();
            for _ in 0..44 {
                std::thread::sleep(Duration::from_millis(500));
                if !is_steam_running() {
                    std::thread::sleep(Duration::from_millis(400));
                    break;
                }
            }
            if is_steam_running() {
                return Err("Steam did not close in time. Close Steam manually and try again.".into());
            }
        }

        // 2. Safely back up old packageinfo.vdf (never lose it if offline/error).
        let pkg_path = PathBuf::from(&sp_c).join("appcache").join("packageinfo.vdf");
        let bak_path = PathBuf::from(&sp_c).join("appcache").join("packageinfo.vdf.ps5bak");
        let had_bak = if pkg_path.is_file() {
            let _ = fs::remove_file(&bak_path);
            fs::rename(&pkg_path, &bak_path).is_ok()
        } else {
            false
        };

        let restore_bak = || {
            if had_bak && !pkg_path.is_file() && bak_path.is_file() {
                let _ = fs::rename(&bak_path, &pkg_path);
            }
        };

        // 3. Point Steam at the target account and start silently.
        if let Err(e) = set_steam_autologin_reg(&acc_name, remember) {
            restore_bak();
            return Err(e);
        }
        update_loginusers_most_recent(&sp_c, &sid64);

        let mut cmd = std::process::Command::new(&steam_exe);
        if remember {
            cmd.arg("-silent");
        }
        if let Err(e) = cmd.creation_flags(CREATE_NO_WINDOW).spawn() {
            restore_bak();
            return Err(format!("Failed to start Steam: {e}"));
        }

        // 4. Wait for Steam to sign into the target account.
        for _ in 0..48 {
            std::thread::sleep(Duration::from_millis(500));
            let (cur, _) = steam_accounts(&sp_c);
            if cur.as_deref() == Some(acc_id.as_str()) {
                break;
            }
        }

        // 5. Wait for Steam to write a fresh packageinfo.vdf to disk.
        let mut fresh_apps = wait_for_fresh_packageinfo(&pkg_path, filter_subs, 18_000);

        // If Steam hasn't flushed packageinfo.vdf to disk yet, a quick shutdown forces a flush.
        if fresh_apps.is_none() && is_steam_running() {
            let _ = std::process::Command::new(&steam_exe)
                .arg("-shutdown")
                .creation_flags(CREATE_NO_WINDOW)
                .spawn();
            for _ in 0..36 {
                std::thread::sleep(Duration::from_millis(500));
                if !is_steam_running() {
                    std::thread::sleep(Duration::from_millis(350));
                    break;
                }
            }
            if let Ok(buf) = fs::read(&pkg_path) {
                if let Ok(pkgs) = read_packages(&buf, filter_subs) {
                    let mut apps = HashSet::new();
                    for (pid, list) in pkgs {
                        if pid != 0 {
                            for aid in list {
                                apps.insert(aid.to_string());
                            }
                        }
                    }
                    if !apps.is_empty() {
                        fresh_apps = Some(apps);
                    }
                }
            }
            let _ = std::process::Command::new(&steam_exe)
                .arg("-silent")
                .creation_flags(CREATE_NO_WINDOW)
                .spawn();
        }

        match fresh_apps {
            Some(apps) => {
                let _ = fs::remove_file(&bak_path);
                save_account_snapshot(&data_dir, &acc_id, &apps)?;
                Ok((acc_id, persona, apps))
            }
            None => {
                restore_bak();
                Err("Steam did not regenerate packageinfo.vdf in time. Make sure Steam is online and signed in, then try again.".into())
            }
        }
    })
    .await
    .map_err(|e| e.to_string())
    .and_then(|r| r);

    SWITCHING_STEAM.store(false, Ordering::SeqCst);

    let (acc_id, persona, apps) = sync_res?;
    crate::achievements::clear_account_cache(app);
    crate::library::scan(app, true).await;
    crate::steamfriends::reload_for_profile(app).await;
    let out = json!({
        "ok": true,
        "accountId": acc_id,
        "persona": persona,
        "count": apps.len(),
    });
    crate::util::send(app, "steam:library-synced", out.clone());
    Ok(out)
}
