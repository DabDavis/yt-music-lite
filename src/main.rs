//! ytm: YouTube Music in a small native window (egui on wgpu).
//!
//! The same keys as the terminal version when the search box is not focused:
//! / search · A listen again · L liked · H history · Enter play · a add · r radio · space pause ·
//! n/p next/prev · ←/→ seek 10 s · +/- volume · Tab switch pane · d remove ·
//! c clear · R auto-radio. Mouse: click selects, double-click plays,
//! right-click for a menu.

// Windows: a window app, not a console one (no black box behind it). The
// command-line options attach to the terminal they were run from instead.
#![cfg_attr(windows, windows_subsystem = "windows")]

use eframe::egui::{self, Align, Align2, Color32, FontId, Key, Rect, RichText, Sense, TextureHandle, Vec2};
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;
use ytm::api::{Client, Track};
use ytm::engine::Engine;

const ROW_H: f32 = 22.0;
const ART: f32 = 88.0;
const ACCENT: Color32 = Color32::from_rgb(0xff, 0x45, 0x45);

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(windows)]
    if !args.is_empty() {
        // SAFETY: plain Win32 call; fails harmlessly when there is no parent console.
        unsafe { windows_sys::Win32::System::Console::AttachConsole(windows_sys::Win32::System::Console::ATTACH_PARENT_PROCESS) };
    }
    match args.first().map(String::as_str) {
        Some("--login") => std::process::exit(cli_login(args.get(1).map(String::as_str))),
        Some("--import") => {
            let Some(file) = args.get(1) else {
                eprintln!("usage: ytm --import cookies.txt");
                std::process::exit(2);
            };
            std::process::exit(match ytm::login::import(std::path::Path::new(file)) {
                Ok((path, n)) => {
                    println!("Signed in: {n} cookies saved to {} (private to your user).", path.display());
                    0
                }
                Err(e) => {
                    eprintln!("{e}");
                    1
                }
            });
        }
        Some("--logout") => std::process::exit(match ytm::login::logout() {
            Ok(()) => {
                println!("Signed out (removed the saved cookies).");
                0
            }
            Err(e) => {
                eprintln!("{e}");
                1
            }
        }),
        Some("--browsers") => {
            for p in ytm::login::profiles() {
                println!("{:<28} {}", p.label(), p.cookies.display());
            }
            return Ok(());
        }
        Some("-h" | "--help") => {
            println!("ytm                     run\nytm --login [BROWSER[:PROFILE]]   sign in with a browser's YouTube cookies\n                        (firefox, chromium, chrome, brave, edge, vivaldi; default: the\n                        most recently used profile that is signed in)\nytm --import FILE       sign in with a cookies.txt exported by a browser extension\nytm --browsers          list the browser profiles found\nytm --logout            forget the saved cookies");
            return Ok(());
        }
        _ => {}
    }
    let mut auth = ytm::auth::load();
    // Which Google account: $YTM_AUTHUSER, else the one last chosen in the
    // app, else (once listed) the first Premium one.
    let chosen = std::env::var("YTM_AUTHUSER").ok().and_then(|s| s.parse::<u32>().ok()).or_else(ytm::auth::saved_account);
    if let Some(n) = chosen {
        auth.authuser = n.to_string();
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("ytm")
            .with_app_id("ytm")
            .with_inner_size([960.0, 600.0])
            .with_min_inner_size([600.0, 360.0]),
        ..Default::default()
    };
    eframe::run_native("ytm", options, Box::new(move |cc| Ok(Box::new(App::new(cc, Client::new(auth), chosen.is_none())))))
}

#[derive(Clone, Copy, PartialEq)]
enum Pane {
    Results,
    Queue,
}

/// What to do with a row (from a key, a double-click or the menu).
enum Action {
    Play,
    Add,
    Radio,
    Remove,
}

