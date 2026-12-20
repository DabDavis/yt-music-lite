//! enginetest: drives the Engine with a script, printing what happens.
//!
//!     enginetest "search rick astley; radio 0; wait 10; next; wait 8"
//!
//! Commands (separated by ';'):
//!   search Q | history | liked          fill the results list
//!   radio N                             radio from result N (plays it)
//!   add N | addplay N                   queue result N (and play it)
//!   play N                              play queue entry N
//!   next | prev | pause | clear | remove N
//!   seek S | seekby D | vol V           seconds / seconds / 0.0-1.5
//!   wait S                              run for S seconds
//!   waitplay S                          run until a track is sounding (at most S s)
//!   results | queue                     print them
//!   autoradio on|off

use std::time::{Duration, Instant};
use ytm::api::Client;
use ytm::auth::Auth;
use ytm::engine::Engine;

fn main() {
    let script = std::env::args().skip(1).collect::<Vec<_>>().join(" ");
    let cookies = format!("{}/.config/ytm/cookies.txt", std::env::var("HOME").unwrap_or_default());
    let auth = std::fs::read_to_string(&cookies).map(|t| Auth::from_cookies_txt(&t)).unwrap_or_default();
    let mut e = Engine::new(Client::new(auth));
    e.set_volume(0.4);
    let t0 = Instant::now();
    let mut last_status = String::new();
    let mut last_line = String::new();

    let mut run = |e: &mut Engine, secs: f64, until_playing: bool| {
        let end = Instant::now() + Duration::from_secs_f64(secs);
        let mut last_print = Instant::now() - Duration::from_secs(2);
        while Instant::now() < end {
            e.poll();
            if e.status != last_status {
                last_status = e.status.clone();
                println!("[{:>5.1}s] status: {}", t0.elapsed().as_secs_f64(), e.status);
            }
            if last_print.elapsed() >= Duration::from_secs(1) {
                last_print = Instant::now();
                let line = match e.now_playing() {
                    Some(t) => format!(
                        "#{} {} - {}  {:.0}/{}s{}{}",
                        e.current.unwrap(), t.artist, t.title, e.position(),
                        e.duration().map_or("?".into(), |d| format!("{d:.0}")),
                        if e.loading() { "  (loading)" } else { "" }, if e.paused() { "  (paused)" } else { "" }
                    ),
                    None => "nothing playing".into(),
                };
                if line != last_line {
                    println!("[{:>5.1}s]   {line}   queue {}", t0.elapsed().as_secs_f64(), e.queue.len());
                    last_line = line;
                }
            }
            if until_playing && e.now_playing().is_some() && !e.loading() {
                println!("[{:>5.1}s]   sounding", t0.elapsed().as_secs_f64());
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    };

    for cmd in script.split(';').map(str::trim).filter(|c| !c.is_empty()) {
        let (verb, arg) = cmd.split_once(' ').map(|(a, b)| (a, b.trim())).unwrap_or((cmd, ""));
        let n = || arg.parse::<usize>().unwrap_or(0);
        let f = || arg.parse::<f64>().unwrap_or(0.0);
        println!("[{:>5.1}s] > {cmd}", t0.elapsed().as_secs_f64());
        match verb {
            "search" => {
                e.search(arg);
                wait_results(&mut e);
            }
            "history" => {
                e.history();
                wait_results(&mut e);
            }
            "liked" => {
                e.liked();
                wait_results(&mut e);
            }
            "radio" => match e.results.get(n()).cloned() {
                Some(t) => e.start_radio(t),
                None => println!("  no result {}", n()),
            },
            "add" | "addplay" => match e.results.get(n()).cloned() {
                Some(t) => e.enqueue(vec![t], verb == "addplay"),
                None => println!("  no result {}", n()),
            },
            "play" => e.play_index(n()),
            "playlast" => e.play_index(e.queue.len().saturating_sub(1)),
            "next" => e.next(),
            "prev" => e.prev(),
            "pause" => e.toggle_pause(),
            "clear" => e.clear(),
            "remove" => e.remove(n()),
            "seek" => e.seek_to(f()),
            "seekby" => e.seek_by(f()),
            "vol" => e.set_volume(f() as f32),
            "autoradio" => e.auto_radio = arg == "on",
            "wait" => run(&mut e, f(), false),
            "waitplay" => run(&mut e, f(), true),
            "results" => {
                println!("  {}:", e.results_title);
                for (i, t) in e.results.iter().enumerate().take(10) {
                    println!("  {i:>2} {} - {} [{}] {}", t.artist, t.title, t.duration, t.album);
                }
            }
            "queue" => {
                for (i, t) in e.queue.iter().enumerate().take(12) {
                    let mark = if Some(i) == e.current { ">" } else { " " };
                    println!("  {mark}{i:>2} {} - {} [{}]", t.artist, t.title, t.duration);
                }
                if e.queue.len() > 12 {
                    println!("  ... {} more", e.queue.len() - 12);
                }
            }
            "dups" => {
                let mut groups: std::collections::BTreeMap<String, Vec<String>> = Default::default();
                for t in &e.queue {
                    groups.entry(t.song_key()).or_default().push(format!("{} - {}", t.artist, t.title));
                }
                let d: Vec<_> = groups.values().filter(|v| v.len() > 1).collect();
                println!("  {} tracks, {} songs more than once", e.queue.len(), d.len());
                for v in d {
                    println!("    {}", v.join("  |  "));
                }
            }
            _ => println!("  unknown command"),
        }
    }
}

fn wait_results(e: &mut Engine) {
    let before = e.status.clone();
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end {
        e.poll();
        if e.status != before && !e.status.ends_with('…') {
            println!("  {}", e.status);
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
