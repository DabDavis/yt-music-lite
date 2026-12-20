//! The player behind the UI: the queue, playback, and the network work,
//! none of which blocks the caller.
//!
//! The UI calls the command methods (play, next, search, radio, ...) and
//! `poll()` once a frame; network work runs on threads and comes back
//! through a channel that `poll()` drains. While a track plays, the next one
//! is resolved and its download started, so it starts at once: this hides
//! the pre-roll ad wait (the URL refuses for ~5 s after the player request)
//! for every track but the first.

use crate::api::{Account, Client, Track};
use crate::player::Player;
use crate::source::HttpSource;
use crate::stream::{self, AudioFormat, Timings};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

/// Radio tops the queue up when fewer than this many tracks are left.
const RADIO_LOW: usize = 3;
/// A prepared stream older than this is resolved again (URLs last ~6 h).
const PREPARED_MAX_AGE: Duration = Duration::from_secs(3600);

/// A track's stream, resolved and downloading.
struct Prepared {
    fmt: AudioFormat,
    src: HttpSource,
    at: Instant,
}

enum Msg {
    /// (account generation, video id, stream)
    Resolved(u64, String, Result<Prepared, String>),
    /// (accounts, switch to the first Premium one)
    Accounts(Vec<Account>, bool),
    Results(String, Result<Vec<Track>, String>),
    /// (seed video id, start playing the seed, tracks)
    Radio(String, bool, Result<Vec<Track>, String>),
}

const LIKED: &str = "Liked songs";
const HOME: &str = "Listen again";

pub struct Engine {
    client: Arc<Client>,
    pub queue: Vec<Track>,
    /// Index into `queue` of the track playing (or being started).
    pub current: Option<usize>,
    player: Option<Player>,
    /// The playing track's stream, kept (it shares the download buffer) so
    /// going back to it, or replaying it, starts at once.
    playing: Option<(String, Prepared)>,
    /// The track `current` is waiting on to start: its stream is resolving.
    want: Option<String>,
    duration: Option<f64>,
    prepared: HashMap<String, Prepared>,
    resolving: HashSet<String>,
    /// Keep the queue topped up from radio seeded by its last track.
    pub auto_radio: bool,
    radio_pending: bool,
    /// The last search or library listing.
    pub results: Vec<Track>,
    pub results_title: String,
    /// A one-line message for the user (what happened, what failed).
    pub status: String,
    volume: f32,
    paused: bool,
    /// The accounts the cookies reach (empty until listed).
    pub accounts: Vec<Account>,
    /// Bumped at an account switch: streams resolved before it are dropped
    /// (a stream URL belongs to the account that asked for it).
    generation: u64,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

impl Engine {
    pub fn new(client: Client) -> Engine {
        let (tx, rx) = channel();
        Engine {
            client: Arc::new(client),
            queue: Vec::new(),
            current: None,
            player: None,
            playing: None,
            want: None,
            duration: None,
            prepared: HashMap::new(),
            resolving: HashSet::new(),
            auto_radio: true,
            radio_pending: false,
            results: Vec::new(),
            results_title: String::new(),
            status: String::new(),
            volume: 0.7,
            paused: false,
            accounts: Vec::new(),
            generation: 0,
            tx,
            rx,
        }
    }

    pub fn signed_in(&self) -> bool {
        self.client.auth.signed_in()
    }

    /// The account in use (X-Goog-AuthUser index).
    pub fn account(&self) -> u32 {
        self.client.auth.authuser.parse().unwrap_or(0)
    }

    /// Lists the accounts in the background; with `pick_premium`, switches
    /// to the first Premium account if the one in use is not Premium.
    pub fn load_accounts(&mut self, pick_premium: bool) {
        if !self.signed_in() {
            return;
        }
        let c = self.client.clone();
        self.spawn(move || Msg::Accounts(c.accounts(), pick_premium));
    }

    /// Signs in afresh (new cookies from `ytm --login` or the sign-in window):
    /// lists the accounts again and picks the Premium one.
    pub fn set_auth(&mut self, auth: crate::auth::Auth) {
        self.client = Arc::new(Client::new(auth));
        self.generation += 1;
        self.prepared.clear();
        self.resolving.clear();
        self.accounts.clear();
        self.load_accounts(true);
    }

