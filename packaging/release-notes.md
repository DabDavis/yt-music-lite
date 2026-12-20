ytm 0.3.0 adds an **Android app** and **automatic updates**.

## Downloads

| System | File |
|---|---|
| Linux x86_64 (glibc 2.28+) | `ytm-x86_64-linux` |
| Linux ARM (Raspberry Pi 4/5, ARM laptops) | `ytm-aarch64-linux` |
| Windows 10/11 | `ytm-x86_64-windows.exe` |
| macOS 11+ (Apple Silicon and Intel) | `ytm-macos.zip` |
| **Android 8+** | **`ytm-android.apk`** |

Checksums: `SHA256SUMS.txt`.

## New

- **Android app**: the phone layout (tabs, big buttons, tap to play, long-press for more), sign in with your Google account inside the app, search with the phone's keyboard, and it keeps playing in the background and with the screen off, with the song, its art and controls in the notification and on the lock screen. Headset and Bluetooth buttons work.
- **Automatic updates**: from this version on, ytm downloads new releases itself, checks them, replaces itself and restarts (right away if nothing is playing, else it asks). On Android it downloads the APK and Android asks you to install it. `YTM_NO_UPDATE=1` turns it off.
- Radio no longer queues a song again under a title like "Song Explicit" or "Song Official Video".

## Upgrading from 0.2.0 or earlier

Download this version by hand once (earlier versions can't update themselves); later versions arrive on their own.

The Windows, macOS and Android builds have been tested less than Linux: please report problems in the issues.
