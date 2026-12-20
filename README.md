# ytm: lightweight YouTube Music for Linux

A small native window (Rust, egui on wgpu) for YouTube Music: search, songs,
radio, your liked songs and history, with album art. One binary: no Python,
mpv, yt-dlp or deno. It signs in with the YouTube cookies of a browser on the
same computer.

About 150 MB of memory and under 2% of one core while playing.

(Earlier versions were a Python terminal app on mpv and yt-dlp; it is in the
git history before this rewrite.)

## Install

Download `ytm-x86_64-linux` from the
[releases](https://github.com/DabDavis/yt-music-lite/releases), then:

    chmod +x ytm-x86_64-linux && mv ytm-x86_64-linux ~/.local/bin/ytm
    ytm

It needs Linux on x86_64 with glibc 2.28 or newer (Debian 10+, Ubuntu
20.04+, RHEL 8+, Fedora, Arch), ALSA (`libasound.so.2`, on every desktop)
and a graphics driver with Vulkan or OpenGL.

Or build it (Rust, a C compiler and the ALSA headers: `libasound2-dev` or
`alsa-lib-devel`):

    git clone https://github.com/DabDavis/yt-music-lite && cd yt-music-lite
    cargo build --release
    ln -s "$PWD/target/release/ytm" ~/.local/bin/ytm

## Sign in

Sign in at music.youtube.com in Firefox or a Chromium-family browser
(Chromium, Chrome, Brave, Edge, Vivaldi), then either pick that browser in
the window that ytm opens, or run:

    ytm --login                  # the most recently used signed-in profile
    ytm --login firefox          # or chromium, chrome, brave, edge, vivaldi
    ytm --login "chromium:Profile 1"
    ytm --browsers               # list the profiles found
    ytm --logout

The cookies are saved in `~/.config/ytm/cookies.txt`, readable only by you.
Chromium-family browsers keep the key to their cookies in the desktop
keyring, which may ask to be unlocked.

If the browser is signed in to several Google accounts, choose one in the
menu at the bottom right. ytm picks a YouTube Premium account on its own
when there is one: Premium has no pre-roll ad wait, so songs start in about
a second (other accounts wait ~5 s on the first song).

## Keys

When the search box is not focused:

| Key | |
|---|---|
| `/` | search |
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

The test tools: `streamtest [QUERY]` (checks every audio URL of a song),
`play [QUERY]` (one song, no window), `enginetest "SCRIPT"` (drives the
player engine from a script).

The portable release (glibc 2.28, stripped, checked) is built by
`./build-release.sh` into `dist/ytm-x86_64-linux`. It needs
[cargo-zigbuild](https://github.com/rust-cross/cargo-zigbuild)
(`cargo install cargo-zigbuild`) and zig (`pip install ziglang`).

## How it works

- `api.rs`: YouTube Music's InnerTube API (search, radio, library).
- `stream.rs`, `jsc.rs`: a song's audio URL from the TV client's player
  request; its `n` and signature challenges are solved by yt-dlp's EJS
  scripts (`ejs/`, public domain) in an embedded QuickJS. The solver's
  reduced player is cached in `~/.cache/ytm`.
- `source.rs`, `player.rs`: ranged download into memory, AAC decoding
  (symphonia), output through cpal.
- `engine.rs`: queue, prefetching the next song, radio.
- `login.rs`: browser cookies (Firefox SQLite; Chromium AES with the
  keyring's key).
- `main.rs`: the window (egui on wgpu).

When YouTube changes its player, the solver scripts in `ejs/` may need
updating from [yt-dlp/ejs](https://github.com/yt-dlp/ejs).

## License

MIT. `ejs/` is from yt-dlp/ejs (Unlicense), bundling meriyah (ISC) and
astring (MIT).
