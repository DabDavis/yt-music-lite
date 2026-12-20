//! Writes the raw search response to $1, for looking at InnerTube's layout.
use ytm::{api::{Client, MUSIC}, auth::Auth};
fn main() {
    let out = std::env::args().nth(1).expect("dump_search OUT.json [QUERY]");
    let q = std::env::args().nth(2).unwrap_or_else(|| "never gonna give you up".into());
    let t = std::fs::read_to_string(format!("{}/.config/ytm/cookies.txt", std::env::var("HOME").unwrap())).unwrap_or_default();
    let c = Client::new(Auth::from_cookies_txt(&t));
    let body = serde_json::json!({"context":{"client":{"clientName":"WEB_REMIX","clientVersion":"1.20260707.12.00","hl":"en"}},"query":q,"params":"EgWKAQIIAWoKEAUQCRADEAoYBA=="});
    let v = c.innertube(MUSIC, "search", &body, &[], true).unwrap();
    std::fs::write(out, serde_json::to_string_pretty(&v).unwrap()).unwrap();
}
