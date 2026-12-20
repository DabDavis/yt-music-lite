//! ytm: YouTube Music in a small native window (egui on wgpu). The window
//! is `ytm::ui`; this is the desktop program around it: its command line.

// Windows: a window app, not a console one (no black box behind it). The
// command-line options attach to the terminal they were run from instead.
#![cfg_attr(windows, windows_subsystem = "windows")]

use eframe::egui;
use ytm::api::Client;

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(windows)]
    if !args.is_empty() {
        // SAFETY: plain Win32 call; fails harmlessly when there is no parent console.
        unsafe { windows_sys::Win32::System::Console::AttachConsole(windows_sys::Win32::System::Console::ATTACH_PARENT_PROCESS) };
    }
    match args.first().map(String::as_str) {
        Some("--login") => std::process::exit(cli_login(args.get(1).map(String::as_str))),
        Some("--import") => {
            let Some(file) = args.get(1) else {
                eprintln!("usage: ytm --import cookies.txt");
                std::process::exit(2);
            };
            std::process::exit(match ytm::login::import(std::path::Path::new(file)) {
                Ok((path, n)) => {
                    println!("Signed in: {n} cookies saved to {} (private to your user).", path.display());
                    0
                }
                Err(e) => {
                    eprintln!("{e}");
                    1
                }
            });
        }
        Some("--logout") => std::process::exit(match ytm::login::logout() {
            Ok(()) => {
                println!("Signed out (removed the saved cookies).");
                0
            }
            Err(e) => {
                eprintln!("{e}");
                1
            }
        }),
        Some("--browsers") => {
            for p in ytm::login::profiles() {
                println!("{:<28} {}", p.label(), p.cookies.display());
            }
            return Ok(());
        }
        Some("-h" | "--help") => {
            println!("ytm                     run\nytm --login [BROWSER[:PROFILE]]   sign in with a browser's YouTube cookies\n                        (firefox, chromium, chrome, brave, edge, vivaldi; default: the\n                        most recently used profile that is signed in)\nytm --import FILE       sign in with a cookies.txt exported by a browser extension\nytm --browsers          list the browser profiles found\nytm --logout            forget the saved cookies");
            return Ok(());
        }
        _ => {}
    }
    let mut auth = ytm::auth::load();
    // Which Google account: $YTM_AUTHUSER, else the one last chosen in the
    // app, else (once listed) the first Premium one.
    let chosen = std::env::var("YTM_AUTHUSER").ok().and_then(|s| s.parse::<u32>().ok()).or_else(ytm::auth::saved_account);
    if let Some(n) = chosen {
        auth.authuser = n.to_string();
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("ytm")
            .with_app_id("ytm")
            .with_inner_size([960.0, 600.0])
            .with_min_inner_size([600.0, 360.0]),
        ..Default::default()
    };
    let engine = ytm::ui::engine(|| ytm::ui::new_engine(Client::new(auth), chosen.is_none()));
    eframe::run_native("ytm", options, Box::new(move |cc| Ok(Box::new(ytm::ui::App::new(cc, engine, Box::new(ytm::ui::Desktop))))))
}

/// `ytm --login [BROWSER[:PROFILE]]`. Returns the exit code.
fn cli_login(spec: Option<&str>) -> i32 {
    let candidates: Vec<ytm::login::Profile> = match spec {
        Some(s) => match ytm::login::find(s) {
            Some(p) => vec![p],
            None => {
                eprintln!("No {s} profile found. Profiles here (ytm --browsers):");
                for p in ytm::login::profiles() {
                    eprintln!("  {}", p.label());
                }
                return 1;
            }
        },
        None => ytm::login::profiles(),
    };
    if candidates.is_empty() {
        eprintln!("No Firefox or Chromium-family browser profile found.");
        return 1;
    }
    let mut last = String::new();
    for p in &candidates {
        match ytm::login::login(p) {
            Ok((path, n)) => {
                println!("Signed in from {}: {n} cookies saved to {} (private to your user).", p.label(), path.display());
                return 0;
            }
            Err(e) => {
                if spec.is_none() {
                    eprintln!("{}: {e}", p.label());
                }
                last = e;
            }
        }
    }
    if spec.is_some() {
        eprintln!("{last}");
    }
    1
}
