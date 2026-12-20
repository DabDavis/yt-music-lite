//! Sign-in: copies the YouTube/Google cookies out of a browser profile on
//! this computer into cookies.txt in the config dir (readable only by the
//! user), or imports a cookies.txt exported by a browser extension.
//!
//! Firefox keeps cookies in plain SQLite, on every OS. Chromium-family
//! browsers encrypt each value, differently per OS:
//! - Linux: AES-128-CBC; "v10" with a fixed key, "v11" with a key from a
//!   password in the desktop keyring (Secret Service: GNOME Keyring,
//!   KeePassXC, KWallet's bridge).
//! - macOS: AES-128-CBC ("v10") with a key from a Keychain password.
//! - Windows: AES-256-GCM ("v10"/"v11") with a key kept in the profile's
//!   "Local State", itself encrypted with DPAPI (the user's login). Chrome
//!   127+ adds "v20" ("app-bound") values that only Chrome itself can
//!   decrypt: for those, use Firefox or import a cookies.txt.
//! From database version 24 a decrypted value starts with a 32-byte hash of
//! its domain.

use aes::cipher::{BlockDecryptMut, KeyIvInit, block_padding::Pkcs7};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// A Chromium-family browser: where it keeps its data on each OS, and the
/// names its cookie key goes by.
#[derive(Debug, PartialEq)]
#[allow(dead_code)] // each OS reads only its own fields
pub struct Browser {
    pub name: &'static str,
    /// Under the config dir (~/.config) on Linux.
    linux: &'static str,
    /// Snap and flatpak installs, under the home dir.
    linux_extra: &'static [&'static str],
    /// Under ~/Library/Application Support on macOS.
    mac: &'static str,
    /// Under %LOCALAPPDATA% on Windows.
    windows: &'static str,
    /// Keyring item label ("<x> Safe Storage") and Secret Service attribute
    /// application=<app> on Linux; Keychain service "<x> Safe Storage" and
    /// account <mac_account> on macOS.
    safe_storage: &'static str,
    app: &'static str,
    mac_account: &'static str,
}

pub static CHROMIUM_FAMILY: [Browser; 5] = [
    Browser {
        name: "Chrome",
        linux: "google-chrome",
        linux_extra: &[".var/app/com.google.Chrome/config/google-chrome"],
        mac: "Google/Chrome",
        windows: "Google/Chrome/User Data",
        safe_storage: "Chrome",
        app: "chrome",
        mac_account: "Chrome",
    },
    Browser {
        name: "Chromium",
        linux: "chromium",
        linux_extra: &["snap/chromium/common/chromium", ".var/app/org.chromium.Chromium/config/chromium"],
        mac: "Chromium",
        windows: "Chromium/User Data",
        safe_storage: "Chromium",
        app: "chromium",
        mac_account: "Chromium",
    },
    Browser {
        name: "Brave",
        linux: "BraveSoftware/Brave-Browser",
        linux_extra: &[".var/app/com.brave.Browser/config/BraveSoftware/Brave-Browser"],
        mac: "BraveSoftware/Brave-Browser",
        windows: "BraveSoftware/Brave-Browser/User Data",
        safe_storage: "Brave",
        app: "brave",
        mac_account: "Brave",
    },
    Browser {
        name: "Edge",
        linux: "microsoft-edge",
        linux_extra: &[],
        mac: "Microsoft Edge",
        windows: "Microsoft/Edge/User Data",
        safe_storage: "Microsoft Edge",
        app: "microsoft-edge",
        mac_account: "Microsoft Edge",
    },
    Browser {
        name: "Vivaldi",
        linux: "vivaldi",
        linux_extra: &[],
        mac: "Vivaldi",
        windows: "Vivaldi/User Data",
        safe_storage: "Chrome",
        app: "chrome",
        mac_account: "Vivaldi",
    },
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Firefox,
    Chromium(&'static Browser),
}

/// A browser profile with a cookie store.
#[derive(Clone, Debug)]
pub struct Profile {
    /// "Firefox", "Chromium", ...
    pub browser: &'static str,
    /// The profile's name ("default-esr", "Default", "Profile 1").
    pub name: String,
    pub kind: Kind,
    pub cookies: PathBuf,
    /// The browser's data dir (Chromium: holds "Local State").
    pub user_data: PathBuf,
    /// When its cookie store last changed: the most recently used first.
    pub modified: SystemTime,
}

impl Profile {
    pub fn label(&self) -> String {
        format!("{} ({})", self.browser, self.name)
    }
}

pub struct Cookie {
    pub domain: String,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
    /// Unix seconds; 0 for a session cookie.
    pub expires: u64,
    pub name: String,
    pub value: String,
}

fn modified(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).ok().map(|m| m.modified().unwrap_or(SystemTime::UNIX_EPOCH))
}

