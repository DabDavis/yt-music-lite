//! play: search, resolve and play one song (the whole pipeline, no UI).
//!
//!     play [QUERY]               search YouTube Music, play the top song
//!     play --id VIDEO_ID         play that video's audio
//!   options:
//!     --seconds N                stop after N seconds of playback
//!     --seek-at A:B              at A seconds of playback, seek to B seconds
//!     --volume V                 0.0-1.5 (default 0.7)
//!     --decode-only              no sound device: decode the whole song as
//!                                fast as possible and report the duration

use std::time::{Duration, Instant};
use ytm::api::Client;
use ytm::auth::Auth;
use ytm::player::Player;
use ytm::source::HttpSource;
use ytm::stream::{self, Timings};

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut take = |flag: &str| -> Option<String> {
        let i = args.iter().position(|a| a == flag)?;
        args.remove(i);
        (i < args.len()).then(|| args.remove(i))
    };
    let video = take("--id");
    let seconds: Option<f64> = take("--seconds").and_then(|s| s.parse().ok());
    let seek_at: Option<(f64, f64)> = take("--seek-at").and_then(|s| {
        let (a, b) = s.split_once(':')?;
        Some((a.parse().ok()?, b.parse().ok()?))
    });
    let volume: f32 = take("--volume").and_then(|s| s.parse().ok()).unwrap_or(0.7);
    let decode_only = if let Some(i) = args.iter().position(|a| a == "--decode-only") {
        args.remove(i);
        true
    } else {
        false
    };

    let cookies = std::env::var("YTM_COOKIES")
        .unwrap_or_else(|_| format!("{}/.config/ytm/cookies.txt", std::env::var("HOME").unwrap_or_default()));
    let auth = std::fs::read_to_string(&cookies).map(|t| Auth::from_cookies_txt(&t)).unwrap_or_default();
    let c = Client::new(auth);
    let t_start = Instant::now();

    let (video_id, label) = match video {
        Some(v) => (v.clone(), v),
        None => {
            let q = if args.is_empty() { "never gonna give you up".to_string() } else { args.join(" ") };
            let songs = c.search_songs(&q).unwrap_or_else(|e| fail(&format!("search: {e}")));
            let s = songs.first().unwrap_or_else(|| fail("no songs"));
            (s.video_id.clone(), format!("{} - {} [{}]", s.artist, s.title, s.duration))
        }
    };
    println!("{label}");

    let route = if c.auth.signed_in() { stream::tv() } else { stream::visionos() };
    let mut t = Timings::default();
    let formats = stream::audio_formats(&c, &route, &video_id, &mut t).unwrap_or_else(|e| fail(&format!("stream: {e}")));
    // AAC in mp4: what symphonia decodes (the webm ones are Opus).
    let f = formats.iter().find(|f| f.itag == 140).or_else(|| formats.iter().find(|f| f.mime.starts_with("audio/mp4")))
        .unwrap_or_else(|| fail("no AAC (audio/mp4) format"));
    println!(
        "resolved in {} ms (player JS {} ms, player API {} ms, JS solve {} ms): itag {}, {} kbps, {:.1} MB",
        t_start.elapsed().as_millis(), t.player_js_ms, t.player_api_ms, t.solve_ms, f.itag, f.bitrate / 1000,
        f.content_length.unwrap_or(0) as f64 / 1e6
    );
    let duration = f.duration_ms.map(|d| d as f64 / 1000.0);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    if f.available_at > now {
        println!("waiting {}s for YouTube's pre-roll ad window", f.available_at - now);
    }
    let src = HttpSource::open(c.agent.clone(), f.url.clone(), f.content_length, f.available_at).unwrap_or_else(|e| fail(&e));
    let progress = src.progress();
    println!("download started {} ms after start", t_start.elapsed().as_millis());

    if decode_only {
        return decode_all(src, duration);
    }

    let t_play = Instant::now();
    let player = Player::start(src).unwrap_or_else(|e| fail(&format!("audio: {e}")));
    player.set_volume(volume);
    println!("device: {} ({} Hz, {} ch)", player.device, player.rate, player.channels);
    let mut first_sound = None;
    let mut seek_pending = seek_at;
    let mut last_print = Instant::now() - Duration::from_secs(1);
    loop {
        std::thread::sleep(Duration::from_millis(50));
        let pos = player.position();
        if first_sound.is_none() && pos > 0.0 {
            first_sound = Some(t_play.elapsed());
            println!("first sound {} ms after the URL was resolved ({} ms after start)",
                t_play.elapsed().as_millis(), t_start.elapsed().as_millis());
        }
        if let Some((at, to)) = seek_pending
            && pos >= at
        {
            println!("seek {at:.1}s -> {to:.1}s");
            player.seek(to);
            seek_pending = None;
        }
        if last_print.elapsed() >= Duration::from_secs(1) {
            last_print = Instant::now();
            let (got, len) = progress.downloaded();
            println!(
                "  {:>6.1}s / {}  buffered {:.1}s  downloaded {:>3}%  underruns {}",
                pos, duration.map_or("?".into(), |d| format!("{d:.1}s")), player.buffered(),
                got * 100 / len.max(1), player.underruns()
            );
        }
        if let Some(e) = player.error() {
            fail(&format!("playback: {e}"));
        }
        if player.finished() {
            println!("finished at {:.1}s", player.position());
            break;
        }
        if seconds.is_some_and(|s| pos >= s) {
            println!("stopped at {pos:.1}s (--seconds)");
            break;
        }
    }
}

/// Decodes every packet with no device, as fast as the download allows.
fn decode_all(src: HttpSource, duration: Option<f64>) {
    use symphonia::core::{codecs::DecoderOptions, formats::FormatOptions, io::MediaSourceStream, meta::MetadataOptions, probe::Hint};
    let t0 = Instant::now();
    let mut hint = Hint::new();
    hint.with_extension("m4a");
    let probed = symphonia::default::get_probe()
        .format(&hint, MediaSourceStream::new(Box::new(src), Default::default()), &FormatOptions::default(), &MetadataOptions::default())
        .unwrap_or_else(|e| fail(&format!("probe: {e}")));
    println!("probed in {} ms", t0.elapsed().as_millis());
    let mut format = probed.format;
    let track = format.default_track().unwrap_or_else(|| fail("no track")).clone();
    let rate = track.codec_params.sample_rate.unwrap_or(0);
    let mut dec = symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default()).unwrap();
    let (mut frames, mut errors, mut peak) = (0u64, 0u64, 0f32);
    while let Ok(p) = format.next_packet() {
        match dec.decode(&p) {
            Ok(buf) => {
                let mut sb = symphonia::core::audio::SampleBuffer::<f32>::new(buf.capacity() as u64, *buf.spec());
                sb.copy_interleaved_ref(buf);
                peak = sb.samples().iter().fold(peak, |m, s| m.max(s.abs()));
                frames += (sb.samples().len() / track.codec_params.channels.map_or(2, |c| c.count())) as u64;
            }
            Err(_) => errors += 1,
        }
    }
    println!(
        "decoded {:.1}s of audio ({} Hz, {} ch, peak {:.2}, {} bad packets) in {} ms; the format says {}",
        frames as f64 / rate.max(1) as f64, rate, track.codec_params.channels.map_or(0, |c| c.count()), peak, errors,
        t0.elapsed().as_millis(), duration.map_or("?".into(), |d| format!("{d:.1}s"))
    );
}

fn fail(msg: &str) -> ! {
    eprintln!("{msg}");
    std::process::exit(1)
}
