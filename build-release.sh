#!/bin/sh
# Portable Linux release build: links against glibc 2.28 (Debian 10+,
# Ubuntu 20.04+, RHEL 8+) with cargo-zigbuild, strips it and checks the
# result. Builds for this machine's architecture (x86_64 or aarch64).
# Output: dist/ytm-<arch>-linux
#
# Needs: cargo-zigbuild (cargo install cargo-zigbuild), zig (on PATH, or
# `pip install ziglang` in the python3 on PATH), ALSA headers.
set -eu
cd "$(dirname "$0")"
GLIBC=2.28
ARCH=${ARCH:-$(uname -m)}
TARGET=$ARCH-unknown-linux-gnu
OUT=dist/ytm-$ARCH-linux
# The binary links libasound.so; the build machine's copy wants a newer
# glibc than $GLIBC, but at run time the user's own libasound is loaded.
# (With --target, RUSTFLAGS applies to ytm, not to build scripts.)
export RUSTFLAGS="-C link-arg=-Wl,--allow-shlib-undefined"
export PKG_CONFIG_ALLOW_CROSS=1
cargo zigbuild --release --bin ytm --target "$TARGET.$GLIBC"
mkdir -p dist
strip -o "$OUT" "target/$TARGET/release/ytm"
max=$(objdump -T "$OUT" | grep -o 'GLIBC_[0-9.]*' | sort -uV | tail -1)
echo "$OUT: $(du -h "$OUT" | cut -f1), needs $max"
[ "$max" = "GLIBC_$GLIBC" ] || { echo "expected GLIBC_$GLIBC at most" >&2; exit 1; }