/// `base` joined with a relative path written with `/`, one part at a
/// time, so Windows shows it with its own separator.
fn sub(base: PathBuf, rel: &str) -> PathBuf {
    rel.split('/').fold(base, |p, part| p.join(part))
}

/// Where Firefox keeps profiles on this OS.
fn firefox_roots() -> Vec<PathBuf> {
    let (home, config) = (dirs::home_dir().unwrap_or_default(), dirs::config_dir().unwrap_or_default());
    if cfg!(windows) {
        vec![sub(config, "Mozilla/Firefox/Profiles")] // %APPDATA%
    } else if cfg!(target_os = "macos") {
        vec![sub(config, "Firefox/Profiles")] // ~/Library/Application Support
    } else {
        vec![
            home.join(".mozilla/firefox"),
            config.join("mozilla/firefox"), // Firefox 147+ (XDG)
            home.join("snap/firefox/common/.mozilla/firefox"),
            home.join(".var/app/org.mozilla.firefox/.mozilla/firefox"),
        ]
    }
}

/// Where a Chromium-family browser keeps its data on this OS.
fn chromium_roots(b: &Browser) -> Vec<PathBuf> {
    let home = dirs::home_dir().unwrap_or_default();
    if cfg!(windows) {
        vec![sub(dirs::data_local_dir().unwrap_or_default(), b.windows)] // %LOCALAPPDATA%
    } else if cfg!(target_os = "macos") {
        vec![sub(dirs::config_dir().unwrap_or_default(), b.mac)]
    } else {
        let mut v = vec![dirs::config_dir().unwrap_or_default().join(b.linux)];
        v.extend(b.linux_extra.iter().map(|r| home.join(r)));
        v
    }
}

