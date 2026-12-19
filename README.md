# ytm — lightweight YouTube Music in the terminal

Python curses UI + `ytmusicapi` (search, radio, liked songs) + `mpv --no-video` (playback via `yt-dlp` + `deno`).
About 170 MB RAM and ~4% CPU while playing, versus a browser tab's 600 MB+.

## Install (Linux)

    sudo apt install mpv python3-venv        # or your distro's equivalent
    git clone https://github.com/dabdavis/yt-music-lite && cd yt-music-lite
    python3 -m venv .venv && .venv/bin/pip install -r requirements.txt
    ln -s "$PWD/ytm" ~/.local/bin/ytm

## Use

    ytm                      # run (symlinked into ~/.local/bin)
    ytm --login firefox      # sign in once: copies YouTube cookies from a browser profile
    ytm --login chromium     #   (or firefox:PROFILE). Stored in ~/.config/ytm, mode 600
    YTM_AUTHUSER=1 ytm --login firefox   # if your Premium account is the 2nd Google account in that browser
    ytm --logout

Keys: `/` search · `L` liked songs · `H` history · `i` toggle album art · Enter play · `a` add to queue · `r` radio from track ·
space pause · `n`/`p` next/prev · ←/→ seek 10s · `+`/`-` volume · Tab switch pane ·
`d` remove from queue · `c` clear · `R` toggle auto-radio (keeps queue topped up) · `q` quit

Keep `yt-dlp` fresh — YouTube breaks old versions often:

    .venv/bin/pip install -U "yt-dlp[default]"

Album art is drawn with ▀ half-blocks in 256 colours (needs a 256-colour terminal and ≥26 rows).
Change `ART` in ytm.py for a bigger/smaller picture. Extra mpv flags: `YTM_MPV_ARGS="--ao=pulse" ytm`.

## License

MIT
