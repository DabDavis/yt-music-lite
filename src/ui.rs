//! The ytm window (egui on wgpu), shared by the desktop program and the
//! Android app.
//!
//! Desktop: two panes side by side, and the same keys as the terminal
//! version when the search box is not focused: / search · A listen again ·
//! L liked · H history · Enter play · a add · r radio · space pause · n/p
//! next/prev · ←/→ seek 10 s · +/- volume · Tab switch pane · d remove ·
//! c clear · R auto-radio. Mouse: click selects, double-click plays,
//! right-click for a menu.
//!
//! Phone ([`Platform::mobile`]): one pane at a time with tabs, taller rows,
//! tap plays, long-press for the menu.
//!
//! The player engine is shared ([`engine`]) and polled by its own timer, so
//! songs move on while no window is drawn (Android with the screen off).

use crate::api::{Client, Track};
use crate::engine::Engine;
use eframe::egui::{self, Align, Align2, Color32, FontId, Key, Rect, RichText, Sense, TextureHandle, Vec2};
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

const ROW_H: f32 = 22.0;
const ROW_H_MOBILE: f32 = 54.0;
const ART: f32 = 88.0;
const ACCENT: Color32 = Color32::from_rgb(0xff, 0x45, 0x45);

// --- the shared engine ---------------------------------------------------------

pub type Shared = Arc<Mutex<Engine>>;

static ENGINE: OnceLock<Shared> = OnceLock::new();

/// The player engine: made on first use (by `make`), then the same one for
/// the life of the process (on Android it outlives the window). A timer
/// polls it so it advances while nothing is drawn.
pub fn engine(make: impl FnOnce() -> Engine) -> Shared {
    ENGINE
        .get_or_init(|| {
            let shared = Arc::new(Mutex::new(make()));
            let timer = shared.clone();
            std::thread::Builder::new()
                .name("ytm-engine".into())
                .spawn(move || {
                    loop {
                        std::thread::sleep(Duration::from_millis(200));
                        lock(&timer).poll();
                    }
                })
                .expect("engine timer");
            shared
        })
        .clone()
}

/// The engine, if it was made.
pub fn shared() -> Option<Shared> {
    ENGINE.get().cloned()
}

/// Locks the engine (a panic elsewhere doesn't take the music with it).
pub fn lock(e: &Shared) -> MutexGuard<'_, Engine> {
    e.lock().unwrap_or_else(|p| p.into_inner())
}

/// A new engine for the saved sign-in: lists the accounts (with
/// `pick_premium`, switching to the first Premium one).
pub fn new_engine(client: Client, pick_premium: bool) -> Engine {
    let mut e = Engine::new(client);
    e.load_accounts(pick_premium);
    e
}

// --- what differs per platform -------------------------------------------------

/// What the window asks of the system it runs on.
pub trait Platform {
    /// Phone layout: one pane at a time, taller rows, no keyboard shortcuts.
    fn mobile(&self) -> bool {
        false
    }
    /// Signs in its own way (Android: Google's page in a web view), the
    /// result coming through [`send`]. False: use the browser-cookie window.
    fn sign_in(&self) -> bool {
        false
    }
    /// Can sign in from a cookies.txt the user picks with the system's file
    /// picker (Android; the computer's sign-in window takes a dropped file).
    fn picks_cookies(&self) -> bool {
        false
    }
    /// Opens that picker; the result comes through [`send`].
    fn pick_cookies(&self) {}
    /// The system's Back (Android): leave ytm playing in the background.
    fn back(&self) {}
    /// Search is typed in a box of the system's (Android), not the field.
    fn system_keyboard(&self) -> bool {
        false
    }
    /// Opens that box; the answer comes through [`send`].
    fn ask_search(&self, _current: &str) -> bool {
        false
    }
    /// Something is playing, or not any more (Android: the media
    /// notification that keeps it playing in the background).
    fn playing(&self, _on: bool) {}
    /// The space the system's bars cover at the top and bottom, in points.
    fn insets(&self) -> (f32, f32) {
        (0.0, 0.0)
    }
    /// Where a downloaded update waits to be installed (Android, whose app
    /// can't replace itself); None: the program replaces itself.
    fn update_dir(&self) -> Option<std::path::PathBuf> {
        None
    }
    /// Hands a downloaded update to the system's installer (Android).
    fn install_update(&self, _path: &std::path::Path) {}
}

pub struct Desktop;
impl Platform for Desktop {
    /// `YTM_MOBILE=1` shows the phone layout (to try it on a computer).
    fn mobile(&self) -> bool {
        std::env::var_os("YTM_MOBILE").is_some_and(|v| v == "1")
    }
}

/// From the system to the window.
pub enum Inbound {
    Search(String),
    /// Sign-in finished: the message to show, or why it failed.
    SignedIn(Result<String, String>),
}

type Inbox = (Mutex<Sender<Inbound>>, Mutex<Receiver<Inbound>>);
static INBOX: OnceLock<Inbox> = OnceLock::new();

fn inbox() -> &'static Inbox {
    INBOX.get_or_init(|| {
        let (tx, rx) = channel();
        (Mutex::new(tx), Mutex::new(rx))
    })
}

/// Hands the window something from the system (any thread).
pub fn send(msg: Inbound) {
    let _ = inbox().0.lock().map(|tx| tx.send(msg));
}

