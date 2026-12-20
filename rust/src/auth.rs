//! Sign-in: YouTube cookies (Netscape cookies.txt) and the SAPISIDHASH
//! Authorization header that InnerTube wants alongside them.

use sha1::{Digest, Sha1};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Default)]
pub struct Auth {
    /// `name=value; ...` for .youtube.com.
    pub cookie: String,
    sapisid: Option<String>,
    /// X-Goog-AuthUser: which Google account in the browser (0 = first).
    pub authuser: String,
}

impl Auth {
    /// Reads a Netscape cookies.txt (what `ytm --login` writes today).
    pub fn from_cookies_txt(text: &str) -> Auth {
        let mut pairs = Vec::new();
        let mut sapisid = None;
        let mut secure3p = None;
        for line in text.lines() {
            // "#HttpOnly_" marks an HttpOnly cookie; other '#' lines are comments.
            let line = line.strip_prefix("#HttpOnly_").unwrap_or(line);
            if line.starts_with('#') || line.trim().is_empty() {
                continue;
            }
            let f: Vec<&str> = line.split('\t').collect();
            if f.len() < 7 || !f[0].trim_start_matches('.').ends_with("youtube.com") {
                continue;
            }
            let (name, value) = (f[5], f[6]);
            // ST-* are short-lived per-page tokens that bloat the header (HTTP 413).
            if name.starts_with("ST-") {
                continue;
            }
            match name {
                "SAPISID" => sapisid = Some(value.to_string()),
                "__Secure-3PAPISID" => secure3p = Some(value.to_string()),
                _ => {}
            }
            pairs.push(format!("{name}={value}"));
        }
        Auth {
            cookie: pairs.join("; "),
            sapisid: sapisid.or(secure3p),
            authuser: std::env::var("YTM_AUTHUSER").unwrap_or_else(|_| "0".into()),
        }
    }

    pub fn signed_in(&self) -> bool {
        self.sapisid.is_some()
    }

    /// `SAPISIDHASH <ts>_<sha1("<ts> <SAPISID> <origin>")>`.
    pub fn authorization(&self, origin: &str) -> Option<String> {
        let sapisid = self.sapisid.as_ref()?;
        let ts = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
        let digest = Sha1::digest(format!("{ts} {sapisid} {origin}").as_bytes());
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        Some(format!("SAPISIDHASH {ts}_{hex}"))
    }
}
