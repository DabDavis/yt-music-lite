//! A stream URL as a seekable byte source for the decoder.
//!
//! A background thread fetches the file in ranged chunks (YouTube throttles
//! long unranged reads) into one buffer the size of the file; reads block until
//! their bytes are there. A seek past what is downloaded moves the download to
//! the new position, and the gaps are filled in afterwards.

use std::io::{self, Read, Seek, SeekFrom};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

const CHUNK: u64 = 1 << 20;

struct State {
    buf: Vec<u8>,
    /// Downloaded byte ranges, sorted and merged: [start, end).
    have: Vec<(u64, u64)>,
    /// Where the reader is: the downloader works forward from here.
    want: u64,
    error: Option<String>,
    stop: bool,
}

impl State {
    /// The end of the downloaded range holding `pos`, if one does.
    fn filled_to(&self, pos: u64) -> Option<u64> {
        self.have.iter().find(|&&(a, b)| a <= pos && pos < b).map(|&(_, b)| b)
    }

    /// The next missing range to fetch: first after `want`, then any gap.
    fn next_gap(&self, len: u64) -> Option<(u64, u64)> {
        let gap_from = |from: u64| -> Option<(u64, u64)> {
            let mut start = from;
            for &(a, b) in &self.have {
                if b <= start {
                    continue;
                }
                if a > start {
                    return Some((start, a.min(start + CHUNK)));
                }
                start = b;
            }
            (start < len).then(|| (start, len.min(start + CHUNK)))
        };
        gap_from(self.want).or_else(|| gap_from(0))
    }

    fn add(&mut self, a: u64, b: u64) {
        self.have.push((a, b));
        self.have.sort();
        let mut merged: Vec<(u64, u64)> = Vec::with_capacity(self.have.len());
        for &(a, b) in &self.have {
            match merged.last_mut() {
                Some(last) if a <= last.1 => last.1 = last.1.max(b),
                _ => merged.push((a, b)),
            }
        }
        self.have = merged;
    }
}

struct Shared {
    state: Mutex<State>,
    cv: Condvar,
    /// Open HttpSources on this buffer; the download stops when none are left.
    readers: std::sync::atomic::AtomicUsize,
}

pub struct HttpSource {
    shared: Arc<Shared>,
    pos: u64,
    len: u64,
}

/// For a status line: bytes downloaded and the file's size.
#[derive(Clone)]
pub struct Progress(Arc<Shared>, u64);

impl Progress {
    pub fn downloaded(&self) -> (u64, u64) {
        let s = self.0.state.lock().unwrap();
        (s.have.iter().map(|(a, b)| b - a).sum(), self.1)
    }
}

impl HttpSource {
    /// `len`: the file's size (the format's contentLength), or None to ask the server.
    /// `available_at`: unix seconds before which the URL will refuse (a pre-roll ad's
    /// wait): the download starts then, and reads block until it does. Only a
    /// missing `len` makes this call itself touch the network.
    pub fn open(agent: ureq::Agent, url: String, len: Option<u64>, available_at: u64) -> Result<HttpSource, String> {
        let len = match len {
            Some(l) => l,
            None => probe_len(&agent, &url)?,
        };
        let shared = Arc::new(Shared {
            state: Mutex::new(State { buf: vec![0; len as usize], have: Vec::new(), want: 0, error: None, stop: false }),
            cv: Condvar::new(),
            readers: 1.into(),
        });
        let sh = shared.clone();
        std::thread::Builder::new()
            .name("download".into())
            .spawn(move || download(agent, url, len, available_at, sh))
            .map_err(|e| e.to_string())?;
        Ok(HttpSource { shared, pos: 0, len })
    }

    /// Another reader over the same download, from the start (symphonia's
    /// mp4 reader cannot go backwards: a seek back reopens it on one of these).
    pub fn reopen(&self) -> HttpSource {
        self.shared.readers.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.shared.state.lock().unwrap().want = 0;
        HttpSource { shared: self.shared.clone(), pos: 0, len: self.len }
    }

    pub fn progress(&self) -> Progress {
        Progress(self.shared.clone(), self.len)
    }
}

impl Drop for HttpSource {
    fn drop(&mut self) {
        if self.shared.readers.fetch_sub(1, std::sync::atomic::Ordering::SeqCst) == 1 {
            self.shared.state.lock().unwrap().stop = true;
            self.shared.cv.notify_all();
        }
    }
}

