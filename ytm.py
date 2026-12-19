#!/usr/bin/env python3
"""ytm - a tiny terminal YouTube Music player (ytmusicapi + mpv)."""
import curses
import json
import os
import socket
import subprocess
import sys
import tempfile
import threading
import time

from ytmusicapi import YTMusic

try:
    from PIL import Image
except ImportError:  # art is optional
    Image = None

ART = 24  # album art size in pixels: ART columns x ART/2 rows (half-block cells)

HERE = os.path.dirname(os.path.realpath(__file__))
YTDLP = os.path.join(HERE, ".venv", "bin", "yt-dlp")
CONF = os.path.join(os.path.expanduser("~/.config"), "ytm")
COOKIES = os.path.join(CONF, "cookies.txt")
AUTH = os.path.join(CONF, "browser.json")
SOCK = os.path.join(tempfile.gettempdir(), f"ytm-mpv-{os.getpid()}.sock")

HELP = ("/ search  L liked  H history  i art  ⏎ play  a add  r radio  ␣ pause  n/p next/prev  "
        "←/→ seek  +/- vol  tab switch  d remove  c clear  R autoradio  q quit")


class Mpv:
    """Minimal mpv JSON-IPC client."""

    def __init__(self):
        args = ["mpv", "--idle=yes", "--no-video", "--no-terminal",
                "--audio-display=no", f"--input-ipc-server={SOCK}",
                "--ytdl-format=bestaudio/best", "--volume=70",
                "--demuxer-max-bytes=20MiB", "--demuxer-max-back-bytes=5MiB"]
        if os.path.exists(YTDLP):
            args.append(f"--script-opts=ytdl_hook-ytdl_path={YTDLP}")
        raw = []
        deno = os.path.join(HERE, ".venv", "bin", "deno")
        if os.path.exists(deno):
            raw.append(f"js-runtimes=deno:{deno}")
        if os.path.exists(COOKIES):
            raw.append(f"cookies={COOKIES}")
        if raw:
            args.append("--ytdl-raw-options=" + ",".join(raw))
        args += os.environ.get("YTM_MPV_ARGS", "").split()  # extra mpv flags
        self.proc = subprocess.Popen(args, stdin=subprocess.DEVNULL,
                                     stdout=subprocess.DEVNULL,
                                     stderr=subprocess.DEVNULL)
        self.lock = threading.Lock()
        self.rid = 0
        for _ in range(100):
            if os.path.exists(SOCK):
                break
            time.sleep(0.05)
        self.sock = socket.socket(socket.AF_UNIX)
        self.sock.connect(SOCK)
        self.sock.settimeout(2)
        self.buf = b""

    def cmd(self, *args):
        with self.lock:
            self.rid += 1
            rid = self.rid
            self.sock.sendall(json.dumps({"command": list(args),
                                          "request_id": rid}).encode() + b"\n")
            while True:
                while b"\n" not in self.buf:
                    chunk = self.sock.recv(65536)
                    if not chunk:
                        return None
                    self.buf += chunk
                line, self.buf = self.buf.split(b"\n", 1)
                msg = json.loads(line)
                if msg.get("request_id") == rid:
                    return msg.get("data") if msg.get("error") == "success" else None

    def get(self, prop):
        try:
            return self.cmd("get_property", prop)
        except (OSError, ValueError):
            return None

    def close(self):
        try:
            self.cmd("quit")
        except Exception:
            pass
        self.proc.terminate()
        try:
            os.unlink(SOCK)
        except OSError:
            pass


def fmt_time(s):
    if s is None:
        return "--:--"
    s = int(s)
    return f"{s // 60}:{s % 60:02d}"


def track_from(item):
    vid = item.get("videoId")
    if not vid:
        return None
    artists = ", ".join(a["name"] for a in (item.get("artists") or []) if a.get("name"))
    thumbs = item.get("thumbnails") or item.get("thumbnail") or []
    if isinstance(thumbs, dict):
        thumbs = thumbs.get("thumbnails", [])
    album = item.get("album")
    return {"id": vid, "title": item.get("title") or "?", "artist": artists,
            "dur": item.get("duration") or item.get("length") or "",
            "album": album.get("name", "") if isinstance(album, dict) else "",
            "year": item.get("year") or "",
            "thumb": thumbs[-1]["url"] if thumbs else ""}


