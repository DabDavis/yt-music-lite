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

#[derive(Clone)]
pub struct Client {
    pub agent: ureq::Agent,
    pub auth: Auth,
}

impl Track {
    /// What makes two uploads "the same song": the title without version
    /// tags ("(Remastered 2006)", "[Official Video]", "(feat. X)",
    /// "- Live at ...") and the first artist, both folded to lowercase
    /// letters and digits. Radio often offers several uploads of one song.
    pub fn song_key(&self) -> String {
        format!("{}|{}", base_title(&self.title), fold(self.artist.split([',', '&']).next().unwrap_or("")))
    }
}

fn fold(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// The title with bracketed parts, a " - ..." suffix and "feat./ft." credits removed.
fn base_title(title: &str) -> String {
    let mut out = String::new();
    let mut depth = 0i32;
    for c in title.chars() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = (depth - 1).max(0),
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    let lower = out.to_lowercase();
    let mut cut = lower.len();
    for sep in [" - ", " – ", " — ", " feat. ", " feat ", " ft. ", " featuring "] {
        if let Some(i) = lower.find(sep) {
            // Keep the part before; a title that *starts* with a dash keeps it all.
            if i > 0 {
                cut = cut.min(i);
            }
        }
    }
    // Version words left bare at the end: "I'm Different Explicit",
    // "Teardrop Official Video".
    const TAGS: [&str; 14] =
        ["explicit", "clean", "official", "video", "audio", "lyrics", "lyric", "visualizer", "hd", "hq", "4k", "remastered", "remaster", "version"];
    let mut words: Vec<&str> = lower[..cut].split_whitespace().collect();
    while words.len() > 1 && words.last().is_some_and(|w| TAGS.contains(&fold(w).as_str())) {
        words.pop();
    }
    let base = fold(&words.join(" "));
    if base.is_empty() { fold(title) } else { base }
}

/// A Google account the cookies can act as (a browser can be signed in to
/// several; X-Goog-AuthUser picks one).
#[derive(Debug, Clone)]
pub struct Account {
    /// The X-Goog-AuthUser index.
    pub index: u32,
    pub name: String,
    pub handle: String,
    pub email: String,
    pub premium: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Track {
    pub video_id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    /// "3:32", as YouTube shows it ("" if not given).
    pub duration: String,
    /// The largest thumbnail's URL ("" if none).
    pub thumb: String,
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

    /// The same cookies, acting as account `index`.
    pub fn with_account(&self, index: u32) -> Client {
        let mut c = self.clone();
        c.auth.authuser = index.to_string();
        c
    }

    /// Who this client is signed in as (None: no account at this index).
    /// Premium is read off the account menu: every other account gets a
    /// "Get Music Premium" entry there.
    pub fn account(&self) -> Result<Option<Account>> {
        let v = self.innertube(MUSIC, "account/account_menu", &json!({ "context": Self::music_context() }), &[], true)?;
        let mut hdr = Vec::new();
        find_key(&v, "activeAccountHeaderRenderer", &mut hdr);
        let Some(h) = hdr.first() else { return Ok(None) };
        let text = |k: &str| -> String {
            h[k]["runs"].as_array().map(|r| r.iter().filter_map(|x| x["text"].as_str()).collect()).or_else(|| h[k]["simpleText"].as_str().map(String::from)).unwrap_or_default()
        };
        let name = text("accountName");
        if name.is_empty() {
            return Ok(None);
        }
        let mut texts = Vec::new();
        find_key(&v, "text", &mut texts);
        let upsell = texts.iter().filter_map(|t| t.as_str()).any(|t| t.contains("Get Music Premium"));
        Ok(Some(Account {
            index: self.auth.authuser.parse().unwrap_or(0),
            name,
            handle: text("channelHandle"),
            email: text("email"),
            premium: !upsell,
        }))
    }

    /// Every account the cookies reach, probing X-Goog-AuthUser 0..8 at once.
    pub fn accounts(&self) -> Vec<Account> {
        let handles: Vec<_> = (0..8u32)
            .map(|n| {
                let c = self.with_account(n);
                std::thread::spawn(move || c.account().ok().flatten())
            })
            .collect();
        handles.into_iter().filter_map(|h| h.join().ok().flatten()).collect()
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

    /// A radio station seeded by a track (about 50 tracks, the seed first),
    /// as music.youtube.com's "Start radio" (ytmusicapi's get_watch_playlist(radio=True)).
    pub fn radio(&self, video_id: &str) -> Result<Vec<Track>> {
        let body = json!({
            "context": Self::music_context(),
            "enablePersistentPlaylistPanel": true,
            "isAudioOnly": true,
            "tunerSettingValue": "AUTOMIX_SETTING_NORMAL",
            "videoId": video_id,
            "playlistId": format!("RDAMVM{video_id}"),
            "params": "wAEB",
        });
        let v = self.innertube(MUSIC, "next", &body, &[], true)?;
        let mut items = Vec::new();
        find_key(&v, "playlistPanelVideoRenderer", &mut items);
        Ok(items.into_iter().filter_map(parse_panel_item).collect())
    }

    /// Recently played (signed in).
    pub fn history(&self) -> Result<Vec<Track>> {
        self.browse_tracks("FEmusic_history", 1000)
    }

    /// "Listen again" from YouTube Music's home page: the songs it picks
    /// from what you play most, recently, in its order, then the songs of
    /// the playlists and mixes in it (its "Replay Mix": your most played),
    /// each song once. Albums and artists there are skipped. With no
    /// "Listen again" (too little listening yet): the history.
    pub fn listen_again(&self, limit: usize) -> Result<Vec<Track>> {
        let home = self.innertube(MUSIC, "browse", &json!({ "context": Self::music_context(), "browseId": "FEmusic_home" }), &[], true)?;
        let mut shelves = Vec::new();
        find_key(&home, "musicCarouselShelfRenderer", &mut shelves);
        let shelf = shelves
            .into_iter()
            .find(|s| runs_text(&s["header"]["musicCarouselShelfBasicHeaderRenderer"]["title"]) == "Listen again");
        let Some(shelf) = shelf else {
            return self.history().map(|mut h| {
                h.truncate(limit);
                h
            });
        };
        let mut songs = Vec::new();
        let mut playlists = Vec::new();
        for item in shelf["contents"].as_array().into_iter().flatten() {
            let it = &item["musicTwoRowItemRenderer"];
            let nav = &it["navigationEndpoint"];
            if let Some(id) = nav["watchEndpoint"]["videoId"].as_str() {
                // Subtitle: "Song • Artist[, Artist]".
                let sub = runs_text(&it["subtitle"]);
                let artist = sub.split_once(" • ").map_or(sub.as_str(), |(_, a)| a).to_string();
                let mut thumbs = Vec::new();
                find_key(&it["thumbnailRenderer"], "thumbnails", &mut thumbs);
                let thumb = thumbs.first().and_then(|t| t.as_array()?.last()?["url"].as_str()).unwrap_or("").to_string();
                songs.push(Track { video_id: id.to_string(), title: runs_text(&it["title"]), artist, thumb, ..Default::default() });
            } else if let Some(id) = nav["browseEndpoint"]["browseId"].as_str() {
                let page = nav["browseEndpoint"]["browseEndpointContextSupportedConfigs"]["browseEndpointContextMusicConfig"]["pageType"].as_str();
                if page == Some("MUSIC_PAGE_TYPE_PLAYLIST") {
                    playlists.push(id.to_string());
                }
            }
        }
        let mut seen: std::collections::HashSet<String> = songs.iter().map(|t| t.video_id.clone()).collect();
        for id in playlists {
            if songs.len() >= limit {
                break;
            }
            if let Ok(tracks) = self.browse_tracks(&id, limit) {
                songs.extend(tracks.into_iter().filter(|t| seen.insert(t.video_id.clone())));
            }
        }
        songs.truncate(limit);
        Ok(songs)
    }

    /// The "Liked Music" playlist (signed in), up to `limit` tracks.
    pub fn liked(&self, limit: usize) -> Result<Vec<Track>> {
        self.browse_tracks("VLLM", limit)
    }

    /// The song rows of a browse page, following continuations up to `limit`.
    pub fn browse_tracks(&self, browse_id: &str, limit: usize) -> Result<Vec<Track>> {
        let mut out = Vec::new();
        let mut v = self.innertube(MUSIC, "browse", &json!({ "context": Self::music_context(), "browseId": browse_id }), &[], true)?;
        loop {
            let mut items = Vec::new();
            find_key(&v, "musicResponsiveListItemRenderer", &mut items);
            out.extend(items.into_iter().filter_map(parse_list_item));
            if out.len() >= limit {
                out.truncate(limit);
                break;
            }
            // Long playlists end in a continuation item holding the next page's token.
            let mut conts = Vec::new();
            find_key(&v, "continuationCommand", &mut conts);
            let Some(token) = conts.first().and_then(|c| c["token"].as_str()) else { break };
            let body = json!({ "context": Self::music_context(), "continuation": token });
            v = self.innertube(MUSIC, "browse", &body, &[], true)?;
        }
        Ok(out)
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

fn page_type(run: &Value) -> &str {
    run["navigationEndpoint"]["browseEndpoint"]["browseEndpointContextSupportedConfigs"]["browseEndpointContextMusicConfig"]["pageType"]
        .as_str()
        .unwrap_or("")
}

fn is_duration(s: &str) -> bool {
    s.contains(':') && s.chars().all(|c| c.is_ascii_digit() || c == ':')
}

/// Artist(s), album and a duration from a byline's runs ("Artist • Album • 1987"
/// or "Artist • 16M views • 3:12"). Runs that link to artist/album pages say what
/// they are; without links, the first part is taken as the artist.
fn byline(runs: &[Value]) -> (String, String, String) {
    let artists: Vec<&str> = runs.iter().filter(|r| page_type(r) == "MUSIC_PAGE_TYPE_ARTIST").filter_map(|r| r["text"].as_str()).collect();
    let album = runs.iter().find(|r| page_type(r) == "MUSIC_PAGE_TYPE_ALBUM").and_then(|r| r["text"].as_str()).unwrap_or("");
    let text: String = runs.iter().filter_map(|r| r["text"].as_str()).collect();
    let parts: Vec<&str> = text.split(" • ").collect();
    let duration = parts.iter().rev().find(|p| is_duration(p)).unwrap_or(&"").to_string();
    let artist = if artists.is_empty() {
        // Unfiltered search rows start "Song • Artist • ..."; skip that label.
        parts.iter().find(|p| **p != "Song" && **p != "Video").unwrap_or(&"").to_string()
    } else {
        artists.join(", ")
    };
    (artist, album.to_string(), duration)
}

fn last_thumb(thumbs: &Value) -> String {
    thumbs.as_array().and_then(|t| t.last()).and_then(|t| t["url"].as_str()).unwrap_or("").to_string()
}

/// A song row (search, history, playlists): column 0 the title, column 1 the
/// byline; the duration in a fixed column or the byline.
fn parse_list_item(item: &Value) -> Option<Track> {
    let cols = item["flexColumns"].as_array()?;
    let col = |i: usize| cols.get(i).map(|c| &c["musicResponsiveListItemFlexColumnRenderer"]);
    let video_id = item["playlistItemData"]["videoId"]
        .as_str()
        .or_else(|| col(0)?["text"]["runs"][0]["navigationEndpoint"]["watchEndpoint"]["videoId"].as_str())?
        .to_string();
    let title = runs_text(col(0)?);
    let empty = Vec::new();
    let runs = col(1).and_then(|c| c["text"]["runs"].as_array()).unwrap_or(&empty);
    let (artist, album, mut duration) = byline(runs);
    if let Some(fixed) = item["fixedColumns"][0]["musicResponsiveListItemFixedColumnRenderer"]["text"]["runs"][0]["text"].as_str() {
        if is_duration(fixed) {
            duration = fixed.to_string();
        }
    }
    let thumb = last_thumb(&item["thumbnail"]["musicThumbnailRenderer"]["thumbnail"]["thumbnails"]);
    Some(Track { video_id, title, artist, album, duration, thumb })
}

/// A radio/queue row (playlistPanelVideoRenderer).
fn parse_panel_item(item: &Value) -> Option<Track> {
    let video_id = item["videoId"].as_str()?.to_string();
    let title: String = item["title"]["runs"].as_array()?.iter().filter_map(|r| r["text"].as_str()).collect();
    let empty = Vec::new();
    let (artist, album, _) = byline(item["longBylineText"]["runs"].as_array().unwrap_or(&empty));
    let duration = item["lengthText"]["runs"][0]["text"].as_str().unwrap_or("").to_string();
    let thumb = last_thumb(&item["thumbnail"]["thumbnails"]);
    Some(Track { video_id, title, artist, album, duration, thumb })
}

#[cfg(test)]
mod tests {
    use super::Track;

    fn key(title: &str, artist: &str) -> String {
        Track { title: title.into(), artist: artist.into(), ..Default::default() }.song_key()
    }

    #[test]
    fn versions_of_one_song_match() {
        let k = key("Teardrop", "Massive Attack");
        for (t, a) in [
            ("Teardrop (feat. Elizabeth Fraser)", "Massive Attack"),
            ("Teardrop [Official Video]", "Massive Attack"),
            ("Teardrop - Remastered 2019", "Massive Attack, Elizabeth Fraser"),
            ("TEARDROP (Live)", "Massive Attack & Elizabeth Fraser"),
            ("Teardrop feat. Elizabeth Fraser", "Massive Attack"),
            ("Teardrop Explicit", "Massive Attack"),
            ("Teardrop Official Video HD", "Massive Attack"),
        ] {
            assert_eq!(key(t, a), k, "{t} / {a}");
        }
    }

    #[test]
    fn different_songs_differ() {
        // Same title, other artist (a cover, or another song).
        assert_ne!(key("Roads", "Portishead"), key("Roads", "J.Ryder"));
        assert_ne!(key("Sour Times", "Portishead"), key("Sour Sour Times", "Portishead"));
        // A title that is all brackets or starts with a dash is kept whole.
        assert_ne!(key("(Exchange)", "Massive Attack"), key("(Unfinished Sympathy)", "Massive Attack"));
        assert_ne!(key("- Part 1", "X"), key("- Part 2", "X"));
        // A one-word title that is a tag word stays itself.
        assert_ne!(key("Clean", "Taylor Swift"), key("Video", "Taylor Swift"));
    }
}