fn probe_len(agent: &ureq::Agent, url: &str) -> Result<u64, String> {
    let r = agent.get(url).header("Range", "bytes=0-0").call().map_err(|e| e.to_string())?;
    let cr = r.headers().get("content-range").and_then(|v| v.to_str().ok()).unwrap_or("");
    cr.rsplit('/').next().and_then(|n| n.parse().ok()).ok_or_else(|| format!("no length (HTTP {})", r.status()))
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()
}

fn download(agent: ureq::Agent, url: String, len: u64, available_at: u64, sh: Arc<Shared>) {
    // Before the ad window ends the URL only answers 403. Reads block meanwhile.
    while now() < available_at {
        if sh.state.lock().unwrap().stop {
            return;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let mut failures = 0;
    loop {
        let (start, end) = {
            let s = sh.state.lock().unwrap();
            if s.stop {
                return;
            }
            match s.next_gap(len) {
                Some(g) => g,
                None => return, // all of it
            }
        };
        match fetch(&agent, &url, start, end, &sh) {
            Ok(()) => failures = 0,
            // Still inside the ad wait (YouTube's clock and ours differ by a
            // second or two): try again shortly, without counting it.
            Err(e) if e == "HTTP 403" && now() < available_at + 5 => std::thread::sleep(Duration::from_millis(300)),
            Err(e) => {
                failures += 1;
                if failures >= 4 {
                    sh.state.lock().unwrap().error = Some(e);
                    sh.cv.notify_all();
                    return;
                }
                std::thread::sleep(Duration::from_millis(500 * failures));
            }
        }
    }
}

/// One ranged GET into the buffer, published as it arrives. Gives up early
/// (Ok) when the reader seeks somewhere this chunk will not reach soon.
fn fetch(agent: &ureq::Agent, url: &str, start: u64, end: u64, sh: &Shared) -> Result<(), String> {
    let r = agent.get(url).header("Range", &format!("bytes={start}-{}", end - 1)).call().map_err(|e| e.to_string())?;
    let status = r.status().as_u16();
    if status != 206 && !(status == 200 && start == 0) {
        return Err(format!("HTTP {status}"));
    }
    let mut body = r.into_body().into_reader();
    let mut tmp = vec![0u8; 64 << 10];
    let mut at = start;
    while at < end {
        let n = body.read(&mut tmp).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        let n = n.min((end - at) as usize);
        let mut s = sh.state.lock().unwrap();
        s.buf[at as usize..at as usize + n].copy_from_slice(&tmp[..n]);
        s.add(at, at + n as u64);
        at += n as u64;
        // The reader is waiting on a byte this chunk will not bring.
        let abandon = s.stop || (s.filled_to(s.want).is_none() && (s.want < start || s.want >= end));
        drop(s);
        sh.cv.notify_all();
        if abandon {
            return Ok(());
        }
    }
    if at < end && at == start {
        return Err("empty response".into());
    }
    Ok(())
}

impl Read for HttpSource {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.len || out.is_empty() {
            return Ok(0);
        }
        let mut s = self.shared.state.lock().unwrap();
        loop {
            if let Some(to) = s.filled_to(self.pos) {
                let n = ((to - self.pos) as usize).min(out.len());
                out[..n].copy_from_slice(&s.buf[self.pos as usize..self.pos as usize + n]);
                self.pos += n as u64;
                s.want = self.pos;
                return Ok(n);
            }
            if let Some(e) = &s.error {
                return Err(io::Error::other(e.clone()));
            }
            s = self.shared.cv.wait_timeout(s, Duration::from_millis(200)).unwrap().0;
        }
    }
}

impl Seek for HttpSource {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let pos = match to {
            SeekFrom::Start(p) => p as i64,
            SeekFrom::End(d) => self.len as i64 + d,
            SeekFrom::Current(d) => self.pos as i64 + d,
        };
        if pos < 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "seek before start"));
        }
        self.pos = pos as u64;
        self.shared.state.lock().unwrap().want = self.pos;
        self.shared.cv.notify_all();
        Ok(self.pos)
    }
}

impl symphonia::core::io::MediaSource for HttpSource {
    /// Seek works, but says no: symphonia's mp4 reader, given a seekable
    /// source, walks every fragment header in the file before the first packet
    /// (YouTube's audio is fragmented mp4, ~37 fragments a song), which means
    /// waiting for the whole download. Unseekable, it starts at the first
    /// fragment and reads the rest as it plays; its seeks still move this
    /// source's position.
    fn is_seekable(&self) -> bool {
        false
    }
    fn byte_len(&self) -> Option<u64> {
        Some(self.len)
    }
}
