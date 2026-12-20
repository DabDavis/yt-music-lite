//! A playable audio URL for a video id.
//!
//! Two routes, the ones yt-dlp uses by default:
//! - signed in: the TV client (`tv_downgraded`) with cookies. Its URLs carry an
//!   `n` challenge and often a signature, answered by the player JS (jsc.rs).
//! - signed out: the visionOS client, whose URLs need no JS at all.

use crate::api::{Client, Result, WWW};
use crate::jsc;
use serde_json::{Value, json};

#[derive(Debug, Clone)]
pub struct AudioFormat {
    pub itag: u64,
    pub mime: String,
    pub bitrate: u64,
    /// Bytes, when the response gives it (it does for adaptive formats).
    pub content_length: Option<u64>,
    pub sample_rate: Option<u32>,
    pub duration_ms: Option<u64>,
    /// Unix seconds before which the URL answers 403: the client is meant to
    /// play a pre-roll ad first (yt-dlp waits it out the same way).
    pub available_at: u64,
    pub url: String,
}

pub struct Route {
    pub name: &'static str,
    client: Value,
    client_id: &'static str,
    user_agent: &'static str,
    signed_in: bool,
    needs_js: bool,
}

pub fn tv() -> Route {
    Route {
        name: "tv_downgraded (signed in, JS challenges)",
        client: json!({ "clientName": "TVHTML5", "clientVersion": "5.20260707",
                        "userAgent": "Mozilla/5.0 (ChromiumStylePlatform) Cobalt/Version", "hl": "en", "gl": "US" }),
        client_id: "7",
        user_agent: "Mozilla/5.0 (ChromiumStylePlatform) Cobalt/Version",
        signed_in: true,
        needs_js: true,
    }
}

pub fn visionos() -> Route {
    const UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15";
    Route {
        name: "visionos (signed out, no JS)",
        client: json!({ "clientName": "VISIONOS", "clientVersion": "1.02", "deviceMake": "Apple",
                        "deviceModel": "RealityDevice17,1", "userAgent": UA, "osName": "visionOS",
                        "osVersion": "26.5.23O471", "hl": "en", "gl": "US" }),
        client_id: "101",
        user_agent: UA,
        signed_in: false,
        needs_js: false,
    }
}

/// Seconds of pre-roll ads in a player response: each ad's skip time if it
/// has one, else its length. (yt-dlp's _get_available_at_timestamp.)
fn preroll_wait(v: &Value) -> f64 {
    let mut ads = Vec::new();
    for p in v["adPlacements"].as_array().into_iter().flatten() {
        let r = &p["adPlacementRenderer"];
        if r["config"]["adPlacementConfig"]["kind"] == "AD_PLACEMENT_KIND_START" {
            crate::api::find_key(&r["renderer"], "instreamVideoAdRenderer", &mut ads);
        }
    }
    for slot in v["adSlots"].as_array().into_iter().flatten() {
        let r = &slot["adSlotRenderer"];
        if r["adSlotMetadata"]["triggerEvent"] == "SLOT_TRIGGER_EVENT_BEFORE_CONTENT" {
            crate::api::find_key(&r["fulfillmentContent"], "instreamVideoAdRenderer", &mut ads);
        }
    }
    let mut wait = 0.0;
    for ad in ads {
        if let Some(ms) = ad["skipOffsetMilliseconds"].as_f64() {
            wait += ms / 1000.0;
        } else if let Some(len) = ad["playerVars"].as_str().and_then(|pv| {
            parse_query(pv).into_iter().find(|(k, _)| k == "length_seconds").and_then(|(_, v)| v.parse::<f64>().ok())
        }) {
            wait += len;
        }
    }
    wait
}

/// The player JS a TV-client URL's challenges belong to, with what is worth
/// keeping between runs in the cache dir: its signature timestamp, and the
/// solver's preprocessed player (0.5 s to solve against, versus 10 s for the
/// full 3 MB player). The player id changes about weekly.
struct PlayerJs {
    id: String,
    full: Option<String>,
}

impl PlayerJs {
    fn current(c: &Client) -> Result<PlayerJs> {
        Ok(PlayerJs { id: player_id(c)?, full: None })
    }

    // The TV client's STS carries the "001" suffix: the tcl player variant.
    fn full(&mut self, c: &Client) -> Result<&str> {
        if self.full.is_none() {
            let url = format!("{WWW}/s/player/{}/player_ias_tcl.vflset/en_US/base.js", self.id);
            self.full = Some(c.get_text(&url)?);
        }
        Ok(self.full.as_deref().unwrap())
    }

