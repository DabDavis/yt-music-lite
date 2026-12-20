//! YouTube's JS challenges: the `n` parameter (throttling) and the `s`
//! signature of a stream URL, answered by functions inside the player JS.
//!
//! The solver is yt-dlp's EJS (github.com/yt-dlp/ejs, Unlicense): `lib`
//! bundles a JS parser (meriyah) and printer (astring), `core` finds the two
//! functions in the player and calls them. yt-dlp runs it in deno; here it
//! runs in QuickJS-ng (rquickjs), a small C engine linked into this binary.
//! (boa, the pure-Rust engine, was tried first: it had not finished after
//! five minutes where deno takes about a second.)

use rquickjs::{CatchResultExt, Context, Runtime};
use serde_json::{Value, json};
use std::collections::HashMap;

/// The vendored EJS release (ejs/*.min.js); part of the preprocessed-player cache key.
pub const EJS_VERSION: &str = "0.9.0";

const LIB: &str = include_str!("../ejs/lib.min.js");
const CORE: &str = include_str!("../ejs/core.min.js");

#[derive(Debug, Default)]
pub struct Solved {
    pub n: HashMap<String, String>,
    pub sig: HashMap<String, String>,
}

/// The same program yt-dlp feeds deno on stdin, ending in an expression
/// instead of console.log.
/// `preprocessed`: `player_js` is the solver's own reduced player (from an
/// earlier run's `preprocessed_player`), which skips most of the work.
fn program(player_js: &str, preprocessed: bool, n: &[String], sig: &[String]) -> String {
    let requests = json!([
        { "type": "n", "challenges": n },
        { "type": "sig", "challenges": sig },
    ]);
    let data = if preprocessed {
        json!({ "type": "preprocessed", "preprocessed_player": player_js, "requests": requests })
    } else {
        json!({ "type": "player", "player": player_js, "requests": requests, "output_preprocessed": true })
    };
    format!(
        r#"var console = {{ log() {{}}, warn() {{}}, error() {{}}, info() {{}}, debug() {{}} }};
{LIB}
function require(name) {{
  const result = (lib?.lib ?? lib)[name];
  if (!result) {{ throw `Missing library: ${{name}}`; }}
  return result;
}}
if (typeof structuredClone !== "function") {{
  var structuredClone = function (x) {{ return JSON.parse(JSON.stringify(x)); }};
}}
{CORE}
JSON.stringify(jsc.default({data}));
"#
    )
}

/// Solves against the full player JS; also returns the preprocessed player,
/// which is worth caching (per player id) for `solve_preprocessed`.
pub fn solve_player(player_js: &str, n: &[String], sig: &[String]) -> Result<(Solved, String), String> {
    let v = run(program(player_js, false, n, sig))?;
    let pre = v["preprocessed_player"].as_str().unwrap_or_default().to_string();
    Ok((answers(&v)?, pre))
}

pub fn solve_preprocessed(preprocessed: &str, n: &[String], sig: &[String]) -> Result<Solved, String> {
    answers(&run(program(preprocessed, true, n, sig))?)
}

fn run(src: String) -> Result<Value, String> {
    // The parser in `lib` recurses deeply and QuickJS runs on the native
    // stack: give it a thread with room.
    let out = std::thread::Builder::new()
        .stack_size(256 << 20)
        .spawn(move || -> Result<String, String> {
            let rt = Runtime::new().map_err(|e| e.to_string())?;
            rt.set_max_stack_size(200 << 20);
            rt.set_memory_limit(1 << 30);
            let ctx = Context::full(&rt).map_err(|e| e.to_string())?;
            ctx.with(|ctx| ctx.eval::<String, _>(src).catch(&ctx).map_err(|e| format!("JS error: {e}")))
        })
        .map_err(|e| e.to_string())?
        .join()
        .map_err(|_| "JS thread panicked".to_string())??;
    let v: Value = serde_json::from_str(&out).map_err(|e| format!("solver output: {e}"))?;
    Ok(v)
}

fn answers(v: &Value) -> Result<Solved, String> {
    if v["type"] == "error" {
        return Err(format!("solver: {}", v["error"]));
    }
    let mut solved = Solved::default();
    for (i, resp) in v["responses"].as_array().into_iter().flatten().enumerate() {
        if resp["type"] == "error" {
            return Err(format!("solver ({}): {}", if i == 0 { "n" } else { "sig" }, resp["error"]));
        }
        let map = if i == 0 { &mut solved.n } else { &mut solved.sig };
        for (k, x) in resp["data"].as_object().into_iter().flatten() {
            if let Some(s) = x.as_str() {
                map.insert(k.clone(), s.to_string());
            }
        }
    }
    Ok(solved)
}