    /// Acts as another of the signed-in accounts from now on, and remembers
    /// the choice. The track playing carries on; what comes next is resolved
    /// again for the new account.
    pub fn set_account(&mut self, index: u32) {
        if index == self.account() {
            return;
        }
        self.client = Arc::new(self.client.with_account(index));
        self.generation += 1;
        self.prepared.clear();
        self.resolving.clear();
        crate::auth::save_account(index);
        let name = self.accounts.iter().find(|a| a.index == index).map_or(format!("account {index}"), |a| a.name.clone());
        if self.showing_home() {
            self.listen_again();
        }
        self.status = format!("Using {name}");
    }

    /// Nothing listed yet, or the home list (whose account just changed).
    fn showing_home(&self) -> bool {
        self.results_title.is_empty() || self.results_title == HOME
    }

    /// The home list: YouTube Music's "Listen again".
    pub fn listen_again(&mut self) {
        self.library(HOME, |c| c.listen_again(100));
    }

    // --- what the UI shows ------------------------------------------------

    pub fn now_playing(&self) -> Option<&Track> {
        self.queue.get(self.current?)
    }
    /// Seconds into the current track.
    pub fn position(&self) -> f64 {
        self.player.as_ref().map_or(0.0, |p| p.position())
    }
    pub fn duration(&self) -> Option<f64> {
        self.duration
    }
    pub fn paused(&self) -> bool {
        self.paused
    }
    pub fn volume(&self) -> f32 {
        self.volume
    }
    /// The current track is resolving or buffering, not yet sounding.
    pub fn loading(&self) -> bool {
        self.want.is_some() || self.player.as_ref().is_some_and(|p| p.position() == 0.0 && !self.paused)
    }

    // --- commands ---------------------------------------------------------

    pub fn play_index(&mut self, i: usize) {
        let Some(t) = self.queue.get(i) else { return };
        let id = t.video_id.clone();
        self.current = Some(i);
        self.player = None; // stops the old track
        if let Some((old, p)) = self.playing.take() {
            self.prepared.insert(old, p);
        }
        self.duration = None;
        self.paused = false;
        let fresh = self.prepared.get(&id).is_some_and(|p| p.at.elapsed() < PREPARED_MAX_AGE);
        if !fresh {
            self.prepared.remove(&id);
        }
        match self.prepared.remove(&id) {
            Some(p) => self.start(p),
            None => {
                self.want = Some(id.clone());
                self.resolve(&id);
            }
        }
    }

    pub fn next(&mut self) {
        match self.current {
            Some(i) if i + 1 < self.queue.len() => self.play_index(i + 1),
            _ => {
                self.player = None;
                self.want = None;
                self.status = "End of queue".into();
            }
        }
    }

    /// Back a track, or to the start of this one if it has played a while.
    pub fn prev(&mut self) {
        if self.position() > 3.0 {
            self.seek_to(0.0);
        } else if let Some(i) = self.current.filter(|&i| i > 0) {
            self.play_index(i - 1);
        }
    }

    pub fn toggle_pause(&mut self) {
        self.paused = !self.paused;
        if let Some(p) = &self.player {
            p.set_paused(self.paused);
        }
    }

    pub fn seek_to(&mut self, secs: f64) {
        let max = self.duration.map_or(f64::MAX, |d| (d - 1.0).max(0.0));
        if let Some(p) = &self.player {
            p.seek(secs.clamp(0.0, max));
        }
    }

    pub fn seek_by(&mut self, delta: f64) {
        self.seek_to(self.position() + delta);
    }

    pub fn set_volume(&mut self, v: f32) {
        self.volume = v.clamp(0.0, 1.5);
        if let Some(p) = &self.player {
            p.set_volume(self.volume);
        }
    }

    /// Appends tracks; `play` starts the first of them.
    pub fn enqueue(&mut self, tracks: Vec<Track>, play: bool) {
        let start = self.queue.len();
        let n = tracks.len();
        self.queue.extend(tracks);
        if play && n > 0 {
            self.play_index(start);
        } else if self.current.is_none() && n > 0 && self.player.is_none() && self.want.is_none() {
            self.play_index(start);
        }
    }

