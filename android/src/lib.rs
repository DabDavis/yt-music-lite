//! ytm on Android: the shared window (`ytm::ui`) in a NativeActivity, and
//! the bridge to the app's Java part (android/java): Google sign-in in a
//! web view, the system keyboard for search, the media notification that
//! keeps it playing in the background, and installing updates.
//!
//! Rust → Java: methods of the activity (`MainActivity`), called through
//! JNI. Java → Rust: the static native methods of `Native`, below.
#![cfg(target_os = "android")]

use jni::JNIEnv;
use jni::objects::{JClass, JObject, JString, JValue};
use jni::sys::{jfloat, jint, jlong, jstring};
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering};
use winit::platform::android::activity::AndroidApp;
use ytm::api::Client;
use ytm::ui::{self, Inbound};

/// The activity (`MainActivity`, a JNI global reference android-activity
/// keeps), set by each `android_main`. ndk-context's "context" is the
/// Application, which hasn't the activity's methods.
static ACTIVITY: AtomicPtr<std::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());

/// The system bars' heights (dp, as f32 bits), from `MainActivity`.
static INSET_TOP: AtomicU32 = AtomicU32::new(0);
static INSET_BOTTOM: AtomicU32 = AtomicU32::new(0);

struct Android {
    files: std::path::PathBuf,
}

/// Runs `f` with a JNI env and the activity (`MainActivity`).
fn with_activity(what: &str, f: impl FnOnce(&mut JNIEnv, &JObject) -> jni::errors::Result<()>) {
    let r = (|| -> jni::errors::Result<()> {
        let ctx = ndk_context::android_context();
        // SAFETY: the VM android-activity gives ndk-context, and the
        // activity's global reference (ACTIVITY), valid while it runs.
        let vm = unsafe { jni::JavaVM::from_raw(ctx.vm().cast()) }?;
        let mut env = vm.attach_current_thread()?;
        let ptr = ACTIVITY.load(Ordering::Acquire);
        if ptr.is_null() {
            return Err(jni::errors::Error::NullPtr("no activity"));
        }
        let act = unsafe { JObject::from_raw(ptr.cast()) };
        let r = f(&mut env, &act);
        // Say what Java threw (to the log), and clear it: a pending
        // exception breaks every later JNI call on this thread.
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_describe();
            let _ = env.exception_clear();
        }
        r
    })();
    if let Err(e) = r {
        log::error!("MainActivity.{what}: {e}");
    }
}

/// `MainActivity.<name>(String)`.
fn call_with_string(name: &str, arg: &str) {
    with_activity(name, |env, act| {
        let s = env.new_string(arg)?;
        env.call_method(act, name, "(Ljava/lang/String;)V", &[JValue::Object(&s)]).map(drop)
    });
}

impl ui::Platform for Android {
    fn mobile(&self) -> bool {
        true
    }
    fn sign_in(&self) -> bool {
        with_activity("signIn", |env, act| env.call_method(act, "signIn", "()V", &[]).map(drop));
        true
    }
    fn picks_cookies(&self) -> bool {
        true
    }
    fn pick_cookies(&self) {
        with_activity("pickCookies", |env, act| env.call_method(act, "pickCookies", "()V", &[]).map(drop));
    }
    fn back(&self) {
        with_activity("goBack", |env, act| env.call_method(act, "goBack", "()V", &[]).map(drop));
    }
    fn system_keyboard(&self) -> bool {
        true
    }
    fn ask_search(&self, current: &str) -> bool {
        call_with_string("askSearch", current);
        true
    }
    fn playing(&self, on: bool) {
        with_activity("setPlaying", |env, act| env.call_method(act, "setPlaying", "(Z)V", &[JValue::Bool(on as u8)]).map(drop));
    }
    fn insets(&self) -> (f32, f32) {
        (f32::from_bits(INSET_TOP.load(Ordering::Relaxed)), f32::from_bits(INSET_BOTTOM.load(Ordering::Relaxed)))
    }
    fn update_dir(&self) -> Option<std::path::PathBuf> {
        let d = self.files.join("updates");
        std::fs::create_dir_all(&d).ok()?;
        Some(d)
    }
    fn install_update(&self, path: &std::path::Path) {
        call_with_string("installUpdate", &path.display().to_string());
    }
}