    fn sts(&mut self, c: &Client) -> Result<u64> {
        let key = format!("{}-tcl.sts", self.id);
        if let Some(sts) = cache::read(&key).and_then(|s| s.trim().parse().ok()) {
            return Ok(sts);
        }
        let sts = signature_timestamp(self.full(c)?).ok_or("no signatureTimestamp in player JS")?;
        cache::write(&key, &sts.to_string());
        Ok(sts)
    }

    fn solve(&mut self, c: &Client, n: &[String], sig: &[String]) -> Result<jsc::Solved> {
        let key = format!("{}-tcl.ejs-{}.pre.js", self.id, jsc::EJS_VERSION);
        if let Some(pre) = cache::read(&key) {
            match jsc::solve_preprocessed(&pre, n, sig) {
                Ok(s) => return Ok(s),
                Err(e) => eprintln!("cached preprocessed player failed ({e}); solving from the full player"),
            }
        }
        let (s, pre) = jsc::solve_player(self.full(c)?, n, sig)?;
        if !pre.is_empty() {
            cache::write(&key, &pre);
        }
        Ok(s)
    }
}

/// Small files in the cache dir: ~/.cache/ytm on Linux ($XDG_CACHE_HOME),
/// %LOCALAPPDATA%\\ytm on Windows, ~/Library/Caches/ytm on macOS.
/// Failures only cost speed.
pub mod cache {
    use std::path::PathBuf;

    pub fn dir() -> Option<PathBuf> {
        if let Some(d) = crate::auth::DIRS.get() {
            return Some(d.1.clone());
        }
        Some(dirs::cache_dir()?.join("ytm"))
    }

    pub fn read(name: &str) -> Option<String> {
        std::fs::read_to_string(dir()?.join(name)).ok()
    }

    pub fn write(name: &str, data: &str) {
        let Some(d) = dir() else { return };
        let _ = std::fs::create_dir_all(&d);
        // Write then rename, so a crash never leaves half a file to be trusted.
        let tmp = d.join(format!(".{name}.{}", std::process::id()));
        if std::fs::write(&tmp, data).is_ok() {
            let _ = std::fs::rename(&tmp, d.join(name));
        }
    }
}

/// What a run took, for the test's report.
#[derive(Debug, Default)]
pub struct Timings {
    pub player_js_ms: u128,
    pub player_api_ms: u128,
    pub solve_ms: u128,
}

/// The current player id (8 hex digits) from the iframe API loader.
fn player_id(c: &Client) -> Result<String> {
    let s = c.get_text(&format!("{WWW}/iframe_api"))?.replace('\\', "");
    let i = s.find("/s/player/").ok_or("no player id in iframe_api")? + "/s/player/".len();
    let id: String = s[i..].chars().take_while(|c| c.is_ascii_hexdigit()).collect();
    if id.len() != 8 {
        return Err(format!("odd player id {id:?}"));
    }
    Ok(id)
}

/// `signatureTimestamp: 20xxx` (or `sts:`) in the player JS.
fn signature_timestamp(js: &str) -> Option<u64> {
    for key in ["signatureTimestamp", "sts"] {
        let mut from = 0;
        while let Some(i) = js[from..].find(key) {
            let rest = js[from + i + key.len()..].trim_start();
            if let Some(rest) = rest.strip_prefix(':') {
                let digits: String = rest.trim_start().chars().take_while(|c| c.is_ascii_digit()).collect();
                if (5..=8).contains(&digits.len()) {
                    return digits.parse().ok();
                }
            }
            from += i + key.len();
        }
    }
    None
}

