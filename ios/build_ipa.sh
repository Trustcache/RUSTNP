#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
IOS_DIR="$ROOT_DIR/ios"
BUILD_DIR="$IOS_DIR/build"
DERIVED_DIR="$BUILD_DIR/DerivedData"
PAYLOAD_DIR="$BUILD_DIR/Payload"
IPA_PATH="$BUILD_DIR/NPGo-unsigned.ipa"

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "Error: Building an iOS .ipa requires macOS with Xcode installed." >&2
  exit 1
fi

for cmd in cargo rustup xcodebuild xcodegen zip; do
  if ! command -v "$cmd" >/dev/null 2>&1; then
    echo "Error: '$cmd' is not installed." >&2
    exit 1
  fi
done

echo "==> Ensuring Rust iOS target aarch64-apple-ios is installed..."
rustup target add aarch64-apple-ios

echo "==> Building Rust static library (aarch64-apple-ios, release)..."
cd "$ROOT_DIR"
cargo rustc --release --target aarch64-apple-ios -p apprewrite-app --crate-type staticlib

echo "==> Generating Xcode project via XcodeGen..."
cd "$IOS_DIR"
xcodegen generate

echo "==> Compiling unsigned iOS app bundle..."
rm -rf "$BUILD_DIR"
mkdir -p "$PAYLOAD_DIR"

xcodebuild \
  -project "$IOS_DIR/NPGo.xcodeproj" \
  -scheme NPGo \
  -configuration Release \
  -sdk iphoneos \
  -arch arm64 \
  -derivedDataPath "$DERIVED_DIR" \
  CODE_SIGN_IDENTITY="" \
  CODE_SIGNING_REQUIRED=NO \
  CODE_SIGNING_ALLOWED=NO \
  build

APP_PATH="$DERIVED_DIR/Build/Products/Release-iphoneos/NPGo.app"
if [[ ! -d "$APP_PATH" ]]; then
  echo "Error: Expected NPGo.app at $APP_PATH" >&2
  exit 1
fi

echo "==> Packaging unsigned IPA..."
cp -R "$APP_PATH" "$PAYLOAD_DIR/NPGo.app"
cd "$BUILD_DIR"
zip -qry "$IPA_PATH" Payload

echo "==> Done! Unsigned IPA created at:"
echo "    $IPA_PATH"