    /// Removes a queue entry, keeping the current track playing.
    pub fn remove(&mut self, i: usize) {
        if i >= self.queue.len() {
            return;
        }
        if self.current == Some(i) {
            self.queue.remove(i);
            if i < self.queue.len() {
                self.play_index(i);
            } else {
                self.current = None;
                self.player = None;
                self.want = None;
            }
            return;
        }
        self.queue.remove(i);
        if let Some(c) = self.current.filter(|&c| c > i) {
            self.current = Some(c - 1);
        }
    }

    /// Empties the queue except for the track playing.
    pub fn clear(&mut self) {
        match self.current.and_then(|c| self.queue.get(c).cloned()) {
            Some(t) => {
                self.queue = vec![t];
                self.current = Some(0);
            }
            None => self.queue.clear(),
        }
    }

    /// Queues a radio station from `track` and plays the track.
    pub fn start_radio(&mut self, track: Track) {
        self.status = format!("Starting radio from {}…", track.title);
        self.spawn_radio(track.video_id, true);
    }

    pub fn search(&mut self, query: &str) {
        self.status = format!("Searching “{query}”…");
        let (c, q) = (self.client.clone(), query.to_string());
        self.spawn(move || Msg::Results(format!("Search: {q}"), c.search_songs(&q)));
    }

    pub fn history(&mut self) {
        self.library("History", |c| c.history());
    }

    pub fn liked(&mut self) {
        self.library(LIKED, |c| c.liked(500));
    }

    fn library(&mut self, title: &str, f: fn(&Client) -> Result<Vec<Track>, String>) {
        if !self.signed_in() {
            self.status = "Not signed in: use Sign in (bottom right), or run  ytm --login".into();
            return;
        }
        self.status = format!("Loading {}…", title.to_lowercase());
        let (c, title) = (self.client.clone(), title.to_string());
        self.spawn(move || Msg::Results(title, f(&c)));
    }

    // --- the loop ---------------------------------------------------------

    /// Call often (each frame): takes in finished network work, moves to the
    /// next track at the end of one, prefetches, tops up radio.
    pub fn poll(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Resolved(generation, _, _) if generation != self.generation => {}
                Msg::Accounts(list, pick_premium) => {
                    self.accounts = list;
                    let current_premium = self.accounts.iter().any(|a| a.index == self.account() && a.premium);
                    let mut switched = false;
                    if pick_premium && !current_premium {
                        if let Some(a) = self.accounts.iter().find(|a| a.premium) {
                            let (i, name) = (a.index, a.name.clone());
                            self.set_account(i);
                            self.status = format!("Using your Premium account, {name}");
                            switched = true;
                        }
                    }
                    // The home screen: the account's "Listen again", once
                    // the account is settled (set_account reloads them itself).
                    if !switched && self.showing_home() {
                        self.listen_again();
                    }
                }
                Msg::Resolved(_, id, r) => {
                    self.resolving.remove(&id);
                    match r {
                        Ok(p) if self.want.as_deref() == Some(id.as_str()) => self.start(p),
                        Ok(p) => {
                            self.prepared.insert(id, p);
                        }
                        Err(e) => {
                            if self.want.as_deref() == Some(id.as_str()) {
                                self.want = None;
                                self.status = format!("Can't play that track: {e}");
                                // Skip it rather than stop the music.
                                self.next();
                            }
                        }
                    }
                }
                Msg::Results(title, r) => match r {
                    Ok(tracks) => {
                        self.status = format!("{}: {} tracks", title, tracks.len());
                        self.results = tracks;
                        self.results_title = title;
                    }
                    Err(e) => self.status = format!("{title} failed: {e}"),
                },
                Msg::Radio(seed, play, r) => {
                    self.radio_pending = false;
                    match r {
                        Ok(tracks) => self.add_radio(&seed, play, tracks),
                        Err(e) => self.status = format!("Radio failed: {e}"),
                    }
                }
            }
        }

        if let Some(p) = &self.player {
            if let Some(e) = p.error() {
                self.status = format!("Playback failed: {e}");
                self.next();
            } else if p.finished() {
                self.next();
            }
        }

        // Prefetch the next track once this one is sounding.
        if let (Some(i), Some(p)) = (self.current, &self.player) {
            if p.position() > 0.5 {
                if let Some(next) = self.queue.get(i + 1) {
                    let id = next.video_id.clone();
                    if !self.prepared.contains_key(&id) && !self.resolving.contains(&id) {
                        self.resolve(&id);
                    }
                }
            }
        }

