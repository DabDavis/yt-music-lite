//! Playback: symphonia decodes (AAC in mp4, itag 140) on a thread into a
//! short queue; cpal's callback plays from it on the default output device.

use crate::source::HttpSource;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CODEC_TYPE_NULL, DecoderOptions};
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::{FormatOptions, SeekMode, SeekTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;

/// Decoded audio kept ahead of the device.
const AHEAD_SECS: f64 = 2.0;

struct Shared {
    queue: Mutex<VecDeque<f32>>,
    cv: Condvar,
    /// Device frames actually played (not silence): the position.
    played: AtomicU64,
    paused: AtomicBool,
    volume: AtomicU32, // f32 bits
    seek_to: Mutex<Option<f64>>,
    /// Decoding has reached the end of the file.
    decoded_all: AtomicBool,
    stop: AtomicBool,
    underruns: AtomicU64,
    error: Mutex<Option<String>>,
}

/// The output stream, only kept so it plays, and dropped to stop it.
/// cpal's macOS stream isn't `Send` (its callbacks aren't), which would
/// keep the engine (shared by the window and its timer) on one thread.
/// Nothing calls into it after it starts, and CoreAudio lets an output
/// unit be stopped and disposed of from any thread.
struct KeepAlive(#[allow(dead_code)] cpal::Stream);
// SAFETY: see above: never used from another thread, only dropped there.
unsafe impl Send for KeepAlive {}

pub struct Player {
    sh: Arc<Shared>,
    _stream: KeepAlive,
    pub rate: u32,
    pub channels: u16,
    pub device: String,
}

impl Player {
    /// Starts playing `src` on the default output device.
    pub fn start(src: HttpSource) -> Result<Player, String> {
        let host = cpal::default_host();
        let device = host.default_output_device().ok_or("no audio output device")?;
        let name = device.name().unwrap_or_else(|_| "?".into());
        // YouTube audio is 44.1 or 48 kHz; ask for 44.1 kHz stereo, else take the default.
        let wanted = 44_100;
        let supported = device
            .supported_output_configs()
            .map_err(|e| e.to_string())?
            .filter(|c| c.channels() == 2 && c.min_sample_rate().0 <= wanted && wanted <= c.max_sample_rate().0)
            .max_by_key(|c| c.sample_format() == SampleFormat::F32);
        let config = match supported {
            Some(c) => c.with_sample_rate(cpal::SampleRate(wanted)),
            None => device.default_output_config().map_err(|e| e.to_string())?,
        };
        let (rate, channels, format) = (config.sample_rate().0, config.channels(), config.sample_format());

        let sh = Arc::new(Shared {
            queue: Mutex::new(VecDeque::new()),
            cv: Condvar::new(),
            played: AtomicU64::new(0),
            paused: AtomicBool::new(false),
            volume: AtomicU32::new(0.7f32.to_bits()),
            seek_to: Mutex::new(None),
            decoded_all: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            underruns: AtomicU64::new(0),
            error: Mutex::new(None),
        });

        let cfg: cpal::StreamConfig = config.into();
        let stream = match format {
            SampleFormat::F32 => build::<f32>(&device, &cfg, sh.clone()),
            SampleFormat::I16 => build::<i16>(&device, &cfg, sh.clone()),
            SampleFormat::U16 => build::<u16>(&device, &cfg, sh.clone()),
            SampleFormat::I32 => build::<i32>(&device, &cfg, sh.clone()),
            f => return Err(format!("unsupported device sample format {f:?}")),
        }?;
        stream.play().map_err(|e| e.to_string())?;

        let sh2 = sh.clone();
        std::thread::Builder::new()
            .name("decode".into())
            .spawn(move || {
                if let Err(e) = decode(src, rate, channels, &sh2) {
                    *sh2.error.lock().unwrap() = Some(e);
                }
                sh2.decoded_all.store(true, Relaxed);
            })
            .map_err(|e| e.to_string())?;

        Ok(Player { sh, _stream: KeepAlive(stream), rate, channels, device: name })
    }

    pub fn position(&self) -> f64 {
        self.sh.played.load(Relaxed) as f64 / self.rate as f64
    }
    /// Seconds decoded but not yet played.
    pub fn buffered(&self) -> f64 {
        self.sh.queue.lock().unwrap().len() as f64 / (self.rate as f64 * self.channels as f64)
    }
    pub fn set_paused(&self, p: bool) {
        self.sh.paused.store(p, Relaxed);
    }
    pub fn paused(&self) -> bool {
        self.sh.paused.load(Relaxed)
    }
    pub fn set_volume(&self, v: f32) {
        self.sh.volume.store(v.clamp(0.0, 1.5).to_bits(), Relaxed);
    }
    pub fn volume(&self) -> f32 {
        f32::from_bits(self.sh.volume.load(Relaxed))
    }
    pub fn seek(&self, secs: f64) {
        *self.sh.seek_to.lock().unwrap() = Some(secs.max(0.0));
        self.sh.cv.notify_all();
    }
    pub fn underruns(&self) -> u64 {
        self.sh.underruns.load(Relaxed)
    }
    pub fn error(&self) -> Option<String> {
        self.sh.error.lock().unwrap().clone()
    }
    /// Decoded to the end and played it all (or failed).
    pub fn finished(&self) -> bool {
        self.sh.decoded_all.load(Relaxed) && self.sh.queue.lock().unwrap().is_empty() && self.sh.seek_to.lock().unwrap().is_none()
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.sh.stop.store(true, Relaxed);
        self.sh.cv.notify_all();
    }
}

fn build<T: SizedSample + FromSample<f32>>(device: &cpal::Device, cfg: &cpal::StreamConfig, sh: Arc<Shared>) -> Result<cpal::Stream, String> {
    let ch = cfg.channels as usize;
    device
        .build_output_stream(
            cfg,
            move |out: &mut [T], _| {
                let silence = T::from_sample(0.0f32);
                if sh.paused.load(Relaxed) {
                    out.fill(silence);
                    return;
                }
                let vol = f32::from_bits(sh.volume.load(Relaxed));
                let mut q = sh.queue.lock().unwrap();
                let n = q.len().min(out.len()) / ch * ch;
                for (o, s) in out.iter_mut().zip(q.drain(..n)) {
                    *o = T::from_sample(s * vol);
                }
                out[n..].fill(silence);
                drop(q);
                if n < out.len() && !sh.decoded_all.load(Relaxed) && sh.played.load(Relaxed) > 0 {
                    sh.underruns.fetch_add(1, Relaxed);
                }
                sh.played.fetch_add((n / ch) as u64, Relaxed);
                sh.cv.notify_all();
            },
            |e| eprintln!("audio device: {e}"),
            None,
        )
        .map_err(|e| e.to_string())
}

/// Converts decoded frames to the device's rate and channel count (linear
/// interpolation; there is nothing to do when the rates already match).
struct Resampler {
    ratio: f64, // source frames per device frame
    pos: f64,   // fractional position into `prev` + current block
    prev: Vec<f32>,
    out_ch: usize,
}

impl Resampler {
    fn new(src_rate: u32, dst_rate: u32, out_ch: usize) -> Resampler {
        Resampler { ratio: src_rate as f64 / dst_rate as f64, pos: 0.0, prev: Vec::new(), out_ch }
    }

    fn reset(&mut self) {
        self.pos = 0.0;
        self.prev.clear();
    }

    /// `input`: interleaved frames of `in_ch` channels. Appends to `out`.
    fn process(&mut self, input: &[f32], in_ch: usize, out: &mut Vec<f32>) {
        // Map channels first: mono is copied to all, stereo to the first two.
        let frame = |f: &[f32], c: usize| -> f32 {
            if in_ch == 1 { f[0] } else if c < in_ch { f[c] } else { 0.0 }
        };
        if self.ratio == 1.0 {
            for f in input.chunks_exact(in_ch) {
                for c in 0..self.out_ch {
                    out.push(frame(f, c));
                }
            }
            return;
        }
        // Prepend the last frame of the previous block so interpolation spans blocks.
        let mut data = std::mem::take(&mut self.prev);
        data.extend_from_slice(input);
        let frames = data.len() / in_ch;
        while self.pos + 1.0 < frames as f64 {
            let i = self.pos as usize;
            let t = (self.pos - i as f64) as f32;
            let (a, b) = (&data[i * in_ch..(i + 1) * in_ch], &data[(i + 1) * in_ch..(i + 2) * in_ch]);
            for c in 0..self.out_ch {
                out.push(frame(a, c) * (1.0 - t) + frame(b, c) * t);
            }
            self.pos += self.ratio;
        }
        let keep = frames - 1;
        self.pos -= keep as f64;
        self.prev = data[keep * in_ch..].to_vec();
    }
}

struct Demux {
    format: Box<dyn symphonia::core::formats::FormatReader>,
    decoder: Box<dyn symphonia::core::codecs::Decoder>,
    track_id: u32,
    rate: u32,
}

fn open(src: HttpSource) -> Result<Demux, String> {
    let mss = MediaSourceStream::new(Box::new(src), Default::default());
    let mut hint = Hint::new();
    hint.with_extension("m4a");
    let probed = symphonia::default::get_probe()
        .format(&hint, mss, &FormatOptions { enable_gapless: true, ..Default::default() }, &MetadataOptions::default())
        .map_err(|e| format!("probe: {e}"))?;
    let format = probed.format;
    let track = format.tracks().iter().find(|t| t.codec_params.codec != CODEC_TYPE_NULL).ok_or("no audio track")?;
    let (track_id, rate) = (track.id, track.codec_params.sample_rate.unwrap_or(44_100));
    let decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| format!("codec: {e}"))?;
    Ok(Demux { format, decoder, track_id, rate })
}

fn decode(src: HttpSource, dev_rate: u32, dev_ch: u16, sh: &Shared) -> Result<(), String> {
    // A handle on the download for reopening at a seek; the reader gets its own.
    let origin = src.reopen();
    drop(src);
    let Demux { mut format, mut decoder, track_id, rate: src_rate } = open(origin.reopen())?;
    let mut rs = Resampler::new(src_rate, dev_rate, dev_ch as usize);
    let limit = (AHEAD_SECS * dev_rate as f64 * dev_ch as f64) as usize;
    let mut sbuf: Option<SampleBuffer<f32>> = None;
    let mut out = Vec::new();

    loop {
        if sh.stop.load(Relaxed) {
            return Ok(());
        }
        if let Some(t) = sh.seek_to.lock().unwrap().take() {
            // Always from a fresh reader: it can only seek forward (the bytes
            // already downloaded make the reopen instant).
            let d = open(origin.reopen())?;
            (format, decoder) = (d.format, d.decoder);
            let to = SeekTo::Time { time: Time::from(t), track_id: Some(track_id) };
            match format.seek(SeekMode::Coarse, to) {
                Ok(seeked) => {
                    decoder.reset();
                    rs.reset();
                    sh.queue.lock().unwrap().clear();
                    let secs = seeked.actual_ts as f64 / src_rate as f64;
                    sh.played.store((secs * dev_rate as f64) as u64, Relaxed);
                    sh.decoded_all.store(false, Relaxed);
                }
                Err(e) => eprintln!("seek: {e}"),
            }
        }
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                // The end; stay alive for a seek back until stopped.
                sh.decoded_all.store(true, Relaxed);
                let q = sh.queue.lock().unwrap();
                let _ = sh.cv.wait_timeout(q, Duration::from_millis(100));
                if sh.seek_to.lock().unwrap().is_some() {
                    continue;
                }
                if sh.stop.load(Relaxed) {
                    return Ok(());
                }
                continue;
            }
            Err(e) => return Err(format!("read: {e}")),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let buf = match decoder.decode(&packet) {
            Ok(b) => b,
            Err(SymError::DecodeError(_)) => continue, // a bad frame: skip it
            Err(e) => return Err(format!("decode: {e}")),
        };
        let spec = *buf.spec();
        let sb = sbuf.get_or_insert_with(|| SampleBuffer::new(buf.capacity() as u64, spec));
        if sb.capacity() < buf.capacity() * spec.channels.count() {
            *sb = SampleBuffer::new(buf.capacity() as u64, spec);
        }
        sb.copy_interleaved_ref(buf);
        out.clear();
        rs.process(sb.samples(), spec.channels.count(), &mut out);

        // Wait for room, but wake for a seek or stop.
        let mut q = sh.queue.lock().unwrap();
        while q.len() > limit && !sh.stop.load(Relaxed) && sh.seek_to.lock().unwrap().is_none() {
            q = sh.cv.wait_timeout(q, Duration::from_millis(100)).unwrap().0;
        }
        if sh.seek_to.lock().unwrap().is_none() {
            q.extend(out.iter().copied());
        }
    }
}
