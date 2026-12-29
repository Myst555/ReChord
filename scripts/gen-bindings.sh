#!/usr/bin/env bash
# Turns rust-core/src/api.rs into Kotlin code the app can call.
# Re-run this every time api.rs changes.
#
# By default generates into:
#   - app/src/generated/kotlin
set -euo pipefail
cd "$(dirname "$0")/.."

ABI="${DAZZIT_ABI:-arm64-v8a}"
case "$ABI" in
  arm64-v8a|armeabi-v7a) ;;
  *) echo "Unsupported Android ABI: $ABI" >&2; exit 2 ;;
esac
LIB="app/src/main/jniLibs/$ABI/libdazzit_core.so"
if [ ! -f "$LIB" ]; then
  echo "Missing $LIB — run scripts/build-rust.sh first" >&2
  exit 1
fi

echo "→ Generating Kotlin bindings into app/src/generated/kotlin"
rm -rf "app/src/generated/kotlin"
mkdir -p "app/src/generated/kotlin"
cargo run -q -p uniffi-bindgen -- generate \
  --library "$LIB" --language kotlin --out-dir "app/src/generated/kotlin"
