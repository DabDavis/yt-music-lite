ytm 0.3.2: Android fixes, and a second way to sign in on the phone.

## Downloads

| System | File |
|---|---|
| Linux x86_64 (glibc 2.28+) | `ytm-x86_64-linux` |
| Linux ARM (Raspberry Pi 4/5, ARM laptops) | `ytm-aarch64-linux` |
| Windows 10/11 | `ytm-x86_64-windows.exe` |
| macOS 11+ (Apple Silicon and Intel) | `ytm-macos.zip` |
| Android 8+ | `ytm-android.apk` |

Checksums: `SHA256SUMS.txt`. On computers, 0.3.0 and 0.3.1 update themselves to this one; on Android, see below.

## Changes

- **Android: sign in with a cookies file.** If Google won't sign you in inside the app ("This browser or app may not be secure"), tap *Sign in with a cookies file* and pick a `cookies.txt`: the one `ytm --login` wrote on your computer, or one exported with a browser extension. Also in the account menu.
- **Android: no more freezing.** Some system changes (new wallpaper colours, theme or font size, a WebView update) made Android recreate the window, and ytm froze ("ytm isn't responding"). It now handles those changes itself.
- **Android: Back** leaves ytm playing in the background, as music apps do, instead of doing nothing.
- **Android: the update banner** is below the status bar. In 0.3.0 and 0.3.1 it was under it, where its *Install now* can't be tapped: **on Android, download and open this APK by hand once**; later versions arrive on their own.