pub fn audio_formats(c: &Client, route: &Route, video_id: &str, t: &mut Timings) -> Result<Vec<AudioFormat>> {
    if route.signed_in && !c.auth.signed_in() {
        return Err("this route needs cookies (sign in first)".into());
    }
    let mut player_js: Option<PlayerJs> = None;
    let mut body = json!({
        "context": { "client": route.client },
        "videoId": video_id,
        "contentCheckOk": true,
        "racyCheckOk": true,
    });
    if route.needs_js {
        let t0 = std::time::Instant::now();
        let mut p = PlayerJs::current(c)?;
        let sts = p.sts(c)?;
        t.player_js_ms = t0.elapsed().as_millis();
        body["playbackContext"] = json!({ "contentPlaybackContext": {
            "html5Preference": "HTML5_PREF_WANTS", "signatureTimestamp": sts } });
        player_js = Some(p);
    }

    let t0 = std::time::Instant::now();
    let headers = [
        ("User-Agent", route.user_agent),
        ("X-YouTube-Client-Name", route.client_id),
        ("X-YouTube-Client-Version", route.client["clientVersion"].as_str().unwrap()),
    ];
    let v = c.innertube(WWW, "player", &body, &headers, route.signed_in)?;
    t.player_api_ms = t0.elapsed().as_millis();
    let status = v["playabilityStatus"]["status"].as_str().unwrap_or("?");
    if status != "OK" {
        return Err(format!("not playable: {status}: {}", v["playabilityStatus"]["reason"].as_str().unwrap_or("")));
    }

    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
    let wait = preroll_wait(&v);
    let available_at = if wait > 0.0 { (now + wait).ceil() as u64 } else { 0 };

    // (format, url or None, signature challenge or None, sp)
    let mut raw = Vec::new();
    for f in v["streamingData"]["adaptiveFormats"].as_array().into_iter().flatten() {
        let mime = f["mimeType"].as_str().unwrap_or("");
        if !mime.starts_with("audio/") {
            continue;
        }
        let fmt = AudioFormat {
            itag: f["itag"].as_u64().unwrap_or(0),
            mime: mime.to_string(),
            bitrate: f["bitrate"].as_u64().unwrap_or(0),
            content_length: f["contentLength"].as_str().and_then(|x| x.parse().ok()),
            sample_rate: f["audioSampleRate"].as_str().and_then(|x| x.parse().ok()),
            duration_ms: f["approxDurationMs"].as_str().and_then(|x| x.parse().ok()),
            available_at,
            url: String::new(),
        };
        if let Some(u) = f["url"].as_str() {
            raw.push((fmt, u.to_string(), None, String::new()));
        } else if let Some(sc) = f["signatureCipher"].as_str() {
            let q = parse_query(sc);
            let get = |k: &str| q.iter().find(|(a, _)| a == k).map(|(_, b)| b.clone());
            let (Some(u), Some(s)) = (get("url"), get("s")) else { continue };
            raw.push((fmt, u, Some(s), get("sp").unwrap_or_else(|| "signature".into())));
        }
    }
    if raw.is_empty() {
        return Err("no audio formats in the player response".into());
    }

    // Answer every challenge in one solver run.
    let mut n_ch: Vec<String> = raw.iter().filter_map(|(_, u, _, _)| query_get(u, "n")).collect();
    let mut s_ch: Vec<String> = raw.iter().filter_map(|(_, _, s, _)| s.clone()).collect();
    n_ch.sort();
    n_ch.dedup();
    s_ch.sort();
    s_ch.dedup();
    let solved = if n_ch.is_empty() && s_ch.is_empty() {
        jsc::Solved::default()
    } else {
        let p = player_js.as_mut().ok_or("URLs carry JS challenges but this route has no player JS")?;
        let t0 = std::time::Instant::now();
        let s = p.solve(c, &n_ch, &s_ch)?;
        t.solve_ms = t0.elapsed().as_millis();
        s
    };

    let mut out = Vec::new();
    for (mut fmt, mut url, s, sp) in raw {
        if let Some(n) = query_get(&url, "n") {
            let ans = solved.n.get(&n).ok_or("n challenge not solved")?;
            url = query_set(&url, "n", ans);
        }
        if let Some(s) = s {
            let ans = solved.sig.get(&s).ok_or("signature not solved")?;
            url = format!("{url}&{sp}={}", pct_encode(ans));
        }
        fmt.url = url;
        out.push(fmt);
    }
    out.sort_by(|a, b| b.bitrate.cmp(&a.bitrate));
    Ok(out)
}

// --- query strings -------------------------------------------------------

fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                let hex = |c: u8| (c as char).to_digit(16);
                match (hex(b[i + 1]), hex(b[i + 2])) {
                    (Some(h), Some(l)) => {
                        out.push((h * 16 + l) as u8);
                        i += 2;
                    }
                    _ => out.push(b'%'),
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn pct_encode(s: &str) -> String {
    s.bytes()
        .map(|c| match c {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (c as char).to_string(),
            _ => format!("%{c:02X}"),
        })
        .collect()
}

fn parse_query(q: &str) -> Vec<(String, String)> {
    q.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (pct_decode(k), pct_decode(v))
        })
        .collect()
}

fn query_get(url: &str, key: &str) -> Option<String> {
    let q = url.split_once('?')?.1;
    parse_query(q).into_iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn query_set(url: &str, key: &str, value: &str) -> String {
    let Some((base, q)) = url.split_once('?') else { return url.to_string() };
    let parts: Vec<String> = q
        .split('&')
        .map(|p| match p.split_once('=') {
            Some((k, _)) if k == key => format!("{k}={}", pct_encode(value)),
            _ => p.to_string(),
        })
        .collect();
    format!("{base}?{}", parts.join("&"))
}
