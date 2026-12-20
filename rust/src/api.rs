//! InnerTube, the JSON API behind music.youtube.com and the YouTube apps.

use crate::auth::Auth;
use serde_json::{Value, json};
use std::time::Duration;

pub const MUSIC: &str = "https://music.youtube.com";
pub const WWW: &str = "https://www.youtube.com";
const MUSIC_CLIENT_VERSION: &str = "1.20260707.12.00";
const UA: &str = "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0";

/// search `params` for the Songs filter (what ytmusicapi sends for filter="songs").
const SONGS_FILTER: &str = "EgWKAQIIAWoMEA4QChADEAQQCRAF";

pub type Result<T> = std::result::Result<T, String>;

pub struct Client {
    pub agent: ureq::Agent,
    pub auth: Auth,
}

#[derive(Debug, Clone)]
pub struct Track {
    pub video_id: String,
    pub title: String,
    pub artist: String,
    pub duration: String,
}

impl Client {
    pub fn new(auth: Auth) -> Client {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            .http_status_as_error(false)
            .build()
            .into();
        Client { agent, auth }
    }

    /// GET returning the body as text.
    pub fn get_text(&self, url: &str) -> Result<String> {
        let mut r = self.agent.get(url).header("User-Agent", UA).call().map_err(|e| format!("GET {url}: {e}"))?;
        let status = r.status().as_u16();
        let body = r.body_mut().with_config().limit(32 << 20).read_to_string().map_err(|e| e.to_string())?;
        if status != 200 {
            return Err(format!("GET {url}: HTTP {status}"));
        }
        Ok(body)
    }

    /// POST an InnerTube request. `origin` picks the host and the SAPISIDHASH origin;
    /// `headers` carries client-specific ones (User-Agent, X-YouTube-Client-*).
    pub fn innertube(&self, origin: &str, endpoint: &str, body: &Value, headers: &[(&str, &str)], with_auth: bool) -> Result<Value> {
        let url = format!("{origin}/youtubei/v1/{endpoint}?prettyPrint=false");
        let mut req = self
            .agent
            .post(&url)
            .header("Content-Type", "application/json")
            .header("Origin", origin)
            .header("X-Origin", origin)
            .header("Referer", &format!("{origin}/"));
        let mut has_ua = false;
        for (k, v) in headers {
            has_ua |= k.eq_ignore_ascii_case("user-agent");
            req = req.header(*k, *v);
        }
        if !has_ua {
            req = req.header("User-Agent", UA);
        }
        if with_auth && self.auth.signed_in() {
            req = req
                .header("Cookie", &self.auth.cookie)
                .header("Authorization", &self.auth.authorization(origin).unwrap())
                .header("X-Goog-AuthUser", &self.auth.authuser);
        }
        let mut r = req.send(body.to_string()).map_err(|e| format!("POST {endpoint}: {e}"))?;
        let status = r.status().as_u16();
        let text = r.body_mut().with_config().limit(32 << 20).read_to_string().map_err(|e| e.to_string())?;
        if status != 200 {
            let msg: String = text.chars().take(300).collect();
            return Err(format!("POST {endpoint}: HTTP {status}: {msg}"));
        }
        serde_json::from_str(&text).map_err(|e| format!("{endpoint}: bad JSON: {e}"))
    }

    fn music_context() -> Value {
        json!({ "client": { "clientName": "WEB_REMIX", "clientVersion": MUSIC_CLIENT_VERSION, "hl": "en", "gl": "US" } })
    }

    /// Songs matching `query`, in YouTube Music's order.
    pub fn search_songs(&self, query: &str) -> Result<Vec<Track>> {
        let body = json!({ "context": Self::music_context(), "query": query, "params": SONGS_FILTER });
        let v = self.innertube(MUSIC, "search", &body, &[], true)?;
        let mut items = Vec::new();
        find_key(&v, "musicResponsiveListItemRenderer", &mut items);
        Ok(items.into_iter().filter_map(parse_list_item).collect())
    }
}

/// Every value under `key`, anywhere in the tree (InnerTube nests results deeply
/// and the nesting changes; the item renderers themselves are stable).
pub fn find_key<'a>(v: &'a Value, key: &str, out: &mut Vec<&'a Value>) {
    match v {
        Value::Object(m) => {
            for (k, x) in m {
                if k == key {
                    out.push(x);
                } else {
                    find_key(x, key, out);
                }
            }
        }
        Value::Array(a) => a.iter().for_each(|x| find_key(x, key, out)),
        _ => {}
    }
}

fn runs_text(v: &Value) -> String {
    v["text"]["runs"].as_array().map(|r| r.iter().filter_map(|x| x["text"].as_str()).collect()).unwrap_or_default()
}

/// A song row: column 0 is the title, column 1 "Artist • Album • 3:32".
fn parse_list_item(item: &Value) -> Option<Track> {
    let cols = item["flexColumns"].as_array()?;
    let col = |i: usize| cols.get(i).map(|c| &c["musicResponsiveListItemFlexColumnRenderer"]);
    let video_id = item["playlistItemData"]["videoId"]
        .as_str()
        .or_else(|| col(0)?["text"]["runs"][0]["navigationEndpoint"]["watchEndpoint"]["videoId"].as_str())?
        .to_string();
    let title = runs_text(col(0)?);
    let meta = col(1).map(runs_text).unwrap_or_default();
    let parts: Vec<&str> = meta.split(" • ").collect();
    let duration = parts.iter().rev().find(|p| p.contains(':') && p.chars().all(|c| c.is_ascii_digit() || c == ':')).unwrap_or(&"").to_string();
    // Songs rows start "Song • Artist • ..." in unfiltered search; skip that label.
    let artist = parts.iter().find(|p| **p != "Song").unwrap_or(&"").to_string();
    Some(Track { video_id, title, artist, duration })
}
