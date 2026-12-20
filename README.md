# ytm: lightweight YouTube Music for Linux, Windows, macOS and Android

A small native window (Rust, egui on wgpu) for YouTube Music: search, songs,
radio, your liked songs and history, with album art. One file: no Python,
mpv, yt-dlp or deno. It signs in with the YouTube cookies of a browser on the
same computer.

About 150 MB of memory and under 2% of one core while playing.

(Earlier versions were a Python terminal app on mpv and yt-dlp; it is in the
git history before this rewrite.)

## Install

Download from the [releases](https://github.com/DabDavis/yt-music-lite/releases):

| System | File | |
|---|---|---|
| Linux (x86_64) | `ytm-x86_64-linux` | `chmod +x ytm-x86_64-linux && mv ytm-x86_64-linux ~/.local/bin/ytm` |
| Linux (ARM: Raspberry Pi 4/5, ARM laptops) | `ytm-aarch64-linux` | the same, with `aarch64` |
| Windows 10/11 | `ytm-x86_64-windows.exe` | run it; see below |
| macOS 11+ (Apple Silicon and Intel) | `ytm-macos.zip` | unzip, move `ytm.app` to Applications; see below |
| Android 8+ | `ytm-android.apk` | open it on the phone; see below |

ytm keeps itself up to date: when a new version is released it downloads
it (checking its SHA-256), puts it in place of the old one and restarts
into it, at once if nothing is playing, else when you choose *Restart now*. On
Android it downloads the new APK and asks you to install it (Android shows
its own confirmation).
Set `YTM_NO_UPDATE=1` to turn that off. Copies you build yourself don't
update themselves.

`SHA256SUMS.txt` lists each file's checksum (`sha256sum -c SHA256SUMS.txt --ignore-missing`).

- **Linux**: glibc 2.28 or newer (Debian 10+, Ubuntu 20.04+, RHEL 8+,
  Fedora, Arch, Raspberry Pi OS 11+), ALSA (`libasound.so.2`, on every
  desktop) and a graphics driver with Vulkan or OpenGL.
- **Windows**: the program is not code-signed, so SmartScreen may say
  "Windows protected your PC": choose *More info*, then *Run anyway*.
- **macOS**: the app is not notarized by Apple, so the first time,
  right-click (Control-click) `ytm.app` and choose *Open*, then *Open*
  again. If macOS still refuses, run `xattr -dr com.apple.quarantine /Applications/ytm.app`.

- **Android**: open the APK on the phone and allow your browser or files
  app to install it (Android asks once). Sign in with your Google account
  on the page ytm opens. If Google won't sign you in there ("This browser
  or app may not be secure"), use *Sign in with a cookies file* instead:
  copy a `cookies.txt` to the phone, either the one `ytm --login` wrote on
  your computer (see *Sign in*) or one exported with a
  browser extension from a browser signed in to music.youtube.com. It
  keeps playing in the background (Back leaves it playing), with the song
  and its controls in the notification and on the lock screen.

Or build it: Rust and a C compiler, plus on Linux the ALSA headers
(`libasound2-dev` or `alsa-lib-devel`):

    git clone https://github.com/DabDavis/yt-music-lite && cd yt-music-lite
    cargo build --release        # target/release/ytm (ytm.exe on Windows)

## Sign in

Sign in at music.youtube.com in a browser, then pick that browser in the
window that ytm opens (or use the command line, below).

| Browser | Linux | Windows | macOS |
|---|---|---|---|
| Firefox | yes | yes | yes |
| Chromium, Brave, Edge, Vivaldi | yes | yes (close the browser first) | yes |
| Chrome | yes | no: Chrome 127+ locks its cookies to itself | yes |
| any other browser | cookies.txt | cookies.txt | cookies.txt |

**cookies.txt**: with a browser extension that exports cookies in Netscape
format (for example "Get cookies.txt LOCALLY"), export them while on
music.youtube.com, then drop the file on ytm's sign-in window, or enter its
path there. This works with any browser on any system.

Linux and macOS may ask for permission: Chromium-family browsers keep the
key to their cookies in the desktop keyring (Linux) or the Keychain
(macOS; choose *Allow*).

The command line does the same (on Windows, from a terminal):

    ytm --login                  # the most recently used signed-in profile
    ytm --login firefox          # or chromium, chrome, brave, edge, vivaldi
    ytm --login "chromium:Profile 1"
    ytm --import cookies.txt
    ytm --browsers               # list the profiles found
    ytm --logout

The cookies are saved privately in `~/.config/ytm/cookies.txt` (Linux),
`%APPDATA%\ytm\cookies.txt` (Windows) or
`~/Library/Application Support/ytm/cookies.txt` (macOS).

If the browser is signed in to several Google accounts, choose one in the
menu at the bottom right. ytm picks a YouTube Premium account on its own
when there is one: Premium has no pre-roll ad wait, so songs start in about
a second (other accounts wait ~5 s on the first song).

## Keys

When the search box is not focused:

| Key | |
|---|---|
| `/` | search |
| `A` | listen again (the start screen: YouTube Music's picks from what you play most) |
| `L` / `H` | liked songs / history |
| Enter | play the selected song |
| `a` | add to queue |
| `r` | start radio from the song |
| space | pause |
| `n` / `p` | next / previous |
| ← / → | seek 10 s |
| `+` / `-` | volume |
| Tab | switch between results and queue |
| `d` | remove from queue |
| `c` | clear the queue |
| `R` | auto-radio on/off (keeps the queue topped up) |

Mouse: click selects, double-click plays, right-click for a menu.

## Build

    cargo build --release          # target/release/ytm

The Android app: `android/build-apk.sh` (needs the Android SDK and NDK, a
JDK and `cargo-ndk`; see the script) builds `dist/ytm-android.apk`.
`YTM_MOBILE=1` shows the phone layout on a computer.

The test tools: `streamtest [QUERY]` (checks every audio URL of a song),
`play [QUERY]` (one song, no window), `enginetest "SCRIPT"` (drives the
player engine from a script).

Releases are built by GitHub Actions (`.github/workflows/release.yml`)
when a `v*` tag is pushed: Linux x86_64 and ARM, Windows, and a universal
macOS app, published with their checksums. `ci.yml` builds and tests every
push on all of them.

The portable Linux binary (glibc 2.28, stripped, checked) can also be
built locally with `./build-release.sh` into `dist/ytm-<arch>-linux`. It
needs [cargo-zigbuild](https://github.com/rust-cross/cargo-zigbuild)
(`cargo install cargo-zigbuild`) and zig (`pip install ziglang`).

## How it works

- `api.rs`: YouTube Music's InnerTube API (search, radio, library).
- `stream.rs`, `jsc.rs`: a song's audio URL from the TV client's player
  request; its `n` and signature challenges are solved by yt-dlp's EJS
  scripts (`ejs/`, public domain) in an embedded QuickJS. The solver's
  reduced player is cached (`~/.cache/ytm` on Linux).
- `source.rs`, `player.rs`: ranged download into memory, AAC decoding
  (symphonia), output through cpal.
- `engine.rs`: queue, prefetching the next song, radio.
- `login.rs`: browser cookies (Firefox SQLite; Chromium AES with the
  key from the keyring on Linux, the Keychain on macOS, DPAPI on
  Windows) and cookies.txt import.
- `main.rs`: the window (egui on wgpu).

When YouTube changes its player, the solver scripts in `ejs/` may need
updating from [yt-dlp/ejs](https://github.com/yt-dlp/ejs).

## License

MIT. `ejs/` is from yt-dlp/ejs (Unlicense), bundling meriyah (ISC) and
astring (MIT).