struct App {
    e: Engine,
    query: String,
    focus: Pane,
    sel: [usize; 2],
    /// Scroll the selection into view on the next frame (after keyboard moves).
    reveal: bool,
    focus_search: bool,
    /// The seek bar's value while it is being dragged.
    seek_drag: Option<f64>,
    art: ArtCache,
    /// The sign-in window: open, its browser profiles, a login in progress.
    login_open: bool,
    profiles: Vec<ytm::login::Profile>,
    login_job: Option<Receiver<Result<String, String>>>,
    login_msg: String,
    /// The cookies.txt path typed into the sign-in window.
    import_path: String,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, client: Client, pick_premium: bool) -> App {
        let ctx = &cc.egui_ctx;
        ctx.set_visuals(egui::Visuals::dark());
        let mut e = Engine::new(client);
        e.load_accounts(pick_premium);
        let signed_in = e.signed_in();
        e.status = if e.signed_in() {
            "Signed in. Press / to search, L for liked songs, H for history.".into()
        } else {
            "Not signed in: use Sign in (bottom right). Press / to search.".into()
        };
        App {
            e,
            query: String::new(),
            focus: Pane::Results,
            sel: [0, 0],
            reveal: false,
            focus_search: true,
            seek_drag: None,
            art: ArtCache::new(ctx.clone()),
            login_open: !signed_in,
            profiles: if signed_in { Vec::new() } else { ytm::login::profiles() },
            login_job: None,
            login_msg: String::new(),
            import_path: String::new(),
        }
    }

    fn pane_len(&self, p: Pane) -> usize {
        match p {
            Pane::Results => self.e.results.len(),
            Pane::Queue => self.e.queue.len(),
        }
    }

    fn act(&mut self, pane: Pane, i: usize, a: Action) {
        let track = match pane {
            Pane::Results => self.e.results.get(i).cloned(),
            Pane::Queue => self.e.queue.get(i).cloned(),
        };
        let Some(t) = track else { return };
        match (pane, a) {
            (Pane::Results, Action::Play) => self.e.enqueue(vec![t], true),
            (Pane::Results, Action::Add) => {
                self.e.status = format!("Queued {}", t.title);
                self.e.enqueue(vec![t], false);
            }
            (Pane::Queue, Action::Play) => self.e.play_index(i),
            (_, Action::Radio) => self.e.start_radio(t),
            (Pane::Queue, Action::Remove) => {
                self.e.remove(i);
                self.sel[1] = self.sel[1].min(self.e.queue.len().saturating_sub(1));
            }
            _ => {}
        }
    }

    /// The terminal version's keys, when no text field has focus.
    fn keys(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() || self.login_open {
            return;
        }
        let events = ctx.input(|i| i.events.clone());
        let p = self.focus;
        let pi = p as usize;
        let len = self.pane_len(p);
        let moved = |sel: &mut usize, to: usize| {
            *sel = to.min(len.saturating_sub(1));
            true
        };
        for ev in events {
            match ev {
                egui::Event::Text(t) => match t.as_str() {
                    "/" => self.focus_search = true,
                    "A" => self.e.listen_again(),
                    "L" => self.e.liked(),
                    "H" => self.e.history(),
                    " " => self.e.toggle_pause(),
                    "n" => self.e.next(),
                    "p" => self.e.prev(),
                    "+" | "=" => self.e.set_volume(self.e.volume() + 0.05),
                    "-" => self.e.set_volume(self.e.volume() - 0.05),
                    "a" => self.act(p, self.sel[pi], Action::Add),
                    "r" => self.act(p, self.sel[pi], Action::Radio),
                    "d" => self.act(p, self.sel[pi], Action::Remove),
                    "c" => {
                        self.e.clear();
                        self.e.status = "Queue cleared".into();
                    }
                    "R" => {
                        self.e.auto_radio = !self.e.auto_radio;
                        self.e.status = format!("Auto-radio {}", if self.e.auto_radio { "on" } else { "off" });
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
                        Key::Enter => self.act(p, self.sel[pi], Action::Play),
                        Key::Delete => self.act(p, self.sel[pi], Action::Remove),
                        Key::ArrowLeft => self.e.seek_by(-10.0),
                        Key::ArrowRight => self.e.seek_by(10.0),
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

    fn top_bar(&mut self, ui: &mut egui::Ui) {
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
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && !self.query.trim().is_empty() {
                self.e.search(self.query.trim());
                self.focus = Pane::Results;
                self.sel[0] = 0;
            }
            if r.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
                r.surrender_focus();
            }
            if ui.button("Listen again").on_hover_text("A").clicked() {
                self.e.listen_again();
            }
            if ui.button("Liked").on_hover_text("L").clicked() {
                self.e.liked();
            }
            if ui.button("History").on_hover_text("H").clicked() {
                self.e.history();
            }
            ui.checkbox(&mut self.e.auto_radio, "Auto-radio").on_hover_text("R: keep the queue topped up with radio");
        });
    }

    /// The Google account in use, and a dropdown of the others.
    fn account_menu(&mut self, ui: &mut egui::Ui) {
        if !self.e.signed_in() {
            if ui.button(RichText::new("Sign in…").color(ACCENT)).clicked() {
                self.open_login();
            }
            return;
        }
        let current = self.e.account();
        let label = |a: &ytm::api::Account| {
            let who = if !a.email.is_empty() { &a.email } else { &a.handle };
            format!("{}  {}{}", a.name, who, if a.premium { "  · Premium" } else { "" })
        };
        let selected = match self.e.accounts.iter().find(|a| a.index == current) {
            Some(a) => format!("{}{}", a.name, if a.premium { "  · Premium" } else { "" }),
            None if self.e.accounts.is_empty() => format!("Account {current}…"),
            None => format!("Account {current}"),
        };
        let mut pick = None;
        let mut relogin = false;
        egui::ComboBox::from_id_salt("account")
            .selected_text(selected)
            .width(190.0)
            .show_ui(ui, |ui| {
                if self.e.accounts.is_empty() {
                    ui.label("Looking for accounts…");
                }
                for a in &self.e.accounts {
                    if ui.selectable_label(a.index == current, label(a)).clicked() {
                        pick = Some(a.index);
                    }
                }
                ui.separator();
                if ui.selectable_label(false, "Sign in from another browser…").clicked() {
                    relogin = true;
                }
            })
            .response
            .on_hover_text("Which Google account to use (a browser can be signed in to several)");
        if let Some(i) = pick {
            self.e.set_account(i);
        }
        if relogin {
            self.open_login();
        }
    }

    fn open_login(&mut self) {
        self.profiles = ytm::login::profiles();
        self.login_msg.clear();
        self.login_open = true;
    }

    /// The sign-in window: one button per browser profile found.
    fn login_window(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.login_job {
            if let Ok(r) = rx.try_recv() {
                self.login_job = None;
                match r {
                    Ok(msg) => {
                        self.e.set_auth(ytm::auth::load());
                        self.e.status = msg;
                        self.login_open = false;
                    }
                    Err(e) => self.login_msg = e,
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
                let saved = ytm::auth::config_dir().map(|d| d.join("cookies.txt").display().to_string()).unwrap_or_default();
                ui.label(RichText::new(format!("The cookies are saved in {saved}, readable only by you. Nothing is sent anywhere but YouTube.")).small().color(Color32::GRAY));
            });
        if !open {
            self.login_open = false;
        }
        if let Some(i) = start {
            let p = self.profiles[i].clone();
            let (tx, rx) = channel();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let r = ytm::login::login(&p).map(|(_, n)| format!("Signed in from {} ({n} cookies)", p.label()));
                let _ = tx.send(r);
                ctx.request_repaint();
            });
            self.login_job = Some(rx);
            self.login_msg.clear();
        } else if let Some(file) = import {
            let (tx, rx) = channel();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let r = ytm::login::import(&file).map(|(_, n)| format!("Signed in from {} ({n} cookies)", file.display()));
                let _ = tx.send(r);
                ctx.request_repaint();
            });
            self.login_job = Some(rx);
            self.login_msg.clear();
        }
    }

    fn now_playing(&mut self, ui: &mut egui::Ui) {
        let track = self.e.now_playing().cloned();
        ui.horizontal(|ui| {
            // Album art.
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(ART), Sense::hover());
            ui.painter().rect_filled(rect, 6.0, Color32::from_gray(32));
            if let Some(tex) = track.as_ref().and_then(|t| self.art.get(&t.thumb)) {
                // YouTube video thumbnails are 16:9: show the middle square.
                let s = tex.resolution_vec2();
                let uv = if s.x > s.y {
                    let w = s.y / s.x;
                    Rect::from_min_max(egui::pos2(0.5 - w / 2.0, 0.0), egui::pos2(0.5 + w / 2.0, 1.0))
                } else {
                    Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0))
                };
                egui::Image::from_texture(egui::load::SizedTexture::from_handle(tex))
                    .uv(uv)
                    .corner_radius(6.0)
                    .paint_at(ui, rect);
            }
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
                    if icon_button(ui, Icon::Prev).on_hover_text("Previous (p)").clicked() {
                        self.e.prev();
                    }
                    let play = if self.e.paused() || track.is_none() { Icon::Play } else { Icon::Pause };
                    if icon_button(ui, play).on_hover_text("Play/pause (space)").clicked() {
                        self.e.toggle_pause();
                    }
                    if icon_button(ui, Icon::Next).on_hover_text("Next (n)").clicked() {
                        self.e.next();
                    }
                    let pos = self.seek_drag.unwrap_or(self.e.position());
                    let dur = self.e.duration().unwrap_or(0.0);
                    ui.label(RichText::new(fmt_time(pos)).monospace());
                    let vol_w = 130.0;
                    ui.spacing_mut().slider_width = (ui.available_width() - vol_w - 70.0).max(60.0);
                    let mut v = pos;
                    let r = ui.add_enabled(dur > 0.0, egui::Slider::new(&mut v, 0.0..=dur.max(1.0)).show_value(false).trailing_fill(true));
                    if r.dragged() {
                        self.seek_drag = Some(v);
                    } else if r.drag_stopped() || r.changed() {
                        self.e.seek_to(v);
                        self.seek_drag = None;
                    }
                    ui.label(RichText::new(if dur > 0.0 { fmt_time(dur) } else { "--:--".into() }).monospace());
                    ui.spacing_mut().slider_width = 80.0;
                    let mut vol = self.e.volume();
                    if ui.add(egui::Slider::new(&mut vol, 0.0..=1.0).show_value(false)).on_hover_text("Volume (+ / -)").changed() {
                        self.e.set_volume(vol);
                    }
                });
            });
        });
        let loading = if self.e.loading() && track.is_some() { "Loading…  " } else { "" };
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                self.account_menu(ui);
                ui.with_layout(egui::Layout::left_to_right(Align::Center), |ui| {
                    ui.add(egui::Label::new(RichText::new(format!("{loading}{}", self.e.status)).small().color(Color32::GRAY)).truncate());
                });
            });
        });
    }

    /// One pane's list. Returns a row action (pane, index, action) to apply.
    fn list(&mut self, ui: &mut egui::Ui, pane: Pane) -> Option<(Pane, usize, Action)> {
        let pi = pane as usize;
        let focused = self.focus == pane;
        let title = match pane {
            Pane::Results if self.e.results_title.is_empty() => "Results".to_string(),
            Pane::Results => self.e.results_title.clone(),
            Pane::Queue => format!("Queue ({})", self.e.queue.len()),
        };
        let col = if focused { Color32::WHITE } else { Color32::GRAY };
        ui.label(RichText::new(title).strong().color(col));
        ui.separator();
        let tracks: &Vec<Track> = match pane {
            Pane::Results => &self.e.results,
            Pane::Queue => &self.e.queue,
        };
        let playing = if pane == Pane::Queue { self.e.current } else { None };
        let playing_id = self.e.now_playing().map(|t| t.video_id.clone());
        let mut out = None;
        let (sel, reveal) = (self.sel[pi], self.reveal && focused);
        let mut clicked = None;
        egui::ScrollArea::vertical().id_salt(pi).auto_shrink([false, false]).show_rows(ui, ROW_H, tracks.len(), |ui, rows| {
            for i in rows {
                let t = &tracks[i];
                let (rect, r) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW_H), Sense::click());
                let p = ui.painter_at(rect);
                if i == sel {
                    p.rect_filled(rect, 3.0, if focused { Color32::from_rgb(0x3a, 0x3f, 0x4b) } else { Color32::from_gray(42) });
                } else if r.hovered() {
                    p.rect_filled(rect, 3.0, Color32::from_gray(36));
                }
                let is_playing = playing == Some(i) || (pane == Pane::Results && playing_id.as_deref() == Some(&t.video_id));
                let fg = if is_playing { ACCENT } else { Color32::from_gray(230) };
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
                r.context_menu(|ui| {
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
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let before = (self.e.results_title.clone(), self.e.results.len());
        self.e.poll();
        if (self.e.results_title.clone(), self.e.results.len()) != before {
            self.sel[0] = 0;
            self.focus = Pane::Results;
        }
        self.keys(ctx);
        // Progress moves while playing; otherwise wake now and then for network results.
        let playing = self.e.now_playing().is_some() && !self.e.paused();
        ctx.request_repaint_after(Duration::from_millis(if playing { 250 } else { 500 }));
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let margin = egui::Frame::central_panel(ui.style()).inner_margin(10.0);
        egui::Panel::top("top").frame(margin).show(ui, |ui| self.top_bar(ui));
        egui::Panel::bottom("now").frame(margin).show(ui, |ui| self.now_playing(ui));
        let mut act = None;
        egui::CentralPanel::default().frame(margin).show(ui, |ui| {
            ui.columns(2, |cols| {
                act = self.list(&mut cols[0], Pane::Results).or(act.take());
                if let Some(a) = self.list(&mut cols[1], Pane::Queue) {
                    act = Some(a);
                }
            });
        });
        self.reveal = false;
        if let Some((pane, i, a)) = act {
            self.act(pane, i, a);
        }
        let ctx = ui.ctx().clone();
        self.login_window(&ctx);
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

fn icon_button(ui: &mut egui::Ui, icon: Icon) -> egui::Response {
    let r = ui.add(egui::Button::new("").min_size(Vec2::new(34.0, 28.0)));
    let c = if r.hovered() { Color32::WHITE } else { Color32::from_gray(215) };
    paint_icon(ui.painter(), icon, Rect::from_center_size(r.rect.center(), Vec2::splat(12.0)), c);
    r
}

/// `ytm --login [BROWSER[:PROFILE]]`. Returns the exit code.
fn cli_login(spec: Option<&str>) -> i32 {
    let candidates: Vec<ytm::login::Profile> = match spec {
        Some(s) => match ytm::login::find(s) {
            Some(p) => vec![p],
            None => {
                eprintln!("No {s} profile found. Profiles here (ytm --browsers):");
                for p in ytm::login::profiles() {
                    eprintln!("  {}", p.label());
                }
                return 1;
            }
        },
        None => ytm::login::profiles(),
    };
    if candidates.is_empty() {
        eprintln!("No Firefox or Chromium-family browser profile found.");
        return 1;
    }
    let mut last = String::new();
    for p in &candidates {
        match ytm::login::login(p) {
            Ok((path, n)) => {
                println!("Signed in from {}: {n} cookies saved to {} (private to your user).", p.label(), path.display());
                return 0;
            }
            Err(e) => {
                if spec.is_none() {
                    eprintln!("{}: {e}", p.label());
                }
                last = e;
            }
        }
    }
    if spec.is_some() {
        eprintln!("{last}");
    }
    1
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
