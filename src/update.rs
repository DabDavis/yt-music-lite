//! The updater: a release build (one CI made, with `YTM_UPDATES` baked in)
//! follows the latest GitHub release and puts a newer version in its own
//! place, then restarts into it.
//!
//! Each release has an `update.txt` (`release.yml` writes it):
//!
//! ```text
//! version 0.3.0
//! linux-x86_64 ytm-x86_64-linux <sha256> <size>
//! windows-x86_64 ytm-x86_64-windows.exe <sha256> <size>
//! macos ytm-macos-universal <sha256> <size>
//! ```
//!
//! At start (`start`) and every `EVERY` after, a thread reads it. A newer
//! version's program is downloaded beside this one (`<exe>.new`), held to
//! that size and SHA-256, and put in this one's place by two renames, the
//! running program aside to `<exe>.old` first: a running program is never
//! written to (Windows refuses), and a failure between the two puts the old
//! one back. Then the window restarts into it (`restart`, same arguments)
//! at once if nothing is playing, else it asks (Restart now / Later), so a
//! song isn't cut off. The next start removes `<exe>.old`. A failure
//! anywhere leaves the program as it was.
//!
//! A build made anywhere else (`cargo build`) never updates itself; nor
//! with `YTM_NO_UPDATE=1`, nor where the program's folder can't be written
//! (installed by a package manager). macOS: the program inside `ytm.app`
//! is replaced. Android can't replace itself: the app downloads the APK
//! and Android's installer asks (see the Android app).
//!
//! Testing: `YTM_UPDATE_URL=<base>` reads `<base>update.txt` and the files
//! beside it instead of the release (`python3 -m http.server`), and a build
//! with `YTM_UPDATES=1` in its environment at build time follows it.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Set by the release build in CI; absent from any other build.
const ENABLED: Option<&str> = option_env!("YTM_UPDATES");
const RELEASE: &str = "https://github.com/DabDavis/yt-music-lite/releases/latest/download/";
const EVERY: Duration = Duration::from_secs(6 * 3600);

/// This platform's line in `update.txt`.
pub const PLATFORM: Option<&str> = if cfg!(target_os = "android") {
    Some("android")
} else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
    Some("linux-x86_64")
} else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
    Some("linux-aarch64")
} else if cfg!(all(windows, target_arch = "x86_64")) {
    Some("windows-x86_64")
} else if cfg!(target_os = "macos") {
    Some("macos")
} else {
    None
};

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Off,
    Checking,
    UpToDate,
    Downloading { version: String, got: u64, total: u64 },
    /// The new version is in place (Android: downloaded, at `path`).
    Ready { version: String, path: PathBuf },
    Failed(String),
}

static STATE: Mutex<State> = Mutex::new(State::Off);
/// The answer "Later" was given to this version: don't ask again for it.
static DECLINED: Mutex<Option<String>> = Mutex::new(None);

pub fn state() -> State {
    STATE.lock().map(|s| s.clone()).unwrap_or(State::Off)
}

fn set(s: State) {
    if let Ok(mut g) = STATE.lock() {
        *g = s;
    }
}

/// Whether this build updates itself.
pub fn enabled() -> bool {
    (ENABLED.is_some() || std::env::var_os("YTM_UPDATE_URL").is_some())
        && PLATFORM.is_some()
        && std::env::var_os("YTM_NO_UPDATE").is_none_or(|v| v != "1")
}

/// Starts the updater thread (once). `dir`: where Android keeps the APK.
pub fn start(on_change: impl Fn() + Send + 'static, apk_dir: Option<PathBuf>) {
    static STARTED: std::sync::Once = std::sync::Once::new();
    if !enabled() {
        return;
    }
    STARTED.call_once(|| {
        if let Ok(exe) = std::env::current_exe() {
            let _ = std::fs::remove_file(sibling(&exe, "old"));
        }
        std::thread::Builder::new()
            .name("ytm-update".into())
            .spawn(move || {
                loop {
                    if !matches!(state(), State::Ready { .. }) {
                        set(State::Checking);
                        let r = check(&on_change, apk_dir.as_deref());
                        set(match r {
                            Ok(s) => s,
                            Err(e) => State::Failed(e),
                        });
                        on_change();
                    }
                    std::thread::sleep(EVERY);
                }
            })
            .ok();
    });
}

