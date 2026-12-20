//! streamtest: search YouTube Music, get audio URLs for the top song by each
//! route, and check that every URL really serves audio.
//!
//!     streamtest [QUERY]          (default: "never gonna give you up")
//!     streamtest --id VIDEO_ID    (skip the search)
//!
//! Cookies: ~/.config/ytm/cookies.txt (from `ytm --login`), or $YTM_COOKIES.

use std::time::Instant;
use ytm::api::Client;
use ytm::auth::Auth;
use ytm::stream::{self, AudioFormat, Timings};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cookies = std::env::var("YTM_COOKIES")
        .unwrap_or_else(|_| format!("{}/.config/ytm/cookies.txt", std::env::var("HOME").unwrap_or_default()));
    let auth = std::fs::read_to_string(&cookies).map(|t| Auth::from_cookies_txt(&t)).unwrap_or_default();
    println!("cookies: {}", if auth.signed_in() { "signed in" } else { "none (signed out)" });
    let c = Client::new(auth);

    let video_id = if args.first().map(String::as_str) == Some("--id") {
        args.get(1).cloned().expect("--id VIDEO_ID")
    } else {
        let q = if args.is_empty() { "never gonna give you up".to_string() } else { args.join(" ") };
        let t0 = Instant::now();
        let songs = match c.search_songs(&q) {
            Ok(s) => s,
            Err(e) => fail(&format!("search: {e}")),
        };
        println!("\nsearch {q:?}: {} songs in {} ms", songs.len(), t0.elapsed().as_millis());
        for s in songs.iter().take(5) {
            println!("  {}  {} - {}  [{}]", s.video_id, s.artist, s.title, s.duration);
        }
        songs.first().map(|s| s.video_id.clone()).unwrap_or_else(|| fail("no songs"))
    };

    let mut ok = false;
    for route in [stream::tv(), stream::visionos()] {
        println!("\nroute {}:", route.name);
        let mut t = Timings::default();
        let t0 = Instant::now();
        match stream::audio_formats(&c, &route, &video_id, &mut t) {
            Err(e) => println!("  FAILED: {e}"),
            Ok(formats) => {
                println!(
                    "  {} audio formats in {} ms (player JS {} ms, player API {} ms, JS solve {} ms)",
                    formats.len(), t0.elapsed().as_millis(), t.player_js_ms, t.player_api_ms, t.solve_ms
                );
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
                if let Some(wait) = formats.first().map(|f| f.available_at.saturating_sub(now)).filter(|w| *w > 0) {
                    println!("  pre-roll ad window: waiting {wait}s before fetching");
                    std::thread::sleep(std::time::Duration::from_secs(wait));
                }
                for f in &formats {
                    let check = probe(&c, f);
                    ok |= check.starts_with("OK");
                    println!("  itag {:>3}  {:>4} kbps  {:<28} {check}", f.itag, f.bitrate / 1000, f.mime.split(';').next().unwrap_or(""));
                }
                if let Some(f) = formats.iter().find(|f| f.itag == 140).or(formats.first()) {
                    println!("  url (itag {}): {}", f.itag, f.url);
                }
            }
        }
    }
    std::process::exit(if ok { 0 } else { 1 });
}

/// Fetch the first 4 KiB and look for the container's magic bytes.
fn probe(c: &Client, f: &AudioFormat) -> String {
    let r = c.agent.get(&f.url).header("Range", "bytes=0-4095").call();
    let mut r = match r {
        Ok(r) => r,
        Err(e) => return format!("FAIL ({e})"),
    };
    let status = r.status().as_u16();
    let body = r.body_mut().read_to_vec().unwrap_or_default();
    if status != 200 && status != 206 {
        return format!("FAIL (HTTP {status})");
    }
    let kind = if body.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) {
        "webm"
    } else if body.len() > 8 && &body[4..8] == b"ftyp" {
        "mp4"
    } else {
        return format!("FAIL (HTTP {status}, {} bytes, not audio)", body.len());
    };
    format!("OK (HTTP {status}, {kind})")
}

fn fail(msg: &str) -> ! {
    eprintln!("{msg}");
    std::process::exit(1)
}