// --- the window ----------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Pane {
    Results,
    Queue,
}

/// What to do with a row (from a key, a click or the menu).
enum Action {
    Play,
    Add,
    Radio,
    Remove,
}

pub struct App {
    engine: Shared,
    platform: Box<dyn Platform>,
    mobile: bool,
    query: String,
    /// The pane with the keyboard selection; on a phone, the pane shown.
    focus: Pane,
    sel: [usize; 2],
    /// Scroll the selection into view on the next frame (after keyboard moves).
    reveal: bool,
    focus_search: bool,
    /// The seek bar's value while it is being dragged.
    seek_drag: Option<f64>,
    art: ArtCache,
    /// The results last shown (title, count): new ones reset the selection.
    seen: (String, usize),
    was_playing: bool,
    /// The sign-in window: open, its browser profiles, a login in progress.
    login_open: bool,
    profiles: Vec<crate::login::Profile>,
    login_job: Option<Receiver<Result<String, String>>>,
    login_msg: String,
    /// The cookies.txt path typed into the sign-in window.
    import_path: String,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, engine: Shared, platform: Box<dyn Platform>) -> App {
        let ctx = &cc.egui_ctx;
        ctx.set_visuals(egui::Visuals::dark());
        let mobile = platform.mobile();
        let repaint = ctx.clone();
        crate::update::start(move || repaint.request_repaint(), platform.update_dir());
        let signed_in = {
            let mut e = lock(&engine);
            if e.status.is_empty() {
                e.status = match (e.signed_in(), mobile) {
                    (true, false) => "Signed in. Press / to search, A for listen again, L for liked songs.".into(),
                    (true, true) => "Signed in.".into(),
                    (false, false) => "Not signed in: use Sign in (bottom right). Press / to search.".into(),
                    (false, true) => "Not signed in.".into(),
                };
            }
            e.signed_in()
        };
        App {
            engine,
            platform,
            mobile,
            query: String::new(),
            focus: Pane::Results,
            sel: [0, 0],
            reveal: false,
            focus_search: !mobile,
            seek_drag: None,
            art: ArtCache::new(ctx.clone()),
            seen: (String::new(), 0),
            was_playing: false,
            // A phone shows its own sign-in button instead of this window.
            login_open: !signed_in && !mobile,
            profiles: if signed_in || mobile { Vec::new() } else { crate::login::profiles() },
            login_job: None,
            login_msg: String::new(),
            import_path: String::new(),
        }
    }

    fn pane_len(e: &Engine, p: Pane) -> usize {
        match p {
            Pane::Results => e.results.len(),
            Pane::Queue => e.queue.len(),
        }
    }

    fn act(&mut self, e: &mut Engine, pane: Pane, i: usize, a: Action) {
        let track = match pane {
            Pane::Results => e.results.get(i).cloned(),
            Pane::Queue => e.queue.get(i).cloned(),
        };
        let Some(t) = track else { return };
        match (pane, a) {
            (Pane::Results, Action::Play) => e.enqueue(vec![t], true),
            (Pane::Results, Action::Add) => {
                e.status = format!("Queued {}", t.title);
                e.enqueue(vec![t], false);
            }
            (Pane::Queue, Action::Play) => e.play_index(i),
            (_, Action::Radio) => e.start_radio(t),
            (Pane::Queue, Action::Remove) => {
                e.remove(i);
                self.sel[1] = self.sel[1].min(e.queue.len().saturating_sub(1));
            }
            _ => {}
        }
    }

    fn search(&mut self, e: &mut Engine, q: &str) {
        if q.trim().is_empty() {
            return;
        }
        self.query = q.trim().to_string();
        e.search(&self.query);
        self.focus = Pane::Results;
        self.sel[0] = 0;
    }

    /// The terminal version's keys, when no text field has focus.
    fn keys(&mut self, ctx: &egui::Context, e: &mut Engine) {
        if ctx.egui_wants_keyboard_input() || self.login_open {
            return;
        }
        let events = ctx.input(|i| i.events.clone());
        let p = self.focus;
        let pi = p as usize;
        let len = Self::pane_len(e, p);
        let moved = |sel: &mut usize, to: usize| {
            *sel = to.min(len.saturating_sub(1));
            true
        };
        for ev in events {
            match ev {
                egui::Event::Text(t) => match t.as_str() {
                    "/" => self.focus_search = true,
                    "A" => e.listen_again(),
                    "L" => e.liked(),
                    "H" => e.history(),
                    " " => e.toggle_pause(),
                    "n" => e.next(),
                    "p" => e.prev(),
                    "+" | "=" => e.set_volume(e.volume() + 0.05),
                    "-" => e.set_volume(e.volume() - 0.05),
                    "a" => self.act(e, p, self.sel[pi], Action::Add),
                    "r" => self.act(e, p, self.sel[pi], Action::Radio),
                    "d" => self.act(e, p, self.sel[pi], Action::Remove),
                    "c" => {
                        e.clear();
                        e.status = "Queue cleared".into();
                    }
                    "R" => {
                        e.auto_radio = !e.auto_radio;
                        e.status = format!("Auto-radio {}", if e.auto_radio { "on" } else { "off" });
                    }
                    _ => {}
                },
                egui::Event::Key { key, pressed: true, modifiers, .. } if modifiers.is_none() || modifiers.shift_only() => {
                    let s = &mut self.sel[pi];
                    self.reveal |= match key {
                        Key::ArrowDown => moved(s, *s + 1),
                        Key::ArrowUp => moved(s, s.saturating_sub(1)),
                        Key::PageDown => moved(s, *s + 15),
                        Key::PageUp => moved(s, s.saturating_sub(15)),
                        Key::Home => moved(s, 0),
                        Key::End => moved(s, usize::MAX),
                        _ => false,
                    };
                    match key {
                        Key::Enter => self.act(e, p, self.sel[pi], Action::Play),
                        Key::Delete => self.act(e, p, self.sel[pi], Action::Remove),
                        Key::ArrowLeft => e.seek_by(-10.0),
                        Key::ArrowRight => e.seek_by(10.0),
                        Key::Tab => {
                            self.focus = if p == Pane::Results { Pane::Queue } else { Pane::Results };
                            self.reveal = true;
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        // Tab would otherwise move egui's focus between widgets.
        ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Tab));
    }

    fn top_bar(&mut self, ui: &mut egui::Ui, e: &mut Engine) {
        ui.horizontal(|ui| {
            let r = ui.add(
                egui::TextEdit::singleline(&mut self.query)
                    .hint_text("Search songs   ( / )")
                    // Room for the buttons and the checkbox.
                    .desired_width((ui.available_width() - 470.0).clamp(110.0, 420.0)),
            );
            if self.focus_search {
                r.request_focus();
                self.focus_search = false;
            }
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                let q = self.query.clone();
                self.search(e, &q);
            }
            if r.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
                r.surrender_focus();
            }
            if ui.button("Listen again").on_hover_text("A").clicked() {
                e.listen_again();
            }
            if ui.button("Liked").on_hover_text("L").clicked() {
                e.liked();
            }
            if ui.button("History").on_hover_text("H").clicked() {
                e.history();
            }
            ui.checkbox(&mut e.auto_radio, "Auto-radio").on_hover_text("R: keep the queue topped up with radio");
        });
    }

    /// The phone's top: search, the library buttons, the pane tabs.
    fn top_bar_mobile(&mut self, ui: &mut egui::Ui, e: &mut Engine) {
        let w = ui.available_width();
        // The system keyboard where there is one (Android), else the field.
        if self.platform.system_keyboard() {
            let label = if self.query.is_empty() { "Search songs".to_string() } else { self.query.clone() };
            let b = egui::Button::new(RichText::new(label).color(Color32::GRAY).size(16.0)).min_size(Vec2::new(w, 40.0));
            if ui.add(b).clicked() {
                self.platform.ask_search(&self.query);
            }
        } else {
            let r = ui.add(egui::TextEdit::singleline(&mut self.query).hint_text("Search songs").desired_width(w).min_size(Vec2::new(w, 36.0)));
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                let q = self.query.clone();
                self.search(e, &q);
            }
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let bw = ((w - 16.0) / 3.0).max(60.0);
            for (label, which) in [("Listen again", 0), ("Liked", 1), ("History", 2)] {
                if ui.add(egui::Button::new(label).min_size(Vec2::new(bw, 36.0))).clicked() {
                    match which {
                        0 => e.listen_again(),
                        1 => e.liked(),
                        _ => e.history(),
                    }
                    self.focus = Pane::Results;
                }
            }
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let tw = (w - 8.0) / 2.0;
            let results = if e.results_title.is_empty() { "Songs".to_string() } else { e.results_title.clone() };
            for (pane, label) in [(Pane::Results, results), (Pane::Queue, format!("Queue ({})", e.queue.len()))] {
                let on = self.focus == pane;
                let text = RichText::new(label).size(15.0).color(if on { Color32::WHITE } else { Color32::GRAY });
                let r = ui.add(egui::Button::new(text).frame(false).min_size(Vec2::new(tw, 34.0)));
                if on {
                    ui.painter().hline(r.rect.x_range(), r.rect.bottom(), egui::Stroke::new(2.5, ACCENT));
                }
                if r.clicked() {
                    self.focus = pane;
                }
            }
        });
    }

    /// The Google account in use, and a dropdown of the others.
    fn account_menu(&mut self, ui: &mut egui::Ui, e: &mut Engine) {
        if !e.signed_in() {
            if ui.button(RichText::new("Sign in…").color(ACCENT)).clicked() {
                self.open_login(e);
            }
            return;
        }
        let current = e.account();
        let label = |a: &crate::api::Account| {
            let who = if !a.email.is_empty() { &a.email } else { &a.handle };
            format!("{}  {}{}", a.name, who, if a.premium { "  · Premium" } else { "" })
        };
        let selected = match e.accounts.iter().find(|a| a.index == current) {
            Some(a) => format!("{}{}", a.name, if a.premium { "  · Premium" } else { "" }),
            None if e.accounts.is_empty() => format!("Account {current}…"),
            None => format!("Account {current}"),
        };
        let mut pick = None;
        let mut relogin = false;
        let mut cookies_file = false;
        egui::ComboBox::from_id_salt("account")
            .selected_text(selected)
            .width(190.0)
            .show_ui(ui, |ui| {
                if e.accounts.is_empty() {
                    ui.label("Looking for accounts…");
                }
                for a in &e.accounts {
                    if ui.selectable_label(a.index == current, label(a)).clicked() {
                        pick = Some(a.index);
                    }
                }
                ui.separator();
                let again = if self.mobile { "Sign in again…" } else { "Sign in from another browser…" };
                if ui.selectable_label(false, again).clicked() {
                    relogin = true;
                }
                if self.platform.picks_cookies() && ui.selectable_label(false, "Sign in with a cookies file…").clicked() {
                    cookies_file = true;
                }
            })
            .response
            .on_hover_text("Which Google account to use (a browser can be signed in to several)");
        if let Some(i) = pick {
            e.set_account(i);
        }
        if relogin {
            self.open_login(e);
        }
        if cookies_file {
            self.platform.pick_cookies();
        }
    }

    fn open_login(&mut self, e: &mut Engine) {
        if self.platform.sign_in() {
            e.status = "Signing in…".into();
            return;
        }
        self.profiles = crate::login::profiles();
        self.login_msg.clear();
        self.login_open = true;
    }

    /// The sign-in window: one button per browser profile found.
    fn login_window(&mut self, ctx: &egui::Context, e: &mut Engine) {
        if let Some(rx) = &self.login_job {
            if let Ok(r) = rx.try_recv() {
                self.login_job = None;
                match r {
                    Ok(msg) => {
                        e.set_auth(crate::auth::load());
                        e.status = msg;
                        self.login_open = false;
                    }
                    Err(err) => self.login_msg = err,
                }
            }
        }
        if !self.login_open {
            return;
        }
        let mut open = true;
        let busy = self.login_job.is_some();
        let mut start = None;
        let mut import: Option<std::path::PathBuf> = None;
        // A cookies.txt dropped onto the window.
        if !busy {
            import = ctx.input(|i| i.raw.dropped_files.iter().next().map(|f| f.path().to_path_buf()));
        }
        egui::Window::new("Sign in to YouTube Music")
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .open(&mut open)
            .show(ctx, |ui| {
                ui.set_max_width(420.0);
                ui.label("ytm uses your YouTube sign-in from a browser on this computer. Sign in at music.youtube.com there first, then pick that browser:");
                ui.add_space(8.0);
                if self.profiles.is_empty() {
                    ui.colored_label(ACCENT, "No Firefox or Chromium-family browser profile found.");
                }
                for (i, p) in self.profiles.iter().enumerate() {
                    if ui.add_enabled(!busy, egui::Button::new(p.label()).min_size(Vec2::new(260.0, 28.0))).clicked() {
                        start = Some(i);
                    }
                }
                ui.add_space(10.0);
                ui.label("Or use a cookies.txt exported with a browser extension (any browser): drop it on this window, or enter its path:");
                ui.horizontal(|ui| {
                    let r = ui.add_enabled(!busy, egui::TextEdit::singleline(&mut self.import_path).hint_text("cookies.txt").desired_width(300.0));
                    let go = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    if (ui.add_enabled(!busy && !self.import_path.trim().is_empty(), egui::Button::new("Import")).clicked() || go)
                        && !self.import_path.trim().is_empty()
                    {
                        import = Some(std::path::PathBuf::from(self.import_path.trim().trim_matches('"')));
                    }
                });
                ui.add_space(8.0);
                if busy {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(if cfg!(target_os = "macos") {
                            "Reading cookies… (macOS may ask to allow access to the Keychain)"
                        } else if cfg!(windows) {
                            "Reading cookies…"
                        } else {
                            "Reading cookies… (your keyring may ask to be unlocked)"
                        });
                    });
                } else if !self.login_msg.is_empty() {
                    ui.colored_label(ACCENT, &self.login_msg);
                }
                ui.add_space(4.0);
                let saved = crate::auth::config_dir().map(|d| d.join("cookies.txt").display().to_string()).unwrap_or_default();
                ui.label(RichText::new(format!("The cookies are saved in {saved}, readable only by you. Nothing is sent anywhere but YouTube.")).small().color(Color32::GRAY));
            });
        if !open {
            self.login_open = false;
        }
        let job: Option<Box<dyn FnOnce() -> Result<String, String> + Send>> = if let Some(i) = start {
            let p = self.profiles[i].clone();
            Some(Box::new(move || crate::login::login(&p).map(|(_, n)| format!("Signed in from {} ({n} cookies)", p.label()))))
        } else {
            import.map(|file| -> Box<dyn FnOnce() -> Result<String, String> + Send> {
                Box::new(move || crate::login::import(&file).map(|(_, n)| format!("Signed in from {} ({n} cookies)", file.display())))
            })
        };
        if let Some(job) = job {
            let (tx, rx) = channel();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(job());
                ctx.request_repaint();
            });
            self.login_job = Some(rx);
            self.login_msg.clear();
        }
    }

    /// Album art for a track, the middle square of 16:9 video thumbnails.
    fn paint_art(&mut self, ui: &mut egui::Ui, track: Option<&Track>, size: f32) {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
        ui.painter().rect_filled(rect, 6.0, Color32::from_gray(32));
        if let Some(tex) = track.and_then(|t| self.art.get(&t.thumb)) {
            let s = tex.resolution_vec2();
            let uv = if s.x > s.y {
                let w = s.y / s.x;
                Rect::from_min_max(egui::pos2(0.5 - w / 2.0, 0.0), egui::pos2(0.5 + w / 2.0, 1.0))
            } else {
                Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0))
            };
            egui::Image::from_texture(egui::load::SizedTexture::from_handle(tex)).uv(uv).corner_radius(6.0).paint_at(ui, rect);
        }
    }

    /// The seek bar with the times either side.
    fn seek_bar(&mut self, ui: &mut egui::Ui, e: &mut Engine, reserve: f32) {
        let pos = self.seek_drag.unwrap_or(e.position());
        let dur = e.duration().unwrap_or(0.0);
        ui.label(RichText::new(fmt_time(pos)).monospace());
        ui.spacing_mut().slider_width = (ui.available_width() - reserve - 50.0).max(60.0);
        let mut v = pos;
        let r = ui.add_enabled(dur > 0.0, egui::Slider::new(&mut v, 0.0..=dur.max(1.0)).show_value(false).trailing_fill(true));
        if r.dragged() {
            self.seek_drag = Some(v);
        } else if r.drag_stopped() || r.changed() {
            e.seek_to(v);
            self.seek_drag = None;
        }
        ui.label(RichText::new(if dur > 0.0 { fmt_time(dur) } else { "--:--".into() }).monospace());
    }

    fn transport(&mut self, ui: &mut egui::Ui, e: &mut Engine, playing_something: bool, size: Vec2) {
        if icon_button(ui, Icon::Prev, size).on_hover_text("Previous (p)").clicked() {
            e.prev();
        }
        let play = if e.paused() || !playing_something { Icon::Play } else { Icon::Pause };
        if icon_button(ui, play, size).on_hover_text("Play/pause (space)").clicked() {
            e.toggle_pause();
        }
        if icon_button(ui, Icon::Next, size).on_hover_text("Next (n)").clicked() {
            e.next();
        }
    }

    fn status_line(&mut self, ui: &mut egui::Ui, e: &mut Engine, playing_something: bool) {
        let loading = if e.loading() && playing_something { "Loading…  " } else { "" };
        let loading = match crate::update::state() {
            crate::update::State::Downloading { version, got, total } if total > 0 => {
                format!("{loading}Downloading ytm {version}: {}%  ·  ", got * 100 / total)
            }
            _ => loading.to_string(),
        };
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                self.account_menu(ui, e);
                ui.with_layout(egui::Layout::left_to_right(Align::Center), |ui| {
                    ui.add(egui::Label::new(RichText::new(format!("{loading}{}", e.status)).small().color(Color32::GRAY)).truncate());
                });
            });
        });
    }

    fn now_playing(&mut self, ui: &mut egui::Ui, e: &mut Engine) {
        let track = e.now_playing().cloned();
        ui.horizontal(|ui| {
            self.paint_art(ui, track.as_ref(), ART);
            ui.add_space(8.0);
            ui.vertical(|ui| {
                ui.set_height(ART);
                match &track {
                    Some(t) => {
                        ui.label(RichText::new(&t.title).size(17.0).strong());
                        let sub = if t.album.is_empty() { t.artist.clone() } else { format!("{}  ·  {}", t.artist, t.album) };
                        ui.label(RichText::new(sub).color(Color32::GRAY));
                    }
                    None => {
                        ui.label(RichText::new("Nothing playing").size(17.0).color(Color32::GRAY));
                        ui.label("");
                    }
                }
                ui.add_space(4.0);
                // Transport, seek bar, volume.
                ui.horizontal(|ui| {
                    self.transport(ui, e, track.is_some(), Vec2::new(34.0, 28.0));
                    self.seek_bar(ui, e, 130.0);
                    ui.spacing_mut().slider_width = 80.0;
                    let mut vol = e.volume();
                    if ui.add(egui::Slider::new(&mut vol, 0.0..=1.0).show_value(false)).on_hover_text("Volume (+ / -)").changed() {
                        e.set_volume(vol);
                    }
                });
            });
        });
        self.status_line(ui, e, track.is_some());
    }

    /// The phone's bottom: the song, its seek bar, big buttons, the status.
    fn now_playing_mobile(&mut self, ui: &mut egui::Ui, e: &mut Engine) {
        let track = e.now_playing().cloned();
        ui.horizontal(|ui| {
            self.paint_art(ui, track.as_ref(), 56.0);
            ui.add_space(8.0);
            ui.vertical(|ui| {
                ui.set_height(56.0);
                ui.add_space(6.0);
                match &track {
                    Some(t) => {
                        ui.add(egui::Label::new(RichText::new(&t.title).size(16.0).strong()).truncate());
                        ui.add(egui::Label::new(RichText::new(&t.artist).color(Color32::GRAY)).truncate());
                    }
                    None => {
                        ui.label(RichText::new("Nothing playing").size(16.0).color(Color32::GRAY));
                    }
                }
            });
        });
        ui.horizontal(|ui| self.seek_bar(ui, e, 0.0));
        ui.horizontal(|ui| {
            let size = Vec2::new(64.0, 44.0);
            let pad = ((ui.available_width() - 3.0 * size.x - 2.0 * ui.spacing().item_spacing.x) / 2.0).max(0.0);
            ui.add_space(pad);
            self.transport(ui, e, track.is_some(), size);
        });
        self.status_line(ui, e, track.is_some());
    }

    /// One pane's list. Returns a row action (pane, index, action) to apply.
    fn list(&mut self, ui: &mut egui::Ui, e: &Engine, pane: Pane) -> Option<(Pane, usize, Action)> {
        let mobile = self.mobile;
        let pi = pane as usize;
        let focused = self.focus == pane;
        if !mobile {
            let title = match pane {
                Pane::Results if e.results_title.is_empty() => "Results".to_string(),
                Pane::Results => e.results_title.clone(),
                Pane::Queue => format!("Queue ({})", e.queue.len()),
            };
            let col = if focused { Color32::WHITE } else { Color32::GRAY };
            ui.label(RichText::new(title).strong().color(col));
            ui.separator();
        }
        let tracks: &Vec<Track> = match pane {
            Pane::Results => &e.results,
            Pane::Queue => &e.queue,
        };
        let playing = if pane == Pane::Queue { e.current } else { None };
        let playing_id = e.now_playing().map(|t| t.video_id.clone());
        let mut out = None;
        let (sel, reveal) = (self.sel[pi], self.reveal && focused);
        let mut clicked = None;
        let row_h = if mobile { ROW_H_MOBILE } else { ROW_H };
        egui::ScrollArea::vertical().id_salt(pi).auto_shrink([false, false]).show_rows(ui, row_h, tracks.len(), |ui, rows| {
            for i in rows {
                let t = &tracks[i];
                let (rect, r) = ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), Sense::click());
                let p = ui.painter_at(rect);
                let is_playing = playing == Some(i) || (pane == Pane::Results && playing_id.as_deref() == Some(&t.video_id));
                let fg = if is_playing { ACCENT } else { Color32::from_gray(230) };
                if mobile {
                    if r.is_pointer_button_down_on() {
                        p.rect_filled(rect, 4.0, Color32::from_gray(40));
                    }
                    // Title over "artist · duration".
                    let mut at = rect.left_center() + Vec2::new(8.0, 0.0);
                    if is_playing {
                        paint_icon(&p, Icon::Play, Rect::from_center_size(at + Vec2::new(5.0, 0.0), Vec2::splat(11.0)), fg);
                        at.x += 18.0;
                    }
                    let clip = p.with_clip_rect(rect.shrink2(Vec2::new(8.0, 0.0)));
                    clip.text(at - Vec2::new(0.0, 10.0), Align2::LEFT_CENTER, &t.title, FontId::proportional(16.0), fg);
                    let sub = if t.duration.is_empty() { t.artist.clone() } else { format!("{}  ·  {}", t.artist, t.duration) };
                    clip.text(at + Vec2::new(0.0, 11.0), Align2::LEFT_CENTER, sub, FontId::proportional(13.5), Color32::GRAY);
                    p.hline(rect.x_range(), rect.bottom() - 0.5, egui::Stroke::new(0.5, Color32::from_gray(45)));
                    if r.clicked() {
                        out = Some((pane, i, Action::Play));
                    }
                } else {
                    if i == sel {
                        p.rect_filled(rect, 3.0, if focused { Color32::from_rgb(0x3a, 0x3f, 0x4b) } else { Color32::from_gray(42) });
                    } else if r.hovered() {
                        p.rect_filled(rect, 3.0, Color32::from_gray(36));
                    }
                    let mid = rect.left_center() + Vec2::new(6.0, 0.0);
                    let dur_r = p.text(rect.right_center() - Vec2::new(6.0, 0.0), Align2::RIGHT_CENTER, &t.duration, FontId::monospace(12.0), Color32::GRAY);
                    // Title, then the artist dimmer; clipped short of the duration.
                    let clip = p.with_clip_rect(Rect::from_min_max(rect.min, egui::pos2(dur_r.left() - 8.0, rect.max.y)));
                    let mut at = mid;
                    if is_playing {
                        paint_icon(&clip, Icon::Play, Rect::from_center_size(at + Vec2::new(5.0, 0.0), Vec2::splat(10.0)), fg);
                        at.x += 16.0;
                    }
                    let tr = clip.text(at, Align2::LEFT_CENTER, &t.title, FontId::proportional(14.0), fg);
                    clip.text(tr.right_center() + Vec2::new(10.0, 0.0), Align2::LEFT_CENTER, &t.artist, FontId::proportional(13.0), Color32::GRAY);
                    if i == sel && reveal {
                        r.scroll_to_me(None);
                    }
                    if r.clicked() || r.secondary_clicked() {
                        clicked = Some(i);
                    }
                    if r.double_clicked() {
                        out = Some((pane, i, Action::Play));
                    }
                }
                // Right-click, or long-press on a touch screen.
                r.context_menu(|ui| {
                    if mobile {
                        ui.style_mut().spacing.button_padding = Vec2::new(14.0, 12.0);
                        ui.label(RichText::new(&t.title).strong());
                    }
                    if ui.button("Play").clicked() {
                        out = Some((pane, i, Action::Play));
                    }
                    if pane == Pane::Results && ui.button("Add to queue").clicked() {
                        out = Some((pane, i, Action::Add));
                    }
                    if ui.button("Start radio").clicked() {
                        out = Some((pane, i, Action::Radio));
                    }
                    if pane == Pane::Queue && ui.button("Remove").clicked() {
                        out = Some((pane, i, Action::Remove));
                    }
                });
            }
        });
        if let Some(i) = clicked {
            self.sel[pi] = i;
            self.focus = pane;
        }
        out
    }

    /// The phone's middle: the shown pane, or a sign-in button.
    fn middle_mobile(&mut self, ui: &mut egui::Ui, e: &mut Engine) -> Option<(Pane, usize, Action)> {
        if !e.signed_in() && e.results.is_empty() {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("YouTube Music").size(22.0).strong());
                ui.add_space(8.0);
                ui.label(RichText::new("Sign in with your Google account to play your music.").color(Color32::GRAY));
                ui.add_space(16.0);
                if ui.add(egui::Button::new(RichText::new("Sign in").size(17.0).color(Color32::WHITE)).fill(ACCENT).min_size(Vec2::new(200.0, 48.0))).clicked() {
                    self.open_login(e);
                }
                if self.platform.picks_cookies() {
                    // For when Google won't sign in inside an app's web view.
                    ui.add_space(28.0);
                    if ui.add(egui::Button::new(RichText::new("Sign in with a cookies file").size(15.0)).min_size(Vec2::new(200.0, 40.0))).clicked() {
                        self.platform.pick_cookies();
                    }
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("A cookies.txt from a computer signed in to music.youtube.com: ytm\u{a0}--login writes one, or export it with a browser extension.")
                            .size(13.0)
                            .color(Color32::GRAY),
                    );
                }
            });
            return None;
        }
        self.list(ui, e, self.focus)
    }

    /// A new version is in place: restart into it now if nothing is playing,
    /// else ask (Android: ask to install it). `top`: the system bar it must
    /// stay below (a tap there goes to the system). True if shown.
    fn update_banner(&mut self, ui: &mut egui::Ui, e: &mut Engine, top: f32) -> bool {
        let Some(version) = crate::update::ask() else { return false };
        let android = self.platform.update_dir().is_some();
        #[cfg(not(target_os = "android"))]
        // Not twice in a row: a program the updater just started only asks.
        if !android && e.now_playing().is_none() && std::env::var_os("YTM_UPDATED").is_none() {
            crate::update::restart();
        }
        let _ = &e;
        let (now, verb) = if android { ("Install now", "is ready to install") } else { ("Restart now", "is ready") };
        let margin = egui::Margin { left: 8, right: 8, top: (top + 8.0).min(120.0) as i8, bottom: 8 };
        egui::Panel::top("update").frame(egui::Frame::new().fill(Color32::from_rgb(0x2b, 0x31, 0x3d)).inner_margin(margin)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("ytm {version} {verb}.")).color(Color32::WHITE));
                if ui.button(RichText::new(now).color(ACCENT)).clicked() {
                    if let crate::update::State::Ready { path, .. } = crate::update::state() {
                        if android {
                            self.platform.install_update(&path);
                        } else {
                            #[cfg(not(target_os = "android"))]
                            crate::update::restart();
                        }
                    }
                }
                if ui.button("Later").clicked() {
                    crate::update::decline(&version);
                }
            });
        });
        true
    }

    /// Takes in what the system sent, and notices playback starting and stopping.
    fn inbound(&mut self, e: &mut Engine) {
        let msgs: Vec<Inbound> = inbox().1.lock().map(|rx| rx.try_iter().collect()).unwrap_or_default();
        for m in msgs {
            match m {
                Inbound::Search(q) => self.search(e, &q),
                Inbound::SignedIn(Ok(msg)) => {
                    e.set_auth(crate::auth::load());
                    e.status = msg;
                }
                Inbound::SignedIn(Err(err)) => e.status = err,
            }
        }
        let now = (e.results_title.clone(), e.results.len());
        if now != self.seen {
            self.seen = now;
            self.sel[0] = 0;
            self.focus = Pane::Results;
        }
        let playing = e.now_playing().is_some();
        if playing != self.was_playing {
            self.was_playing = playing;
            self.platform.playing(playing);
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let shared = self.engine.clone();
        let mut guard = lock(&shared);
        let e = &mut *guard;
        e.poll();
        self.inbound(e);
        if !self.mobile {
            self.keys(ctx, e);
        } else if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::BrowserBack)) {
            self.platform.back();
        }
        // Progress moves while playing; otherwise wake now and then for network results.
        let playing = e.now_playing().is_some() && !e.paused();
        ctx.request_repaint_after(Duration::from_millis(if playing { 250 } else { 500 }));
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let shared = self.engine.clone();
        let mut guard = lock(&shared);
        let e = &mut *guard;
        let margin = egui::Frame::central_panel(ui.style()).inner_margin(10.0);
        let mut act = None;
        if self.mobile {
            let (top, bottom) = self.platform.insets();
            // The banner, if any, takes the space under the status bar.
            let top = if self.update_banner(ui, e, top) { 0.0 } else { top };
            let style = ui.style().clone();
            let m = |t: f32, b: f32| {
                let px = |v: f32| (v + 8.0).min(120.0) as i8;
                egui::Frame::central_panel(&style).inner_margin(egui::Margin { left: 10, right: 10, top: px(t), bottom: px(b) })
            };
            egui::Panel::top("top").frame(m(top, 0.0)).show(ui, |ui| self.top_bar_mobile(ui, e));
            egui::Panel::bottom("now").frame(m(0.0, bottom)).show(ui, |ui| self.now_playing_mobile(ui, e));
            egui::CentralPanel::default().frame(egui::Frame::central_panel(ui.style()).inner_margin(4.0)).show(ui, |ui| {
                act = self.middle_mobile(ui, e);
            });
        } else {
            self.update_banner(ui, e, 0.0);
            egui::Panel::top("top").frame(margin).show(ui, |ui| self.top_bar(ui, e));
            egui::Panel::bottom("now").frame(margin).show(ui, |ui| self.now_playing(ui, e));
            egui::CentralPanel::default().frame(margin).show(ui, |ui| {
                ui.columns(2, |cols| {
                    act = self.list(&mut cols[0], e, Pane::Results);
                    if let Some(a) = self.list(&mut cols[1], e, Pane::Queue) {
                        act = Some(a);
                    }
                });
            });
        }
        self.reveal = false;
        if let Some((pane, i, a)) = act {
            self.act(e, pane, i, a);
        }
        let ctx = ui.ctx().clone();
        self.login_window(&ctx, e);
    }
}

