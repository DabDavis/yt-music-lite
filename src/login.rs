//! Sign-in: copies the YouTube/Google cookies out of a browser profile on
//! this machine into ~/.config/ytm/cookies.txt (mode 600), as the Python
//! `ytm --login` did through yt-dlp.
//!
//! Firefox keeps cookies in plain SQLite. Chromium-family browsers encrypt
//! each value with AES-128-CBC: "v10" values with a fixed key, "v11" with a
//! key derived from a password in the desktop keyring (Secret Service:
//! GNOME Keyring, KeePassXC, KWallet's bridge). From database version 24 a
//! decrypted value starts with a 32-byte hash of its domain.

use aes::cipher::{BlockDecryptMut, KeyIvInit, block_padding::Pkcs7};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Firefox,
    /// Chromium-family; the keyring item is "<safe_storage> Safe Storage",
    /// with Secret Service attribute application=<app>.
    Chromium { safe_storage: &'static str, app: &'static str },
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

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}

/// Every profile with a cookie store, most recently used first.
pub fn profiles() -> Vec<Profile> {
    let h = home();
    let mut out = Vec::new();

    // Firefox: classic, XDG (Firefox 147+), snap, flatpak.
    for dir in [
        h.join(".mozilla/firefox"),
        h.join(".config/mozilla/firefox"),
        h.join("snap/firefox/common/.mozilla/firefox"),
        h.join(".var/app/org.mozilla.firefox/.mozilla/firefox"),
    ] {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            let cookies = e.path().join("cookies.sqlite");
            if let Ok(m) = std::fs::metadata(&cookies) {
                // "enrpy0kn.default-esr" -> "default-esr"
                let dir_name = e.file_name().to_string_lossy().into_owned();
                let name = dir_name.split_once('.').map_or(dir_name.clone(), |(_, n)| n.to_string());
                out.push(Profile { browser: "Firefox", name, kind: Kind::Firefox, cookies, modified: m.modified().unwrap_or(SystemTime::UNIX_EPOCH) });
            }
        }
    }

    // Chromium family: <config>/<Profile>/Cookies (or Network/Cookies).
    let chromium = [
        ("Chromium", ".config/chromium", "Chromium", "chromium"),
        ("Chrome", ".config/google-chrome", "Chrome", "chrome"),
        ("Brave", ".config/BraveSoftware/Brave-Browser", "Brave", "brave"),
        ("Edge", ".config/microsoft-edge", "Microsoft Edge", "microsoft-edge"),
        ("Vivaldi", ".config/vivaldi", "Chrome", "chrome"),
        ("Chromium", "snap/chromium/common/chromium", "Chromium", "chromium"),
        ("Chromium", ".var/app/org.chromium.Chromium/config/chromium", "Chromium", "chromium"),
        ("Chrome", ".var/app/com.google.Chrome/config/google-chrome", "Chrome", "chrome"),
        ("Brave", ".var/app/com.brave.Browser/config/BraveSoftware/Brave-Browser", "Brave", "brave"),
    ];
    for (browser, rel, safe_storage, app) in chromium {
        let Ok(entries) = std::fs::read_dir(h.join(rel)) else { continue };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name != "Default" && !name.starts_with("Profile ") {
                continue;
            }
            for cookies in [e.path().join("Network/Cookies"), e.path().join("Cookies")] {
                if let Ok(m) = std::fs::metadata(&cookies) {
                    out.push(Profile {
                        browser,
                        name: name.clone(),
                        kind: Kind::Chromium { safe_storage, app },
                        cookies,
                        modified: m.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                    });
                    break;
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
struct Copy(PathBuf);

impl Copy {
    fn of(db: &Path) -> Result<(Copy, PathBuf), String> {
        let dir = std::env::temp_dir().join(format!("ytm-login-{}", std::process::id()));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        }
        let copy = Copy(dir.clone());
        let to = dir.join("cookies.db");
        std::fs::copy(db, &to).map_err(|e| format!("copy {}: {e}", db.display()))?;
        for ext in ["-wal", "-shm"] {
            let side = PathBuf::from(format!("{}{ext}", db.display()));
            if side.exists() {
                let _ = std::fs::copy(&side, dir.join(format!("cookies.db{ext}")));
            }
        }
        Ok((copy, to))
    }
}

impl Drop for Copy {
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
    let (_copy, db) = Copy::of(&p.cookies)?;
    let conn = rusqlite::Connection::open(&db).map_err(|e| e.to_string())?;
    match p.kind {
        Kind::Firefox => read_firefox(&conn),
        Kind::Chromium { safe_storage, app } => read_chromium(&conn, safe_storage, app),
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

fn read_chromium(conn: &rusqlite::Connection, safe_storage: &str, app: &str) -> Result<Vec<Cookie>, String> {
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

    let mut keys = Keys::new(safe_storage, app);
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

struct Keys {
    safe_storage: String,
    app: String,
    /// The v11 key candidates, once looked up: the keyring's, then the
    /// fallbacks Chromium uses when it has no keyring ("" and "peanuts").
    v11: Option<Vec<[u8; 16]>>,
    /// Why the keyring gave no password, if it did not.
    keyring_err: Option<String>,
}

fn derive(password: &[u8]) -> [u8; 16] {
    let mut key = [0u8; 16];
    pbkdf2::pbkdf2_hmac::<sha1::Sha1>(password, b"saltysalt", 1, &mut key);
    key
}

impl Keys {
    fn new(safe_storage: &str, app: &str) -> Keys {
        Keys { safe_storage: safe_storage.into(), app: app.into(), v11: None, keyring_err: None }
    }

    fn v11_keys(&mut self) -> Vec<[u8; 16]> {
        if self.v11.is_none() {
            let mut keys = Vec::new();
            match keyring_password(&self.safe_storage, &self.app) {
                Ok(pw) => keys.push(derive(&pw)),
                Err(e) => self.keyring_err = Some(e),
            }
            keys.push(derive(b""));
            keys.push(derive(b"peanuts"));
            self.v11 = Some(keys);
        }
        self.v11.clone().unwrap()
    }

    fn decrypt(&mut self, enc: &[u8], db_version: i64) -> Result<String, String> {
        let (prefix, data) = enc.split_at(3.min(enc.len()));
        let keys = match prefix {
            b"v10" => vec![derive(b"peanuts")],
            b"v11" => self.v11_keys(),
            _ => return Err("unknown cookie encryption".into()),
        };
        for key in keys {
            let mut buf = data.to_vec();
            let iv = [b' '; 16];
            let Ok(plain) = cbc::Decryptor::<aes::Aes128>::new(&key.into(), &iv.into()).decrypt_padded_mut::<Pkcs7>(&mut buf) else {
                continue;
            };
            // Version 24+: SHA-256 of the domain first.
            let plain = if db_version >= 24 && plain.len() >= 32 { &plain[32..] } else { plain };
            if let Ok(s) = std::str::from_utf8(plain) {
                return Ok(s.to_string());
            }
        }
        Err(match &self.keyring_err {
            Some(e) => format!("can't decrypt the browser's cookies: their key is in the desktop keyring, which said: {e}"),
            None => "can't decrypt the browser's cookies (no key fits)".into(),
        })
    }
}

/// The browser's "Safe Storage" password from the Secret Service.
fn keyring_password(safe_storage: &str, app: &str) -> Result<Vec<u8>, String> {
    use secret_service::{EncryptionType, blocking::SecretService};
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

/// Signs in from a profile: reads its cookies, checks there is a YouTube
/// session, writes cookies.txt (mode 600). Returns the file and how many
/// cookies went in.
pub fn login(p: &Profile) -> Result<(PathBuf, usize), String> {
    let cookies: Vec<Cookie> = read(p)?
        .into_iter()
        // ST-* are short-lived per-page tokens that bloat the header (HTTP 413).
        .filter(|c| !c.name.starts_with("ST-"))
        .collect();
    let signed_in = cookies.iter().any(|c| (c.name == "SAPISID" || c.name == "__Secure-3PAPISID") && c.domain.contains("youtube.com"));
    if !signed_in {
        return Err(format!("No signed-in YouTube session in {}. Open music.youtube.com there, sign in, then try again.", p.label()));
    }
    let dir = crate::auth::config_dir().ok_or("no home directory")?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join("cookies.txt");
    write_private(&path, netscape(&cookies).as_bytes())?;
    // Account numbers are per browser session (account 2 in one browser may
    // be account 0 in another): forget the old choice; the app picks the
    // Premium account again.
    let _ = std::fs::remove_file(dir.join("account"));
    Ok((path, cookies.len()))
}

/// Removes the saved cookies, the Python version's browser.json, and the
/// account choice.
pub fn logout() -> Result<(), String> {
    let dir = crate::auth::config_dir().ok_or("no home directory")?;
    for f in ["cookies.txt", "browser.json", "account"] {
        match std::fs::remove_file(dir.join(f)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(())
}

/// Write via a temp file created 0600, then rename over the target.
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