/// Every profile with a cookie store, most recently used first.
pub fn profiles() -> Vec<Profile> {
    let mut out = Vec::new();
    for root in firefox_roots() {
        let Ok(entries) = std::fs::read_dir(&root) else { continue };
        for e in entries.flatten() {
            let cookies = e.path().join("cookies.sqlite");
            if let Some(m) = modified(&cookies) {
                // "enrpy0kn.default-esr" -> "default-esr"
                let dir_name = e.file_name().to_string_lossy().into_owned();
                let name = dir_name.split_once('.').map_or(dir_name.clone(), |(_, n)| n.to_string());
                out.push(Profile { browser: "Firefox", name, kind: Kind::Firefox, cookies, user_data: root.clone(), modified: m });
            }
        }
    }
    for b in &CHROMIUM_FAMILY {
        for root in chromium_roots(b) {
            let Ok(entries) = std::fs::read_dir(&root) else { continue };
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if name != "Default" && !name.starts_with("Profile ") {
                    continue;
                }
                for cookies in [e.path().join("Network").join("Cookies"), e.path().join("Cookies")] {
                    if let Some(m) = modified(&cookies) {
                        out.push(Profile {
                            browser: b.name,
                            name: name.clone(),
                            kind: Kind::Chromium(b),
                            cookies,
                            user_data: root.clone(),
                            modified: m,
                        });
                        break;
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| b.modified.cmp(&a.modified));
    out
}

/// Finds a profile by "firefox", "chromium", "chromium:Profile 1", ...
/// (the most recently used one when no profile is named).
pub fn find(spec: &str) -> Option<Profile> {
    let (browser, profile) = spec.split_once(':').map_or((spec, None), |(b, p)| (b, Some(p)));
    profiles().into_iter().find(|p| {
        p.browser.eq_ignore_ascii_case(browser) && profile.is_none_or(|n| p.name.eq_ignore_ascii_case(n) || p.cookies.to_string_lossy().contains(n))
    })
}

/// A copy of the store (and its WAL) in a private temp dir: the browser may
/// be running and holding the database.
struct TempCopy(PathBuf);

impl TempCopy {
    fn of(db: &Path, browser: &str) -> Result<(TempCopy, PathBuf), String> {
        let dir = std::env::temp_dir().join(format!("ytm-login-{}", std::process::id()));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        }
        let copy = TempCopy(dir.clone());
        let to = dir.join("cookies.db");
        if let Err(e) = std::fs::copy(db, &to) {
            // Windows: a running Chromium keeps its cookie file locked.
            let hint = if cfg!(windows) { format!(" (close {browser} and try again)") } else { String::new() };
            return Err(format!("can't read {}: {e}{hint}", db.display()));
        }
        for ext in ["-wal", "-shm"] {
            let side = PathBuf::from(format!("{}{ext}", db.display()));
            if side.exists() {
                let _ = std::fs::copy(&side, dir.join(format!("cookies.db{ext}")));
            }
        }
        Ok((copy, to))
    }
}

impl Drop for TempCopy {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn wanted(domain: &str) -> bool {
    let d = domain.trim_start_matches('.');
    d == "youtube.com" || d.ends_with(".youtube.com") || d == "google.com" || d.ends_with(".google.com")
}

/// The profile's YouTube and Google cookies.
pub fn read(p: &Profile) -> Result<Vec<Cookie>, String> {
    let (_copy, db) = TempCopy::of(&p.cookies, p.browser)?;
    let conn = rusqlite::Connection::open(&db).map_err(|e| e.to_string())?;
    match p.kind {
        Kind::Firefox => read_firefox(&conn),
        Kind::Chromium(b) => read_chromium(&conn, b, &p.user_data),
    }
}

fn read_firefox(conn: &rusqlite::Connection) -> Result<Vec<Cookie>, String> {
    // Container tabs (userContextId) keep their own cookies: use the default ones.
    let mut st = conn
        .prepare(
            "SELECT host, path, isSecure, isHttpOnly, expiry, name, value FROM moz_cookies
             WHERE (host LIKE '%youtube.com' OR host LIKE '%google.com')
               AND originAttributes NOT LIKE '%userContextId=%'",
        )
        .map_err(|e| e.to_string())?;
    let rows = st
        .query_map([], |r| {
            let expiry: i64 = r.get(4)?;
            // Newer Firefox stores milliseconds.
            let expires = if expiry > 100_000_000_000 { expiry / 1000 } else { expiry };
            Ok(Cookie {
                domain: r.get(0)?,
                path: r.get(1)?,
                secure: r.get::<_, i64>(2)? != 0,
                http_only: r.get::<_, i64>(3)? != 0,
                expires: expires.max(0) as u64,
                name: r.get(5)?,
                value: r.get(6)?,
            })
        })
        .map_err(|e| e.to_string())?;
    Ok(rows.filter_map(Result::ok).filter(|c| wanted(&c.domain)).collect())
}

fn read_chromium(conn: &rusqlite::Connection, b: &'static Browser, user_data: &Path) -> Result<Vec<Cookie>, String> {
    let version: i64 = conn
        .query_row("SELECT value FROM meta WHERE key = 'version'", [], |r| r.get::<_, String>(0))
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut st = conn
        .prepare(
            "SELECT host_key, path, is_secure, is_httponly, expires_utc, name, value, encrypted_value FROM cookies
             WHERE host_key LIKE '%youtube.com' OR host_key LIKE '%google.com'",
        )
        .map_err(|e| e.to_string())?;
    let rows: Vec<(Cookie, Vec<u8>)> = st
        .query_map([], |r| {
            let utc: i64 = r.get(4)?;
            // Microseconds since 1601-01-01.
            let expires = if utc > 0 { (utc / 1_000_000 - 11_644_473_600).max(0) as u64 } else { 0 };
            Ok((
                Cookie {
                    domain: r.get(0)?,
                    path: r.get(1)?,
                    secure: r.get::<_, i64>(2)? != 0,
                    http_only: r.get::<_, i64>(3)? != 0,
                    expires,
                    name: r.get(5)?,
                    value: r.get(6)?,
                },
                r.get(7)?,
            ))
        })
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .filter(|(c, _)| wanted(&c.domain))
        .collect();

    let mut keys = Keys::new(b, user_data);
    let mut out = Vec::new();
    for (mut c, enc) in rows {
        if c.value.is_empty() && !enc.is_empty() {
            // Usually all or nothing (one key for the whole store): stop at the first failure.
            c.value = keys.decrypt(&enc, version)?;
        }
        out.push(c);
    }
    Ok(out)
}

// --- Chromium value decryption ----------------------------------------------

/// A key a value may be encrypted with.
#[derive(Clone)]
enum Cipher {
    /// AES-128-CBC, IV of 16 spaces (Linux, macOS).
    Cbc([u8; 16]),
    /// AES-256-GCM, 12-byte nonce first, 16-byte tag last (Windows).
    #[cfg_attr(not(windows), allow(dead_code))]
    Gcm([u8; 32]),
}

/// Chromium's PBKDF2-SHA1 key derivation ("saltysalt", 16 bytes).
fn derive(password: &[u8], rounds: u32) -> [u8; 16] {
    let mut key = [0u8; 16];
    pbkdf2::pbkdf2_hmac::<sha1::Sha1>(password, b"saltysalt", rounds, &mut key);
    key
}

fn cbc_decrypt(key: &[u8; 16], data: &[u8]) -> Option<Vec<u8>> {
    let mut buf = data.to_vec();
    let iv = [b' '; 16];
    let plain = cbc::Decryptor::<aes::Aes128>::new(key.into(), &iv.into()).decrypt_padded_mut::<Pkcs7>(&mut buf).ok()?;
    Some(plain.to_vec())
}

fn gcm_decrypt(key: &[u8; 32], data: &[u8]) -> Option<Vec<u8>> {
    use aes_gcm::{Aes256Gcm, KeyInit, aead::Aead};
    if data.len() < 12 + 16 {
        return None;
    }
    let (nonce, rest) = data.split_at(12);
    let cipher = Aes256Gcm::new_from_slice(key).ok()?;
    cipher.decrypt(nonce.try_into().ok()?, rest).ok()
}

/// A decrypted value as text, without the v24+ domain hash.
fn plaintext(plain: &[u8], db_version: i64) -> Option<String> {
    let plain = if db_version >= 24 && plain.len() >= 32 { &plain[32..] } else { plain };
    std::str::from_utf8(plain).ok().map(String::from)
}

fn decrypt_with(ciphers: &[Cipher], data: &[u8], db_version: i64) -> Option<String> {
    ciphers.iter().find_map(|c| {
        let plain = match c {
            Cipher::Cbc(k) => cbc_decrypt(k, data)?,
            Cipher::Gcm(k) => gcm_decrypt(k, data)?,
        };
        plaintext(&plain, db_version)
    })
}

/// The keys of one browser's store, looked up once.
struct Keys {
    browser: &'static Browser,
    user_data: PathBuf,
    /// The OS's key candidates, once looked up, or why there are none.
    found: Option<Result<Vec<Cipher>, String>>,
}

impl Keys {
    fn new(browser: &'static Browser, user_data: &Path) -> Keys {
        Keys { browser, user_data: user_data.to_path_buf(), found: None }
    }

    fn decrypt(&mut self, enc: &[u8], db_version: i64) -> Result<String, String> {
        let (prefix, data) = enc.split_at(3.min(enc.len()));
        let ciphers: Vec<Cipher> = match prefix {
            // Linux "v10": the fixed key, no keyring involved.
            b"v10" if is_linux_like() => vec![Cipher::Cbc(derive(b"peanuts", 1))],
            b"v10" | b"v11" => {
                if self.found.is_none() {
                    self.found = Some(os_keys(self.browser, &self.user_data));
                }
                self.found.clone().unwrap()?
            }
            b"v20" => {
                return Err(format!(
                    "{} protects its cookies with app-bound encryption, which only {} itself can read. \
                     Sign in with Firefox instead, or export cookies.txt with a browser extension and import it.",
                    self.browser.name, self.browser.name
                ));
            }
            _ => return Err("unknown cookie encryption".into()),
        };
        decrypt_with(&ciphers, data, db_version).ok_or_else(|| match &self.found {
            Some(Err(e)) => format!("can't decrypt {}'s cookies: {e}", self.browser.name),
            _ => format!("can't decrypt {}'s cookies (no key fits)", self.browser.name),
        })
    }
}

fn is_linux_like() -> bool {
    cfg!(all(unix, not(target_os = "macos")))
}

/// Linux/BSD: the keyring's password, then the keys Chromium uses without one.
#[cfg(all(unix, not(target_os = "macos"), not(target_os = "android")))]
fn os_keys(b: &Browser, _user_data: &Path) -> Result<Vec<Cipher>, String> {
    let mut keys = Vec::new();
    let err = match keyring_password(b.safe_storage, b.app) {
        Ok(pw) => {
            keys.push(Cipher::Cbc(derive(&pw, 1)));
            None
        }
        Err(e) => Some(e),
    };
    keys.push(Cipher::Cbc(derive(b"", 1)));
    keys.push(Cipher::Cbc(derive(b"peanuts", 1)));
    match err {
        // The fallbacks are worth trying, but say why the keyring failed if they don't fit.
        Some(e) if keys.len() == 2 => Err(e),
        _ => Ok(keys),
    }
}

/// The browser's "Safe Storage" password from the Secret Service.
#[cfg(all(unix, not(target_os = "macos"), not(target_os = "android")))]
fn keyring_password(safe_storage: &str, app: &str) -> Result<Vec<u8>, String> {
    use secret_service::{EncryptionType, blocking::SecretService};
    use std::collections::HashMap;
    let ss = SecretService::connect(EncryptionType::Dh).map_err(|e| format!("no keyring service ({e})"))?;
    let label = format!("{safe_storage} Safe Storage");
    let found = ss.search_items(HashMap::from([("application", app)])).map_err(|e| e.to_string())?;
    if let Some(item) = found.unlocked.iter().chain(found.locked.iter()).next() {
        item.ensure_unlocked().map_err(|e| format!("keyring locked ({e})"))?;
        return item.get_secret().map_err(|e| e.to_string());
    }
    // Older Chromium stored it without the attribute: look by label.
    if let Ok(coll) = ss.get_default_collection() {
        let _ = coll.ensure_unlocked();
        for it in coll.get_all_items().unwrap_or_default() {
            if it.get_label().is_ok_and(|l| l == label) {
                it.ensure_unlocked().map_err(|e| format!("keyring locked ({e})"))?;
                return it.get_secret().map_err(|e| e.to_string());
            }
        }
    }
    Err(format!("no \"{label}\" in the keyring"))
}

/// macOS: the Keychain's "<x> Safe Storage" password (macOS may ask to allow it).
#[cfg(target_os = "macos")]
fn os_keys(b: &Browser, _user_data: &Path) -> Result<Vec<Cipher>, String> {
    let service = format!("{} Safe Storage", b.safe_storage);
    let pw = security_framework::passwords::get_generic_password(&service, b.mac_account)
        .map_err(|e| format!("no \"{service}\" in the Keychain ({e})"))?;
    Ok(vec![Cipher::Cbc(derive(&pw, 1003))])
}

/// Android: no browser's store can be read (apps are kept apart).
#[cfg(target_os = "android")]
fn os_keys(_b: &Browser, _user_data: &Path) -> Result<Vec<Cipher>, String> {
    Err("not on Android".into())
}

/// Windows: the AES key in "Local State", unwrapped with DPAPI.
#[cfg(windows)]
fn os_keys(_b: &Browser, user_data: &Path) -> Result<Vec<Cipher>, String> {
    use base64::Engine;
    let text = std::fs::read_to_string(user_data.join("Local State")).map_err(|e| format!("no Local State ({e})"))?;
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let b64 = v["os_crypt"]["encrypted_key"].as_str().ok_or("no os_crypt key in Local State")?;
    let wrapped = base64::engine::general_purpose::STANDARD.decode(b64).map_err(|e| e.to_string())?;
    let wrapped = wrapped.strip_prefix(b"DPAPI").ok_or("unexpected os_crypt key")?;
    let key = dpapi_unprotect(wrapped)?;
    let key: [u8; 32] = key.try_into().map_err(|_| "os_crypt key is not 32 bytes".to_string())?;
    Ok(vec![Cipher::Gcm(key)])
}

#[cfg(windows)]
fn dpapi_unprotect(data: &[u8]) -> Result<Vec<u8>, String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CryptUnprotectData};
    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
    let mut output = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
    // SAFETY: input points at `data` for the call; output is allocated by
    // the OS, copied out, then freed with LocalFree.
    unsafe {
        if CryptUnprotectData(&input, std::ptr::null_mut(), std::ptr::null(), std::ptr::null(), std::ptr::null(), 0, &mut output) == 0 {
            return Err("DPAPI could not unwrap the browser's key".into());
        }
        let out = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(output.pbData as _);
        Ok(out)
    }
}

// --- cookies.txt --------------------------------------------------------------

/// The Netscape cookies.txt that the rest of ytm (and yt-dlp, curl) reads.
pub fn netscape(cookies: &[Cookie]) -> String {
    let mut s = String::from("# Netscape HTTP Cookie File\n# Written by ytm --login. Private: do not share.\n\n");
    for c in cookies {
        let sub = if c.domain.starts_with('.') { "TRUE" } else { "FALSE" };
        let prefix = if c.http_only { "#HttpOnly_" } else { "" };
        let secure = if c.secure { "TRUE" } else { "FALSE" };
        s.push_str(&format!("{prefix}{}\t{sub}\t{}\t{secure}\t{}\t{}\t{}\n", c.domain, c.path, c.expires, c.name, c.value));
    }
    s
}

/// Parses a Netscape cookies.txt (as browser extensions export it).
pub fn parse_netscape(text: &str) -> Vec<Cookie> {
    let mut out = Vec::new();
    for line in text.lines() {
        let (line, http_only) = match line.strip_prefix("#HttpOnly_") {
            Some(l) => (l, true),
            None => (line, false),
        };
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let f: Vec<&str> = line.trim_end_matches('\r').split('\t').collect();
        if f.len() < 7 {
            continue;
        }
        out.push(Cookie {
            domain: f[0].to_string(),
            path: f[2].to_string(),
            secure: f[3].eq_ignore_ascii_case("TRUE"),
            http_only,
            expires: f[4].parse().unwrap_or(0),
            name: f[5].to_string(),
            value: f[6].to_string(),
        });
    }
    out
}

/// Keeps the YouTube/Google cookies, checks there is a YouTube session,
/// writes cookies.txt privately. Returns the file and the cookie count.
fn save(cookies: Vec<Cookie>, source: &str) -> Result<(PathBuf, usize), String> {
    let cookies: Vec<Cookie> = cookies
        .into_iter()
        .filter(|c| wanted(&c.domain))
        // ST-* are short-lived per-page tokens that bloat the header (HTTP 413).
        .filter(|c| !c.name.starts_with("ST-"))
        .collect();
    let signed_in = cookies.iter().any(|c| (c.name == "SAPISID" || c.name == "__Secure-3PAPISID") && c.domain.contains("youtube.com"));
    if !signed_in {
        return Err(format!("No signed-in YouTube session in {source}. Open music.youtube.com there, sign in, then try again."));
    }
    let dir = crate::auth::config_dir().ok_or("no config directory")?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join("cookies.txt");
    write_private(&path, netscape(&cookies).as_bytes())?;
    // Account numbers are per browser session (account 2 in one browser may
    // be account 0 in another): forget the old choice; the app picks the
    // Premium account again.
    let _ = std::fs::remove_file(dir.join("account"));
    Ok((path, cookies.len()))
}

/// Signs in from a browser profile.
pub fn login(p: &Profile) -> Result<(PathBuf, usize), String> {
    save(read(p)?, &p.label())
}

/// Signs in from a cookies.txt file (exported with a browser extension).
pub fn import(file: &Path) -> Result<(PathBuf, usize), String> {
    let text = std::fs::read_to_string(file).map_err(|e| format!("can't read {}: {e}", file.display()))?;
    import_text(&text, &file.display().to_string())
}

/// Signs in from a cookies.txt's text (Android: a file the user picked);
/// `source` names it in messages.
pub fn import_text(text: &str, source: &str) -> Result<(PathBuf, usize), String> {
    let cookies = parse_netscape(text);
    if cookies.is_empty() {
        return Err(format!("{source} is not a cookies.txt (Netscape format)"));
    }
    save(cookies, source)
}

/// Signs in from a Cookie header ("NAME=value; NAME2=value2"), as a web
/// view signed in to music.youtube.com has it (Android).
pub fn import_header(header: &str) -> Result<(PathBuf, usize), String> {
    // A web view's cookies carry no expiry: a year, refreshed at each sign-in.
    let expires = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs()) + 365 * 86400;
    let cookies = header
        .split(';')
        .filter_map(|kv| kv.trim().split_once('='))
        .map(|(k, v)| Cookie {
            domain: ".youtube.com".into(),
            path: "/".into(),
            secure: true,
            http_only: false,
            expires,
            name: k.to_string(),
            value: v.to_string(),
        })
        .collect();
    save(cookies, "the sign-in page")
}

