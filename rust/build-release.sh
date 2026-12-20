#!/bin/sh
# Portable release build: links against glibc 2.28 (Debian 10+, Ubuntu
# 20.04+, RHEL 8+) with cargo-zigbuild, strips it and checks the result.
# Output: dist/ytm-x86_64-linux
#
# Needs: cargo-zigbuild (cargo install cargo-zigbuild), zig (on PATH, or
# `pip install ziglang` in the python3 on PATH), ALSA headers.
set -eu
cd "$(dirname "$0")"
GLIBC=2.28
TARGET=x86_64-unknown-linux-gnu
# The binary links libasound.so; the build machine's copy wants a newer
# glibc than $GLIBC, but at run time the user's own libasound is loaded.
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=-Wl,--allow-shlib-undefined"
export PKG_CONFIG_ALLOW_CROSS=1
cargo zigbuild --release --bin ytm --target "$TARGET.$GLIBC"
mkdir -p dist
strip -o dist/ytm-x86_64-linux "target/$TARGET/release/ytm"
max=$(objdump -T dist/ytm-x86_64-linux | grep -o 'GLIBC_[0-9.]*' | sort -uV | tail -1)
echo "dist/ytm-x86_64-linux: $(du -h dist/ytm-x86_64-linux | cut -f1), needs $max"
[ "$max" = "GLIBC_$GLIBC" ] || { echo "expected GLIBC_$GLIBC at most" >&2; exit 1; }