#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    ACTIVITY.store(app.activity_as_ptr(), Ordering::Release);
    android_logger::init_once(android_logger::Config::default().with_max_level(log::LevelFilter::Info).with_tag("ytm"));
    let files = app.internal_data_path().unwrap_or_else(|| "/data/local/tmp".into());
    ytm::auth::set_dirs(files.join("config"), files.join("cache"));
    let engine = ui::engine(|| {
        let mut auth = ytm::auth::load();
        let chosen = ytm::auth::saved_account();
        if let Some(n) = chosen {
            auth.authuser = n.to_string();
        }
        ui::new_engine(Client::new(auth), chosen.is_none())
    });
    // The status line to the log too (adb logcat -s ytm), once.
    static LOGGER: std::sync::Once = std::sync::Once::new();
    LOGGER.call_once(|| {
        let shared = engine.clone();
        std::thread::spawn(move || {
            let mut last = String::new();
            loop {
                std::thread::sleep(std::time::Duration::from_millis(300));
                let now = ui::lock(&shared).status.clone();
                if now != last {
                    log::info!("status: {now}");
                    last = now;
                }
            }
        });
    });
    let options = eframe::NativeOptions { android_app: Some(app), ..Default::default() };
    let platform = Android { files };
    if let Err(e) = eframe::run_native("ytm", options, Box::new(move |cc| Ok(Box::new(ui::App::new(cc, engine, Box::new(platform)))))) {
        log::error!("window: {e}");
    }
}

// --- Java → Rust: io.github.dabdavis.ytm.Native --------------------------------

fn string(env: &mut JNIEnv, s: &JString) -> String {
    env.get_string(s).map(Into::into).unwrap_or_default()
}

/// Play/pause from the notification, the lock screen or a headset:
/// 0 toggle, 1 next, 2 previous, 3 play, 4 pause.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_dabdavis_ytm_Native_command(_env: JNIEnv, _: JClass, cmd: jint) {
    let Some(shared) = ui::shared() else { return };
    let mut e = ui::lock(&shared);
    match cmd {
        0 => e.toggle_pause(),
        1 => e.next(),
        2 => e.prev(),
        3 if e.paused() => e.toggle_pause(),
        4 if !e.paused() => e.toggle_pause(),
        _ => {}
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_dabdavis_ytm_Native_seek(_env: JNIEnv, _: JClass, ms: jlong) {
    if let Some(shared) = ui::shared() {
        ui::lock(&shared).seek_to(ms as f64 / 1000.0);
    }
}

/// For the notification: "title\tartist\tplaying(0/1)\tposition ms\tduration
/// ms\tart URL", or "" with nothing playing.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_dabdavis_ytm_Native_state(env: JNIEnv, _: JClass) -> jstring {
    let s = match ui::shared() {
        Some(shared) => {
            let e = ui::lock(&shared);
            match e.now_playing() {
                Some(t) => format!(
                    "{}\t{}\t{}\t{}\t{}\t{}",
                    t.title.replace('\t', " "),
                    t.artist.replace('\t', " "),
                    (!e.paused()) as u8,
                    (e.position() * 1000.0) as i64,
                    (e.duration().unwrap_or(0.0) * 1000.0) as i64,
                    t.thumb
                ),
                None => String::new(),
            }
        }
        None => String::new(),
    };
    env.new_string(s).map(|s| s.into_raw()).unwrap_or(std::ptr::null_mut())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_dabdavis_ytm_Native_search(mut env: JNIEnv, _: JClass, q: JString) {
    let q = string(&mut env, &q);
    ui::send(Inbound::Search(q));
}

/// The web view's cookies for music.youtube.com once signed in.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_dabdavis_ytm_Native_signedIn(mut env: JNIEnv, _: JClass, cookies: JString) {
    let header = string(&mut env, &cookies);
    let r = ytm::login::import_header(&header).map(|(_, n)| format!("Signed in ({n} cookies)"));
    if let Err(e) = &r {
        log::warn!("sign-in: {e}");
    }
    ui::send(Inbound::SignedIn(r));
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_dabdavis_ytm_Native_cookiesFile(mut env: JNIEnv, _: JClass, text: JString) {
    let text = string(&mut env, &text);
    let r = ytm::login::import_text(&text, "That file").map(|(_, n)| format!("Signed in from the cookies file ({n} cookies)"));
    if let Err(e) = &r {
        log::warn!("cookies file: {e}");
    }
    ui::send(Inbound::SignedIn(r));
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_dabdavis_ytm_Native_insets(_env: JNIEnv, _: JClass, top: jfloat, bottom: jfloat) {
    INSET_TOP.store(top.to_bits(), Ordering::Relaxed);
    INSET_BOTTOM.store(bottom.to_bits(), Ordering::Relaxed);
}

/// The installer's answer to an update (shown in the status line).
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_dabdavis_ytm_Native_installStatus(mut env: JNIEnv, _: JClass, msg: JString) {
    let msg = string(&mut env, &msg);
    if let Some(shared) = ui::shared() {
        ui::lock(&shared).status = msg;
    }
}