        // Radio top-up.
        if self.auto_radio && !self.radio_pending {
            let left = self.current.map_or(self.queue.len(), |c| self.queue.len() - c - 1);
            if left < RADIO_LOW {
                if let Some(seed) = self.queue.last().map(|t| t.video_id.clone()) {
                    self.spawn_radio(seed, false);
                }
            }
        }

        // Drop prepared streams for tracks no longer just ahead.
        if self.prepared.len() > 2 {
            let keep: HashSet<String> = self.current.into_iter().flat_map(|c| c.saturating_sub(1)..c + 3).filter_map(|i| self.queue.get(i)).map(|t| t.video_id.clone()).collect();
            self.prepared.retain(|id, _| keep.contains(id));
        }
    }

    fn start(&mut self, p: Prepared) {
        self.want = None;
        self.duration = p.fmt.duration_ms.map(|d| d as f64 / 1000.0);
        let keep = Prepared { fmt: p.fmt.clone(), src: p.src.reopen(), at: p.at };
        if let Some(id) = self.now_playing().map(|t| t.video_id.clone()) {
            self.playing = Some((id, keep));
        }
        match Player::start(p.src) {
            Ok(player) => {
                player.set_volume(self.volume);
                player.set_paused(self.paused);
                self.player = Some(player);
            }
            Err(e) => self.status = format!("Audio output failed: {e}"),
        }
    }

    fn add_radio(&mut self, seed: &str, play: bool, tracks: Vec<Track>) {
        // Skip what the queue already has, by video id and by song: radio
        // offers other uploads of the same song (remaster, video, single)
        // under other ids, and each top-up is a new station.
        let mut ids: HashSet<String> = self.queue.iter().map(|t| t.video_id.clone()).collect();
        let mut songs: HashSet<String> = self.queue.iter().map(|t| t.song_key()).collect();
        let mut fresh = |t: &Track| ids.insert(t.video_id.clone()) & songs.insert(t.song_key());
        if play {
            // Seed first (radio usually returns it first anyway), then the station.
            let seed_track = tracks
                .iter()
                .find(|t| t.video_id == seed)
                .cloned()
                .or_else(|| self.results.iter().find(|t| t.video_id == seed).cloned());
            let mut list: Vec<Track> = Vec::new();
            if let Some(t) = seed_track {
                fresh(&t);
                list.push(t);
            }
            list.extend(tracks.into_iter().filter(|t| t.video_id != seed && fresh(t)));
            self.status = format!("Radio: {} tracks queued", list.len());
            self.enqueue(list, true);
        } else {
            let new: Vec<Track> = tracks.into_iter().filter(|t| fresh(t)).take(20).collect();
            if new.is_empty() {
                // Nothing new from this seed; stop asking until the queue changes.
                self.auto_radio = false;
                self.status = "Radio found nothing new; auto-radio off".into();
            }
            self.queue.extend(new);
        }
    }

    fn spawn_radio(&mut self, seed: String, play: bool) {
        self.radio_pending = true;
        let c = self.client.clone();
        self.spawn(move || {
            let r = c.radio(&seed);
            Msg::Radio(seed, play, r)
        });
    }

    fn resolve(&mut self, id: &str) {
        self.resolving.insert(id.to_string());
        let (c, id, generation) = (self.client.clone(), id.to_string(), self.generation);
        self.spawn(move || {
            let r = prepare(&c, &id);
            Msg::Resolved(generation, id, r)
        });
    }

    fn spawn(&self, f: impl FnOnce() -> Msg + Send + 'static) {
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(f());
        });
    }
}

/// Resolves a track's AAC stream and starts its download.
fn prepare(c: &Client, video_id: &str) -> Result<Prepared, String> {
    let route = if c.auth.signed_in() { stream::tv() } else { stream::visionos() };
    let formats = stream::audio_formats(c, &route, video_id, &mut Timings::default())?;
    // AAC in mp4 is what symphonia decodes (the webm formats are Opus).
    let fmt = formats
        .iter()
        .find(|f| f.itag == 140)
        .or_else(|| formats.iter().find(|f| f.mime.starts_with("audio/mp4")))
        .ok_or("no AAC stream")?
        .clone();
    let src = HttpSource::open(c.agent.clone(), fmt.url.clone(), fmt.content_length, fmt.available_at)?;
    Ok(Prepared { fmt, src, at: Instant::now() })
}
