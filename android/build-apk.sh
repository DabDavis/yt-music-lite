#!/bin/sh
# Builds dist/ytm-android.apk: the Rust library for arm64 phones (and
# x86_64, for the emulator, with ABIS="arm64-v8a x86_64"), the Java part,
# resources, signed. No Gradle: the SDK's own tools.
#
# Needs: ANDROID_HOME (SDK with platforms;android-36, build-tools;36.1.0,
# an NDK under ndk/), JAVA_HOME (JDK 17+), rustup targets for the ABIs,
# cargo-ndk (cargo install cargo-ndk), libclang (QuickJS bindings).
# DEBUGGABLE=1: a test build adb can look inside (run-as); never release it.
# Signing: YTM_KEYSTORE (+ YTM_KEYSTORE_PASS, YTM_KEY_ALIAS), else a key
# made once in ~/.config/ytm-build/ytm-release.jks. Keep that file: an
# update installs over the app only when signed with the same key.
set -eu
cd "$(dirname "$0")"
: "${ANDROID_HOME:?set ANDROID_HOME}" "${JAVA_HOME:?set JAVA_HOME}"
ABIS=${ABIS:-arm64-v8a}
PLATFORM=$ANDROID_HOME/platforms/android-36/android.jar
BT=$ANDROID_HOME/build-tools/36.1.0
NDK=${ANDROID_NDK_HOME:-$(ls -d "$ANDROID_HOME"/ndk/* | sort -V | tail -1)}
export ANDROID_NDK_HOME=$NDK PATH=$JAVA_HOME/bin:$PATH
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' ../Cargo.toml | head -1)
# 0.4.1 -> 4001: Android only installs a higher versionCode over the app.
CODE=$(echo "$VERSION" | awk -F. '{print $1*1000000 + $2*1000 + $3}')
B=build
rm -rf $B && mkdir -p $B/classes $B/apk/lib $B/res

echo "== Rust ($ABIS)"
set --
for a in $ABIS; do set -- "$@" -t "$a"; done
# The NDK's sysroot for QuickJS's bindings (bindgen).
export BINDGEN_EXTRA_CLANG_ARGS="--sysroot=$NDK/toolchains/llvm/prebuilt/linux-x86_64/sysroot"
cargo ndk "$@" --platform 26 -o $B/apk/lib build --release -p ytm-android

echo "== Java"
javac --release 8 -Xlint:-options -classpath "$PLATFORM" -d $B/classes $(find java -name '*.java')
"$BT/d8" --release --min-api 26 --lib "$PLATFORM" --output $B/apk $(find $B/classes -name '*.class')

echo "== Resources"
"$BT/aapt2" compile --dir res -o $B/res.zip
"$BT/aapt2" link -o $B/base.apk -I "$PLATFORM" --manifest AndroidManifest.xml \
    --min-sdk-version 26 --target-sdk-version 35 --version-code "$CODE" --version-name "$VERSION" \
    $( [ "${DEBUGGABLE:-}" = 1 ] && echo --debug-mode ) $B/res.zip

echo "== APK"
cp $B/base.apk $B/unsigned.apk
(cd $B/apk && zip -qr ../unsigned.apk classes.dex lib)
"$BT/zipalign" -f -p 4 $B/unsigned.apk $B/aligned.apk

KS=${YTM_KEYSTORE:-$HOME/.config/ytm-build/ytm-release.jks}
PASS=${YTM_KEYSTORE_PASS:-}
ALIAS=${YTM_KEY_ALIAS:-ytm}
if [ ! -f "$KS" ] && [ -z "${YTM_KEYSTORE:-}" ]; then
    echo "== Making a signing key: $KS (keep it; updates need it)"
    mkdir -p "$(dirname "$KS")" && chmod 700 "$(dirname "$KS")"
    PASS=$(head -c 24 /dev/urandom | base64 | tr -d '/+=')
    keytool -genkeypair -keystore "$KS" -storepass "$PASS" -alias "$ALIAS" -keyalg RSA -keysize 4096 \
        -validity 10000 -dname "CN=ytm" >/dev/null 2>&1
    printf '%s' "$PASS" > "$KS.pass" && chmod 600 "$KS" "$KS.pass"
fi
[ -n "$PASS" ] || PASS=$(cat "$KS.pass")
mkdir -p ../dist
"$BT/apksigner" sign --ks "$KS" --ks-pass "pass:$PASS" --ks-key-alias "$ALIAS" --out ../dist/ytm-android.apk $B/aligned.apk
"$BT/apksigner" verify ../dist/ytm-android.apk
echo "dist/ytm-android.apk: $(du -h ../dist/ytm-android.apk | cut -f1), version $VERSION ($CODE), $ABIS"