/// The user said Later to this version.
pub fn decline(version: &str) {
    if let Ok(mut d) = DECLINED.lock() {
        *d = Some(version.to_string());
    }
}

/// A version ready and not declined: ask about it.
pub fn ask() -> Option<String> {
    match state() {
        State::Ready { version, .. } if DECLINED.lock().ok().and_then(|d| d.clone()).as_deref() != Some(&version) => Some(version),
        _ => None,
    }
}

/// Starts the program now in place, with the same arguments, and exits.
#[cfg(not(target_os = "android"))]
pub fn restart() -> ! {
    // The path the new program went to: the running one's own path
    // (current_exe) follows it to `<exe>.old` on Linux.
    let exe = match state() {
        State::Ready { path, .. } => path,
        _ => std::env::current_exe().unwrap_or_default(),
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let _ = std::process::Command::new(&exe).args(&args).env("YTM_UPDATED", VERSION).spawn();
    std::process::exit(0);
}

struct Line {
    file: String,
    sha256: String,
    size: u64,
}

fn base() -> String {
    std::env::var("YTM_UPDATE_URL").unwrap_or_else(|_| RELEASE.to_string())
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_body(Some(Duration::from_secs(60)))
        .build()
        .into()
}

/// "0.10.2" > "0.9.7".
pub fn newer(a: &str, b: &str) -> bool {
    let parse = |v: &str| v.trim_start_matches('v').split('.').map(|p| p.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    parse(a) > parse(b)
}

/// The manifest's version and this platform's line.
fn manifest(text: &str) -> Result<(String, Line), String> {
    let mut version = None;
    let mut line = None;
    for l in text.lines() {
        let f: Vec<&str> = l.split_whitespace().collect();
        match f.as_slice() {
            ["version", v] => version = Some(v.to_string()),
            [p, file, sha, size] if Some(*p) == PLATFORM => {
                line = Some(Line { file: file.to_string(), sha256: sha.to_lowercase(), size: size.parse().map_err(|_| "bad size")? })
            }
            _ => {}
        }
    }
    let version = version.ok_or("update.txt has no version")?;
    let line = line.ok_or_else(|| format!("update.txt has no {} build", PLATFORM.unwrap_or("?")))?;
    Ok((version, line))
}

fn check(on_change: &dyn Fn(), apk_dir: Option<&Path>) -> Result<State, String> {
    let agent = agent();
    let text = agent
        .get(&format!("{}update.txt", base()))
        .call()
        .map_err(|e| format!("can't check for updates: {e}"))?
        .body_mut()
        .read_to_string()
        .map_err(|e| e.to_string())?;
    let (version, line) = manifest(&text)?;
    if !newer(&version, VERSION) {
        return Ok(State::UpToDate);
    }
    let target = match apk_dir {
        Some(dir) => dir.join(format!("ytm-{version}.apk")),
        None => std::env::current_exe().map_err(|e| e.to_string())?.canonicalize().map_err(|e| e.to_string())?,
    };
    // Android: downloaded already (an earlier start).
    if apk_dir.is_some() && std::fs::metadata(&target).is_ok_and(|m| m.len() == line.size) && sha256_file(&target).as_deref() == Some(line.sha256.as_str()) {
        return Ok(State::Ready { version, path: target });
    }
    let new = sibling(&target, "new");
    download(&agent, &format!("{}{}", base(), line.file), &new, &line, &version, on_change)?;
    if apk_dir.is_none() {
        swap(&target, &new)?;
    } else {
        std::fs::rename(&new, &target).map_err(|e| e.to_string())?;
    }
    Ok(State::Ready { version, path: target })
}

/// `<path>.<ext>` ("ytm.exe" -> "ytm.exe.new").
fn sibling(path: &Path, ext: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(".");
    s.push(ext);
    PathBuf::from(s)
}

fn download(agent: &ureq::Agent, url: &str, to: &Path, line: &Line, version: &str, on_change: &dyn Fn()) -> Result<(), String> {
    use sha2::Digest;
    let fail = |e: String| {
        let _ = std::fs::remove_file(to);
        e
    };
    let mut r = agent.get(url).call().map_err(|e| format!("can't download the update: {e}"))?;
    let mut body = r.body_mut().with_config().limit(line.size + 1).reader();
    let mut f = std::fs::File::create(to).map_err(|e| format!("can't write {}: {e} (is the program's folder read-only?)", to.display()))?;
    let mut hash = sha2::Sha256::new();
    let mut got = 0u64;
    let mut buf = vec![0u8; 64 * 1024];
    let mut last = std::time::Instant::now();
    loop {
        let n = body.read(&mut buf).map_err(|e| fail(format!("download cut off: {e}")))?;
        if n == 0 {
            break;
        }
        f.write_all(&buf[..n]).map_err(|e| fail(e.to_string()))?;
        hash.update(&buf[..n]);
        got += n as u64;
        if last.elapsed() > Duration::from_millis(250) {
            last = std::time::Instant::now();
            set(State::Downloading { version: version.to_string(), got, total: line.size });
            on_change();
        }
    }
    f.sync_all().map_err(|e| fail(e.to_string()))?;
    drop(f);
    let sum: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if got != line.size || sum != line.sha256 {
        return Err(fail(format!("the update didn't match its checksum ({got} of {} bytes)", line.size)));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(to, std::fs::Permissions::from_mode(0o755)).map_err(|e| fail(e.to_string()))?;
    }
    Ok(())
}

fn sha256_file(p: &Path) -> Option<String> {
    use sha2::Digest;
    let mut f = std::fs::File::open(p).ok()?;
    let mut hash = sha2::Sha256::new();
    std::io::copy(&mut f, &mut hash).ok()?;
    Some(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Puts `new` in `exe`'s place: `exe` aside to `.old`, then `new` in, the
/// old one back if that fails.
fn swap(exe: &Path, new: &Path) -> Result<(), String> {
    let old = sibling(exe, "old");
    let _ = std::fs::remove_file(&old);
    std::fs::rename(exe, &old).map_err(|e| {
        let _ = std::fs::remove_file(new);
        format!("can't replace {}: {e}", exe.display())
    })?;
    if let Err(e) = std::fs::rename(new, exe) {
        let _ = std::fs::rename(&old, exe);
        let _ = std::fs::remove_file(new);
        return Err(format!("can't replace {}: {e}", exe.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(newer("0.10.0", "0.9.9"));
        assert!(newer("v1.0.0", "0.99.0"));
        assert!(!newer("0.2.0", "0.2.0"));
        assert!(!newer("0.1.9", "0.2.0"));
    }

    #[test]
    fn reads_manifest() {
        let p = PLATFORM.unwrap();
        let t = format!("version 0.3.0\nother-os x y 1\n{p} ytm-file ABCDEF 1234\n");
        let (v, l) = manifest(&t).unwrap();
        assert_eq!((v.as_str(), l.file.as_str(), l.sha256.as_str(), l.size), ("0.3.0", "ytm-file", "abcdef", 1234));
        assert!(manifest("version 0.3.0\n").is_err());
    }

    #[test]
    fn swaps_and_restores() {
        let dir = std::env::temp_dir().join(format!("ytm-swap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (exe, new) = (dir.join("ytm"), dir.join("ytm.new"));
        std::fs::write(&exe, "old").unwrap();
        std::fs::write(&new, "new").unwrap();
        swap(&exe, &new).unwrap();
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(dir.join("ytm.old")).unwrap(), "old");
        assert!(!new.exists());
        // No new file: the program stays as it was.
        assert!(swap(&exe, &new).is_err());
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "new");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
