#!/usr/bin/env bash
set -euo pipefail

# Reproducible build script for VidGrab Android:
#  1) Cross-compiles QuickJS-ng v0.18.0 (`libqjs.so`) for arm64-v8a & x86_64 using Android NDK
#  2) Cross-compiles Pure-Rust `vidgrab-engine` JNI bridge (`libvidgrab_android.so`) for arm64-v8a & x86_64
#  3) Builds Android APK(s) via Gradle (universal + optional per-ABI split APKs)

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ANDROID_HOME="${ANDROID_HOME:-$HOME/Android/Sdk}"
NDK_DIR="${ANDROID_NDK_HOME:-$(ls -d "$ANDROID_HOME"/ndk/* 2>/dev/null | sort -V | tail -n 1)}"
CMAKE_DIR="${ANDROID_CMAKE_HOME:-$(ls -d "$ANDROID_HOME"/cmake/* 2>/dev/null | sort -V | tail -n 1)}"
CARGO_BIN="${CARGO_BIN:-$HOME/.cargo/bin/cargo}"
JAVA_HOME="${JAVA_HOME:-/usr/lib/jvm/java-21-openjdk}"

if [[ ! -d "$NDK_DIR" ]]; then
  echo "ERROR: Android NDK not found under $ANDROID_HOME/ndk" >&2
  exit 1
fi
if [[ ! -x "$CARGO_BIN" ]]; then
  CARGO_BIN="$(command -v cargo)"
fi

export ANDROID_HOME
export JAVA_HOME
export PATH="$JAVA_HOME/bin:$(dirname "$CARGO_BIN"):$NDK_DIR/toolchains/llvm/prebuilt/linux-x86_64/bin:$PATH"

NDK_BIN="$NDK_DIR/toolchains/llvm/prebuilt/linux-x86_64/bin"
STRIP="$NDK_BIN/llvm-strip"
BUILD_QJS="${BUILD_QJS:-0}"
BUILD_TYPE="${1:-release}"
SPLIT_ARGS=()
if [[ "${SPLIT_APKS:-0}" == "1" ]]; then
  SPLIT_ARGS+=("-PsplitApks=true")
fi

# Step 1: Build QuickJS-ng v0.18.0 if missing or forced via BUILD_QJS=1
if [[ "$BUILD_QJS" == "1" || ! -f "$SCRIPT_DIR/app/src/main/jniLibs/arm64-v8a/libqjs.so" || ! -f "$SCRIPT_DIR/app/src/main/jniLibs/x86_64/libqjs.so" ]]; then
  echo "==> Building QuickJS-ng v0.18.0 for Android (arm64-v8a, x86_64)..."
  QJS_TMP="$(mktemp -d)"
  trap 'rm -rf "$QJS_TMP"' EXIT
  curl -sSL "https://github.com/quickjs-ng/quickjs/archive/refs/tags/v0.18.0.tar.gz" -o "$QJS_TMP/qjs.tar.gz"
  echo "28bcd89aa3683fd2a946537e5ce3f11cc46b5cbf3383c7561aaef3df5ff9f1dd  $QJS_TMP/qjs.tar.gz" | sha256sum -c -
  tar -xzf "$QJS_TMP/qjs.tar.gz" -C "$QJS_TMP"
  for ABI in arm64-v8a x86_64; do
    "$CMAKE_DIR/bin/cmake" -S "$QJS_TMP/quickjs-0.18.0" -B "$QJS_TMP/b-$ABI" -G Ninja \
      -DCMAKE_MAKE_PROGRAM="$CMAKE_DIR/bin/ninja" \
      -DCMAKE_TOOLCHAIN_FILE="$NDK_DIR/build/cmake/android.toolchain.cmake" \
      -DANDROID_ABI="$ABI" \
      -DANDROID_PLATFORM=android-24 \
      -DCMAKE_BUILD_TYPE=Release \
      -DQJS_BUILD_EXAMPLES=OFF
    "$CMAKE_DIR/bin/cmake" --build "$QJS_TMP/b-$ABI" --target qjs_exe -j"$(nproc)"
    mkdir -p "$SCRIPT_DIR/app/src/main/jniLibs/$ABI"
    cp "$QJS_TMP/b-$ABI/qjs" "$SCRIPT_DIR/app/src/main/jniLibs/$ABI/libqjs.so"
    "$STRIP" "$SCRIPT_DIR/app/src/main/jniLibs/$ABI/libqjs.so"
  done
fi

# Step 2: Cross-compile Pure-Rust VidGrab Engine JNI bridge
echo "==> Building Pure-Rust vidgrab-engine JNI bridge (arm64-v8a, x86_64)..."
export CC_aarch64_linux_android="$NDK_BIN/aarch64-linux-android24-clang"
export CXX_aarch64_linux_android="$NDK_BIN/aarch64-linux-android24-clang++"
export AR_aarch64_linux_android="$NDK_BIN/llvm-ar"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$NDK_BIN/aarch64-linux-android24-clang"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS="-C link-arg=-Wl,-z,max-page-size=16384"

export CC_x86_64_linux_android="$NDK_BIN/x86_64-linux-android24-clang"
export CXX_x86_64_linux_android="$NDK_BIN/x86_64-linux-android24-clang++"
export AR_x86_64_linux_android="$NDK_BIN/llvm-ar"
export CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER="$NDK_BIN/x86_64-linux-android24-clang"
export CARGO_TARGET_X86_64_LINUX_ANDROID_RUSTFLAGS="-C link-arg=-Wl,-z,max-page-size=16384"

(
  cd "$SCRIPT_DIR/rust-bridge"
  "$CARGO_BIN" build --release --target aarch64-linux-android
  "$CARGO_BIN" build --release --target x86_64-linux-android
)

mkdir -p "$SCRIPT_DIR/app/src/main/jniLibs/arm64-v8a" "$SCRIPT_DIR/app/src/main/jniLibs/x86_64"
cp "$SCRIPT_DIR/rust-bridge/target/aarch64-linux-android/release/libvidgrab_android.so" \
   "$SCRIPT_DIR/app/src/main/jniLibs/arm64-v8a/libvidgrab_android.so"
cp "$SCRIPT_DIR/rust-bridge/target/x86_64-linux-android/release/libvidgrab_android.so" \
   "$SCRIPT_DIR/app/src/main/jniLibs/x86_64/libvidgrab_android.so"

# Step 3: Build Android APK via Gradle
echo "==> Building Android APK ($BUILD_TYPE)..."
cd "$SCRIPT_DIR"
if [[ "$BUILD_TYPE" == "debug" ]]; then
  ./gradlew assembleDebug "${SPLIT_ARGS[@]}" --no-daemon
  ls -lh "$SCRIPT_DIR/app/build/outputs/apk/debug/"*.apk
else
  ./gradlew assembleRelease "${SPLIT_ARGS[@]}" --no-daemon
  ls -lh "$SCRIPT_DIR/app/build/outputs/apk/release/"*.apk
fi
