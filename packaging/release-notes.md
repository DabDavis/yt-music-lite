ytm now runs on **Linux, Windows and macOS**, and opens on your **Listen again**.

## Downloads

| System | File |
|---|---|
| Linux x86_64 (glibc 2.28+: Debian 10+, Ubuntu 20.04+, RHEL 8+, Fedora, Arch) | `ytm-x86_64-linux` |
| Linux ARM (Raspberry Pi 4/5, ARM laptops) | `ytm-aarch64-linux` |
| Windows 10/11 | `ytm-x86_64-windows.exe` |
| macOS 11+ (Apple Silicon and Intel) | `ytm-macos.zip` |

Checksums: `SHA256SUMS.txt`.

- **Linux**: `chmod +x ytm-*-linux` and run it.
- **Windows**: not code-signed, so SmartScreen may warn: *More info* → *Run anyway*.
- **macOS**: not notarized, so the first time right-click `ytm.app` → *Open* → *Open*.

The Windows and macOS builds are new and have only been tested by automated builds so far: please report problems in the issues.

## New

- **Listen again** start screen: YouTube Music's picks from what you play most, then your Replay Mix. Button and key `A` to come back to it.
- **Sign in on every system**: Firefox everywhere; Chromium, Brave, Edge and Vivaldi on all three (on Windows, close the browser first); Chrome on Linux and macOS. Chrome on Windows locks its cookies to itself since version 127: use Firefox there, or:
- **Import a cookies.txt** exported by a browser extension, from any browser: drop it on the sign-in window, type its path there, or `ytm --import FILE`.
- Linux ARM build.

## Upgrading

Your sign-in carries over on Linux (`~/.config/ytm/cookies.txt`).