/// Removes the saved cookies, the Python version's browser.json, and the
/// account choice.
pub fn logout() -> Result<(), String> {
    let dir = crate::auth::config_dir().ok_or("no config directory")?;
    for f in ["cookies.txt", "browser.json", "account"] {
        match std::fs::remove_file(dir.join(f)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(())
}

/// Write via a temp file (created 0600 on Unix; under the user's own
/// profile dir on Windows), then rename over the target.
fn write_private(path: &Path, data: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let tmp = path.with_extension("tmp");
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&tmp).map_err(|e| e.to_string())?;
    f.write_all(data).map_err(|e| e.to_string())?;
    drop(f);
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes::cipher::BlockEncryptMut;

    fn cbc_encrypt(key: &[u8; 16], plain: &[u8]) -> Vec<u8> {
        let iv = [b' '; 16];
        let mut buf = plain.to_vec();
        buf.resize(plain.len() + 16, 0);
        let n = cbc::Encryptor::<aes::Aes128>::new(key.into(), &iv.into()).encrypt_padded_mut::<Pkcs7>(&mut buf, plain.len()).unwrap().len();
        buf.truncate(n);
        buf
    }

    #[test]
    fn linux_and_mac_cbc_values() {
        // v24 layout: 32-byte domain hash, then the value.
        let mut plain = vec![7u8; 32];
        plain.extend_from_slice(b"secret-value");
        for rounds in [1, 1003] {
            let key = derive(b"pw", rounds);
            let enc = cbc_encrypt(&key, &plain);
            assert_eq!(decrypt_with(&[Cipher::Cbc(derive(b"x", 1)), Cipher::Cbc(key)], &enc, 24).as_deref(), Some("secret-value"));
            // Pre-24 stores have no hash.
            let enc = cbc_encrypt(&key, b"old-value");
            assert_eq!(decrypt_with(&[Cipher::Cbc(key)], &enc, 23).as_deref(), Some("old-value"));
        }
    }

    #[test]
    fn windows_gcm_values() {
        use aes_gcm::{Aes256Gcm, KeyInit, aead::Aead};
        let key = [9u8; 32];
        let nonce = [3u8; 12];
        let mut plain = vec![1u8; 32];
        plain.extend_from_slice(b"gcm-value");
        let ct = Aes256Gcm::new_from_slice(&key).unwrap().encrypt((&nonce).into(), plain.as_slice()).unwrap();
        let mut data = nonce.to_vec();
        data.extend_from_slice(&ct);
        assert_eq!(decrypt_with(&[Cipher::Gcm(key)], &data, 24).as_deref(), Some("gcm-value"));
        assert_eq!(decrypt_with(&[Cipher::Gcm([0u8; 32])], &data, 24), None);
    }

    #[test]
    fn cookies_txt_round_trip() {
        let c = vec![
            Cookie { domain: ".youtube.com".into(), path: "/".into(), secure: true, http_only: true, expires: 99, name: "SAPISID".into(), value: "a/b".into() },
            Cookie { domain: "music.youtube.com".into(), path: "/".into(), secure: false, http_only: false, expires: 0, name: "X".into(), value: "y".into() },
        ];
        let back = parse_netscape(&netscape(&c));
        assert_eq!(back.len(), 2);
        assert!(back[0].http_only && back[0].secure && back[0].name == "SAPISID" && back[0].value == "a/b" && back[0].expires == 99);
        assert!(!back[1].http_only && back[1].domain == "music.youtube.com");
        // Windows line endings, as some extensions write.
        let crlf = netscape(&c).replace('\n', "\r\n");
        assert_eq!(parse_netscape(&crlf)[1].value, "y");
    }
}