#[derive(Clone, Copy)]
enum Icon {
    Prev,
    Play,
    Pause,
    Next,
}

/// Transport icons, drawn rather than taken from a font (egui's built-in
/// fonts have no media symbols).
fn paint_icon(p: &egui::Painter, icon: Icon, r: Rect, c: Color32) {
    let tri = |l: f32, rt: f32, right: bool| {
        let (x0, x1) = (r.left() + l * r.width(), r.left() + rt * r.width());
        let pts = if right {
            vec![egui::pos2(x0, r.top()), egui::pos2(x1, r.center().y), egui::pos2(x0, r.bottom())]
        } else {
            vec![egui::pos2(x1, r.top()), egui::pos2(x0, r.center().y), egui::pos2(x1, r.bottom())]
        };
        p.add(egui::Shape::convex_polygon(pts, c, egui::Stroke::NONE));
    };
    let bar = |l: f32, w: f32| {
        let x = r.left() + l * r.width();
        p.rect_filled(Rect::from_min_max(egui::pos2(x, r.top()), egui::pos2(x + w * r.width(), r.bottom())), 1.0, c);
    };
    match icon {
        Icon::Play => tri(0.1, 0.95, true),
        Icon::Pause => {
            bar(0.15, 0.25);
            bar(0.6, 0.25);
        }
        Icon::Prev => {
            bar(0.05, 0.15);
            tri(0.2, 0.95, false);
        }
        Icon::Next => {
            tri(0.05, 0.8, true);
            bar(0.8, 0.15);
        }
    }
}

