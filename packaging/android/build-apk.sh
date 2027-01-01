#!/usr/bin/env bash
# Build and debug-sign an experimental Android APK for featherspot without Gradle.
# Usage: packaging/android/build-apk.sh [--release] [--abi arm64-v8a|x86_64]
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
PROFILE="debug"
CARGO_PROFILE_ARGS=()
ABI="arm64-v8a"

while [ "$#" -gt 0 ]; do
  case "$1" in
    --release) PROFILE="release"; CARGO_PROFILE_ARGS=(--release) ;;
    --abi) shift; ABI="$1" ;;
    --abi=*) ABI="${1#--abi=}" ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
  shift
done

case "$ABI" in
  arm64-v8a) TARGET="aarch64-linux-android"; NDK_PREFIX="aarch64-linux-android" ;;
  x86_64)    TARGET="x86_64-linux-android";  NDK_PREFIX="x86_64-linux-android" ;;
  *) echo "unsupported ABI: $ABI" >&2; exit 2 ;;
esac

export PATH="$HOME/.cargo/bin:$HOME/.local/share/kotlin/kotlinc/bin:$PATH"

SDK="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Android/Sdk}}"
NDK="${ANDROID_NDK_LATEST_HOME:-${ANDROID_NDK_HOME:-$(ls -1d "$SDK"/ndk/* 2>/dev/null | sort -V | tail -n 1)}}"
PLATFORM_DIR="$(ls -1d "$SDK"/platforms/android-* 2>/dev/null | sort -V | tail -n 1)"
BUILD_TOOLS="$(ls -1d "$SDK"/build-tools/* 2>/dev/null | sort -V | tail -n 1)"
ANDROID_JAR="$PLATFORM_DIR/android.jar"
NDK_BIN="$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin"
CC_PATH="$NDK_BIN/${NDK_PREFIX}26-clang"
CXX_PATH="$NDK_BIN/${NDK_PREFIX}26-clang++"
AR_PATH="$NDK_BIN/llvm-ar"
RANLIB_PATH="$NDK_BIN/llvm-ranlib"

TARGET_ENV="${TARGET//-/_}"
TARGET_UPPER="$(printf '%s' "$TARGET_ENV" | tr '[:lower:]' '[:upper:]')"
export "CC_${TARGET_ENV}=$CC_PATH"
export "CXX_${TARGET_ENV}=$CXX_PATH"
export "AR_${TARGET_ENV}=$AR_PATH"
export "RANLIB_${TARGET_ENV}=$RANLIB_PATH"
export "CARGO_TARGET_${TARGET_UPPER}_LINKER=$CC_PATH"

echo "Building featherspot-android ($TARGET, $PROFILE)..."
cargo build --manifest-path "$ROOT/Cargo.toml" --target "$TARGET" -p featherspot-android ${CARGO_PROFILE_ARGS[@]+"${CARGO_PROFILE_ARGS[@]}"}

SO_PATH="$ROOT/target/$TARGET/$PROFILE/libfeatherspot_android.so"
if [ ! -f "$SO_PATH" ]; then
  echo "missing shared library: $SO_PATH" >&2
  exit 1
fi

# Locate Rune's Android Kotlin host sources from Cargo's git checkout.
CARGO_HOME_DIR="${CARGO_HOME:-$HOME/.cargo}"
RUNE_DIR="$(ls -1d "$CARGO_HOME_DIR"/git/checkouts/rune-*/cf16c6a 2>/dev/null | head -n 1)"
if [ -z "$RUNE_DIR" ] || [ ! -d "$RUNE_DIR/crates/rune/android/src/main/java/dev/rune" ]; then
  echo "could not locate Rune Android Kotlin sources under $CARGO_HOME_DIR/git/checkouts" >&2
  exit 1
fi

OUT="$ROOT/target/android/featherspot/$ABI"
rm -rf "$OUT"
mkdir -p "$OUT/res/mipmap-xxxhdpi" "$OUT/compiled-res" "$OUT/dex" "$OUT/apk/lib/$ABI"

cp "$ROOT/apps/featherplay/ui/logo/featherspot-icon.png" "$OUT/res/mipmap-xxxhdpi/ic_launcher.png"

echo "Compiling resources and linking manifest..."
"$BUILD_TOOLS/aapt2" compile --dir "$OUT/res" -o "$OUT/compiled-res/res.zip"
"$BUILD_TOOLS/aapt2" link \
  -I "$ANDROID_JAR" \
  --manifest "$ROOT/packaging/android/AndroidManifest.xml" \
  "$OUT/compiled-res/res.zip" \
  -o "$OUT/unaligned.apk"