def xterm256(r, g, b):
    """Nearest xterm-256 colour index (6x6x6 cube or grey ramp)."""
    levels = (0, 95, 135, 175, 215, 255)

    def near(v):
        return min(range(6), key=lambda i: abs(levels[i] - v))
    ci = (near(r), near(g), near(b))
    cr, cg, cb = (levels[i] for i in ci)
    grey_i = max(0, min(23, round((r + g + b) / 3 - 8) // 10))
    gv = 8 + grey_i * 10
    d_cube = (r - cr) ** 2 + (g - cg) ** 2 + (b - cb) ** 2
    d_grey = (r - gv) ** 2 + (g - gv) ** 2 + (b - gv) ** 2
    return 232 + grey_i if d_grey < d_cube else 16 + 36 * ci[0] + 6 * ci[1] + ci[2]


def fetch_art(url):
    """Download a thumbnail and return ART x ART rows of xterm-256 colours."""
    import io
    import re
    import requests
    url = re.sub(r"=w\d+-h\d+", f"=w{ART * 4}-h{ART * 4}", url)  # ask for a small one
    img = Image.open(io.BytesIO(requests.get(url, timeout=10).content)).convert("RGB")
    w, h = img.size
    side = min(w, h)  # video thumbnails are 16:9 -> centre crop
    img = img.crop(((w - side) // 2, (h - side) // 2,
                    (w + side) // 2, (h + side) // 2)).resize((ART, ART), Image.LANCZOS)
    # <=15 colours -> <=225 (fg, bg) combos, within curses' 254 usable colour pairs
    img = img.quantize(colors=15).convert("RGB")
    px = img.load()
    return [[xterm256(*px[x, y]) for x in range(ART)] for y in range(ART)]


class App:
    def __init__(self, scr):
        self.scr = scr
        self.authed = os.path.exists(AUTH)
        self.yt = YTMusic(AUTH) if self.authed else YTMusic()
        self.mpv = Mpv()
        self.results, self.queue = [], []
        self.focus = "results"
        self.sel = {"results": 0, "queue": 0}
        self.msg = ("Signed in. " if self.authed else "") + "Press / to search YouTube Music"
        self.autoradio = True
        self.radio_busy = False
        self.pending = None
        self.radio_next_try = 0
        self.show_art = Image is not None
        self.art = {}          # video id -> colour grid (None while loading / failed)
        self.art_cells = None  # (video id, [[(char, pair)]]) for the current track

    # ---- queue / playback -------------------------------------------------
    def enqueue(self, tracks, play=False):
        start = len(self.queue)
        for t in tracks:
            self.queue.append(t)
            self.mpv.cmd("loadfile", f"https://www.youtube.com/watch?v={t['id']}",
                         "append-play")
        if play and tracks:
            self.mpv.cmd("set_property", "playlist-pos", start)
            self.mpv.cmd("set_property", "pause", False)

    def start_radio(self, track):
        self.msg = f"Starting radio from {track['title']}…"
        self.draw()
        try:
            wp = self.yt.get_watch_playlist(track["id"], limit=25, radio=True)
            tracks = [t for t in map(track_from, wp.get("tracks", [])) if t]
        except Exception as e:
            self.msg = f"Radio failed: {e}"
            return
        if not tracks or tracks[0]["id"] != track["id"]:
            tracks.insert(0, track)
        self.enqueue(tracks, play=True)
        self.msg = f"Radio: {len(tracks)} tracks queued"

    def extend_radio(self):
        """Background: top up the queue when near its end."""
        seed = self.queue[-1]
        try:
            wp = self.yt.get_watch_playlist(seed["id"], limit=25, radio=True)
            have = {t["id"] for t in self.queue}
            new = [t for t in map(track_from, wp.get("tracks", []))
                   if t and t["id"] not in have]
            self.pending = new[:20]
        except Exception:
            self.pending = []

    def search(self, q):
        self.msg = f"Searching “{q}”…"
        self.draw()
        try:
            res = self.yt.search(q, filter="songs", limit=30)
            if len(res) < 5:
                res += self.yt.search(q, filter="videos", limit=20)
        except Exception as e:
            self.msg = f"Search failed: {e}"
            return
        self.results = [t for t in map(track_from, res) if t]
        self.sel["results"] = 0
        self.focus = "results"
        self.msg = f"{len(self.results)} results"

    def library(self, kind):
        if not self.authed:
            self.msg = "Not signed in: run  ytm --login firefox  (or chromium)"
            return
        self.msg = f"Loading {kind}…"
        self.draw()
        try:
            if kind == "history":
                res = self.yt.get_history()
            else:
                res = self.yt.get_liked_songs(limit=500).get("tracks", [])
        except Exception as e:
            self.msg = f"Loading {kind} failed: {e}"
            return
        self.results = [t for t in map(track_from, res) if t]
        self.sel["results"] = 0
        self.focus = "results"
        self.msg = f"{len(self.results)} {kind} tracks"

    # ---- input ------------------------------------------------------------
    def prompt(self, label):
        curses.curs_set(1)
        h, w = self.scr.getmaxyx()
        text = ""
        while True:
            self.scr.move(h - 1, 0)
            self.scr.clrtoeol()
            self.scr.addnstr(h - 1, 0, label + text, w - 1)
            self.scr.refresh()
            self.scr.timeout(-1)
            ch = self.scr.get_wch()
            if ch in ("\n", "\r", curses.KEY_ENTER):
                break
            if ch == "\x1b":
                text = ""
                break
            if ch in (curses.KEY_BACKSPACE, "\x7f", "\b"):
                text = text[:-1]
            elif isinstance(ch, str) and ch.isprintable():
                text += ch
        curses.curs_set(0)
        self.scr.timeout(1000)
        return text.strip()

    def handle(self, ch):
        lst = self.results if self.focus == "results" else self.queue
        i = self.sel[self.focus]
        cur = lst[i] if 0 <= i < len(lst) else None
        m = self.mpv
        if ch in ("q", "Q"):
            return False
        elif ch == "/":
            q = self.prompt("Search: ")
            if q:
                self.search(q)
        elif ch in (curses.KEY_DOWN, "j"):
            self.sel[self.focus] = min(i + 1, max(len(lst) - 1, 0))
        elif ch in (curses.KEY_UP, "k"):
            self.sel[self.focus] = max(i - 1, 0)
        elif ch == curses.KEY_NPAGE:
            self.sel[self.focus] = min(i + 10, max(len(lst) - 1, 0))
        elif ch == curses.KEY_PPAGE:
            self.sel[self.focus] = max(i - 10, 0)
        elif ch == "\t":
            self.focus = "queue" if self.focus == "results" else "results"
        elif ch in ("\n", "\r", curses.KEY_ENTER) and cur:
            if self.focus == "results":
                self.enqueue([cur], play=True)
            else:
                m.cmd("set_property", "playlist-pos", i)
                m.cmd("set_property", "pause", False)
        elif ch == "a" and cur and self.focus == "results":
            self.enqueue([cur])
            self.msg = f"Queued: {cur['title']}"
        elif ch == "r" and cur:
            self.start_radio(cur)
        elif ch == " ":
            m.cmd("cycle", "pause")
        elif ch == "n":
            m.cmd("playlist-next")
        elif ch == "p":
            m.cmd("playlist-prev")
        elif ch == curses.KEY_RIGHT:
            m.cmd("seek", 10)
        elif ch == curses.KEY_LEFT:
            m.cmd("seek", -10)
        elif ch in ("+", "="):
            m.cmd("add", "volume", 5)
        elif ch in ("-", "_"):
            m.cmd("add", "volume", -5)
        elif ch == "d" and cur and self.focus == "queue":
            m.cmd("playlist-remove", i)
            self.queue.pop(i)
            self.sel["queue"] = min(i, max(len(self.queue) - 1, 0))
        elif ch == "c":
            m.cmd("stop")
            m.cmd("playlist-clear")
            self.queue.clear()
            self.sel["queue"] = 0
        elif ch == "L":
            self.library("liked")
        elif ch == "H":
            self.library("history")
        elif ch == "i":
            self.show_art = not self.show_art and Image is not None
        elif ch == "R":
            self.autoradio = not self.autoradio
            self.msg = f"Auto-radio {'on' if self.autoradio else 'off'}"
        return True

    # ---- drawing ----------------------------------------------------------
    def draw_list(self, y, x, h, w, items, name, playing=None):
        focused = self.focus == name
        title = f" {name.upper()} ({len(items)}) "
        self.scr.addnstr(y, x, title.ljust(w, "─"), w,
                         curses.A_BOLD if focused else curses.A_DIM)
        sel = self.sel[name]
        top = max(0, min(sel - h // 2, len(items) - h))
        for row, idx in enumerate(range(top, min(len(items), top + h))):
            t = items[idx]
            mark = "▶ " if idx == playing else "  "
            dur = t["dur"]
            body = f"{t['title']} — {t['artist']}" if t["artist"] else t["title"]
            line = mark + body
            room = w - len(dur) - 1
            line = (line[:room - 1] + "…") if len(line) > room else line.ljust(room)
            attr = curses.A_REVERSE if (idx == sel and focused) else 0
            if idx == playing:
                attr |= curses.color_pair(1) | curses.A_BOLD
            self.scr.addnstr(y + 1 + row, x, line + " " + dur, w, attr)

    def load_art(self, track):
        try:
            self.art[track["id"]] = fetch_art(track["thumb"])
        except Exception:
            self.art[track["id"]] = None

    def draw_art(self, track, y, x):
        vid = track["id"]
        if vid not in self.art:
            self.art[vid] = None
            if track.get("thumb"):
                threading.Thread(target=self.load_art, args=(track,), daemon=True).start()
        grid = self.art.get(vid)
        if grid and (not self.art_cells or self.art_cells[0] != vid):
            # build colour pairs for this image: top pixel = fg, bottom = bg of "▀"
            pairs, cells = {}, []
            for r in range(0, ART, 2):
                line = []
                for c in range(ART):
                    key = (grid[r][c], grid[r + 1][c])
                    if key not in pairs:
                        pid = 2 + len(pairs)
                        if pid >= min(curses.COLOR_PAIRS, 256):
                            pid = 2  # out of pairs: degrade gracefully
                        else:
                            curses.init_pair(pid, *key)
                        pairs[key] = pid
                    line.append(pairs[key])
                cells.append(line)
            self.art_cells = (vid, cells)
        if self.art_cells and self.art_cells[0] == vid:
            for r, line in enumerate(self.art_cells[1]):
                for c, pid in enumerate(line):
                    self.scr.addstr(y + r, x + c, "▀", curses.color_pair(pid))
        else:  # placeholder frame while loading
            for r in range(ART // 2):
                self.scr.addstr(y + r, x, "░" * ART, curses.A_DIM)

    def draw(self):
        s = self.scr
        s.erase()
        h, w = s.getmaxyx()
        if h < 8 or w < 30:
            s.addnstr(0, 0, "Terminal too small", w - 1)
            s.refresh()
            return
        m = self.mpv
        pos = m.get("playlist-pos")
        pos = pos if isinstance(pos, int) and pos >= 0 else None
        now = self.queue[pos] if pos is not None and pos < len(self.queue) else None
        paused = m.get("pause")
        idle = m.get("idle-active")
        t, d = m.get("time-pos"), m.get("duration")
        vol = m.get("volume")

        # header / now playing (with album art when there is room)
        art = self.show_art and now and h >= ART // 2 + 14 and w >= ART + 40
        hdr_h = ART // 2 if art else 2
        x0 = ART + 3 if art else 1
        tw = w - x0 - 1
        if art:
            self.draw_art(now, 0, 1)
        state = "⏸" if paused else ("■" if idle or not now else "▶")
        title = now["title"] if now else "Nothing playing"
        if now and t is None and not idle:
            title += "  (loading…)"
        s.addnstr(0, x0, f"{state} {title}", tw, curses.A_BOLD)
        row = 1
        if art:
            s.addnstr(1, x0 + 2, now["artist"], tw - 2)
            extra = " · ".join(x for x in (now.get("album"), str(now.get("year") or "")) if x)
            if extra:
                s.addnstr(2, x0 + 2, extra, tw - 2, curses.A_DIM)
            row = hdr_h - 2
        elif now and now["artist"]:
            s.addnstr(0, x0 + 2 + len(title) + 1, f"— {now['artist']}",
                      max(tw - len(title) - 3, 0), curses.A_BOLD)
        bar_w = max(tw - 30, 10)
        frac = (t / d) if t and d else 0
        filled = int(bar_w * frac)
        bar = "━" * filled + "─" * (bar_w - filled)
        info = f"{fmt_time(t)} {bar} {fmt_time(d)}  vol {int(vol or 0)}%"
        info += "  ⟳" if self.autoradio else ""
        s.addnstr(row, x0, info, tw)

        # lists side by side (or stacked if narrow)
        y0 = hdr_h + 1
        body_h = h - 3 - hdr_h
        if w >= 100:
            half = w // 2
            self.draw_list(y0, 0, body_h - 1, half - 1, self.results, "results")
            self.draw_list(y0, half, body_h - 1, w - half - 1, self.queue, "queue", pos)
        else:
            top_h = body_h // 2
            self.draw_list(y0, 0, top_h - 1, w - 1, self.results, "results")
            self.draw_list(y0 + top_h, 0, body_h - top_h - 1, w - 1,
                           self.queue, "queue", pos)

        s.addnstr(h - 2, 0, self.msg, w - 1, curses.A_DIM)
        s.addnstr(h - 1, 0, HELP, w - 1, curses.A_DIM)
        s.refresh()

        # auto-radio: keep the queue topped up
        if self.pending is not None:
            new, self.pending = self.pending, None
            self.enqueue(new)
            self.radio_busy = False
        if (self.autoradio and now and pos is not None
                and pos >= len(self.queue) - 2 and not self.radio_busy
                and time.time() > self.radio_next_try):
            self.radio_busy = True
            self.radio_next_try = time.time() + 30
            threading.Thread(target=self.extend_radio, daemon=True).start()

    def run(self):
        curses.curs_set(0)
        curses.use_default_colors()
        curses.init_pair(1, curses.COLOR_GREEN, -1)
        if curses.COLORS < 256:
            self.show_art = False
        self.scr.timeout(1000)
        self.scr.keypad(True)
        while True:
            self.draw()
            try:
                ch = self.scr.get_wch()
            except curses.error:
                continue
            if ch == curses.KEY_RESIZE:
                continue
            if not self.handle(ch):
                break


def login(spec):
    """Copy YouTube cookies out of a local browser profile, for yt-dlp + ytmusicapi."""
    from http.cookiejar import MozillaCookieJar
    from yt_dlp.cookies import extract_cookies_from_browser
    browser, _, profile = spec.partition(":")
    jar = extract_cookies_from_browser(browser, profile or None)
    # skip ST-* cookies: short-lived per-page tokens that pile up and bloat headers (HTTP 413)
    yt = [c for c in jar if c.domain.endswith(("youtube.com", "google.com"))
          and not c.name.startswith("ST-")]
    if not any(c.name in ("SAPISID", "__Secure-3PAPISID") for c in yt):
        sys.exit(f"No signed-in YouTube session found in {browser}. "
                 "Open music.youtube.com there, sign in, then retry.")
    os.makedirs(CONF, exist_ok=True)
    old = os.umask(0o077)
    try:
        out = MozillaCookieJar(COOKIES)
        for c in yt:
            out.set_cookie(c)
        out.save(ignore_discard=True, ignore_expires=True)
        cookie = "; ".join(f"{c.name}={c.value}" for c in yt
                           if c.domain.endswith("youtube.com"))
        with open(AUTH, "w") as f:
            json.dump({"cookie": cookie,
                       # placeholder: ytmusicapi recomputes it per request from SAPISID
                       "authorization": "SAPISIDHASH 0_0", "x-goog-authuser": os.environ.get("YTM_AUTHUSER", "0"),
                       "origin": "https://music.youtube.com",
                       "user-agent": "Mozilla/5.0 (X11; Linux x86_64; rv:133.0) "
                                     "Gecko/20100101 Firefox/133.0"}, f)
    finally:
        os.umask(old)
    print(f"Saved credentials to {CONF} (private to your user).")


def main():
    os.environ.setdefault("ESCDELAY", "25")
    app = None

    def _run(scr):
        nonlocal app
        app = App(scr)
        app.run()

    try:
        curses.wrapper(_run)
    except KeyboardInterrupt:
        pass
    finally:
        if app:
            app.mpv.close()


if __name__ == "__main__":
    if len(sys.argv) > 1 and sys.argv[1] in ("-h", "--help"):
        print(__doc__ + "\nUsage: ytm [--login firefox|chromium[:profile] | --logout]"
              "\nKeys: " + HELP)
        sys.exit(0)
    if len(sys.argv) > 2 and sys.argv[1] == "--login":
        login(sys.argv[2])
        sys.exit(0)
    if len(sys.argv) > 1 and sys.argv[1] == "--logout":
        for f in (COOKIES, AUTH):
            if os.path.exists(f):
                os.unlink(f)
        print("Signed out.")
        sys.exit(0)
    main()