fn icon_button(ui: &mut egui::Ui, icon: Icon, size: Vec2) -> egui::Response {
    let r = ui.add(egui::Button::new("").min_size(size));
    let c = if r.hovered() { Color32::WHITE } else { Color32::from_gray(215) };
    let icon_size = (size.y * 0.43).max(12.0);
    paint_icon(ui.painter(), icon, Rect::from_center_size(r.rect.center(), Vec2::splat(icon_size)), c);
    r
}

fn fmt_time(s: f64) -> String {
    let s = s.max(0.0) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// Album art textures, fetched and decoded off the UI thread.
struct ArtCache {
    ctx: egui::Context,
    tex: HashMap<String, TextureHandle>,
    pending: HashSet<String>,
    tx: Sender<(String, Option<egui::ColorImage>)>,
    rx: Receiver<(String, Option<egui::ColorImage>)>,
    agent: ureq::Agent,
}

impl ArtCache {
    fn new(ctx: egui::Context) -> ArtCache {
        let (tx, rx) = channel();
        let agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(15))).build().into();
        ArtCache { ctx, tex: HashMap::new(), pending: HashSet::new(), tx, rx, agent }
    }

    fn get(&mut self, url: &str) -> Option<&TextureHandle> {
        while let Ok((u, img)) = self.rx.try_recv() {
            if let Some(img) = img {
                let t = self.ctx.load_texture(&u, img, egui::TextureOptions::LINEAR);
                self.tex.insert(u, t);
            }
        }
        if url.is_empty() {
            return None;
        }
        if !self.tex.contains_key(url) && self.pending.insert(url.to_string()) {
            let (tx, agent, ctx, u) = (self.tx.clone(), self.agent.clone(), self.ctx.clone(), url.to_string());
            std::thread::spawn(move || {
                let img = fetch_art(&agent, &u);
                let _ = tx.send((u, img));
                ctx.request_repaint();
            });
        }
        self.tex.get(url)
    }
}

fn fetch_art(agent: &ureq::Agent, url: &str) -> Option<egui::ColorImage> {
    // Music thumbnails (googleusercontent) take a size suffix: ask for 240 px.
    let url = match url.rfind("=w") {
        Some(i) if url.contains("googleusercontent.com") => format!("{}=w240-h240-l90-rj", &url[..i]),
        _ => url.to_string(),
    };
    let mut r = agent.get(&url).call().ok()?;
    let bytes = r.body_mut().with_config().limit(8 << 20).read_to_vec().ok()?;
    let img = image::load_from_memory(&bytes).ok()?.to_rgba8();
    Some(egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], &img))
}