echo "Compiling Kotlin host (dev.rune + FeatherspotActivity + FeatherspotMedia + FeatherspotPlaybackService)..."
kotlinc -cp "$ANDROID_JAR" -jvm-target 11 -d "$OUT/classes.jar" \
  "$RUNE_DIR"/crates/rune/android/src/main/java/dev/rune/*.kt \
  "$ROOT/packaging/android/FeatherspotActivity.kt" \
  "$ROOT/packaging/android/FeatherspotMedia.kt" \
  "$ROOT/packaging/android/FeatherspotPlaybackService.kt"

KOTLINC_BIN="$(command -v kotlinc)"
KOTLIN_HOME="$(cd "$(dirname "$KOTLINC_BIN")/.." && pwd)"
D8_INPUTS=("$OUT/classes.jar")
if [ -f "$KOTLIN_HOME/lib/kotlin-stdlib.jar" ]; then
  D8_INPUTS+=("$KOTLIN_HOME/lib/kotlin-stdlib.jar")
fi

echo "Dexing bytecode..."
"$BUILD_TOOLS/d8" --lib "$ANDROID_JAR" --min-api 26 --output "$OUT/dex" "${D8_INPUTS[@]}"

echo "Packaging and stripping native library..."
cp "$OUT"/dex/classes*.dex "$OUT/apk/"
STAGED_SO="$OUT/apk/lib/$ABI/libfeatherspot_android.so"
"$NDK_BIN/llvm-strip" --strip-debug -o "$STAGED_SO" "$SO_PATH"

python3 - "$OUT/unaligned.apk" "$OUT/apk" "lib/$ABI/libfeatherspot_android.so" <<'PY'
import glob, os, sys, zipfile

apk_path, apk_dir, so_rel = sys.argv[1], sys.argv[2], sys.argv[3]
with zipfile.ZipFile(apk_path, "a") as zf:
    for dex in sorted(glob.glob(os.path.join(apk_dir, "classes*.dex"))):
        zf.write(dex, os.path.basename(dex), compress_type=zipfile.ZIP_DEFLATED)
    zf.write(os.path.join(apk_dir, so_rel), so_rel, compress_type=zipfile.ZIP_STORED)
PY

"$BUILD_TOOLS/zipalign" -f -P 16 4 "$OUT/unaligned.apk" "$OUT/aligned.apk"

TMP_KEYSTORE=""
cleanup_keystore() {
  if [ -n "$TMP_KEYSTORE" ] && [ -f "$TMP_KEYSTORE" ]; then
    rm -f "$TMP_KEYSTORE"
  fi
}
trap cleanup_keystore EXIT

if [ -n "${ANDROID_KEYSTORE_PATH:-}" ]; then
  KEYSTORE="$ANDROID_KEYSTORE_PATH"
  KS_PASS="${ANDROID_KEYSTORE_PASS:-android}"
  KEY_ALIAS="${ANDROID_KEY_ALIAS:-featherspot}"
  KEY_PASS="${ANDROID_KEY_PASS:-$KS_PASS}"
elif [ -n "${ANDROID_KEYSTORE_BASE64:-}" ]; then
  TMP_KEYSTORE="$(mktemp "$OUT/signing-XXXXXX.jks")"
  chmod 600 "$TMP_KEYSTORE"
  printf '%s' "$ANDROID_KEYSTORE_BASE64" | base64 -d > "$TMP_KEYSTORE"
  KEYSTORE="$TMP_KEYSTORE"
  KS_PASS="${ANDROID_KEYSTORE_PASS:?ANDROID_KEYSTORE_PASS must be set when using ANDROID_KEYSTORE_BASE64}"
  KEY_ALIAS="${ANDROID_KEY_ALIAS:-featherspot}"
  KEY_PASS="${ANDROID_KEY_PASS:-$KS_PASS}"
else
  KEYSTORE="$ROOT/target/android/debug.keystore"
  KS_PASS="android"
  KEY_ALIAS="androiddebugkey"
  KEY_PASS="android"
  if [ ! -f "$KEYSTORE" ]; then
    keytool -genkeypair -noprompt -keystore "$KEYSTORE" -storepass "$KS_PASS" -keypass "$KEY_PASS" \
      -alias "$KEY_ALIAS" -keyalg RSA -keysize 2048 -validity 10000 \
      -dname "CN=featherspot Debug,O=featherspot,C=US" >/dev/null 2>&1
  fi
fi

APK="$OUT/featherspot-${ABI}.apk"
"$BUILD_TOOLS/apksigner" sign \
  --ks "$KEYSTORE" \
  --ks-key-alias "$KEY_ALIAS" \
  --ks-pass "pass:$KS_PASS" \
  --key-pass "pass:$KEY_PASS" \
  --out "$APK" "$OUT/aligned.apk"
"$BUILD_TOOLS/zipalign" -c -P 16 4 "$APK"

echo "Built APK: $APK"
ls -lh "$APK"
