# NPGo iOS Port — Building & Sideloading the `.ipa`

This folder contains the native UIKit / WebKit / AVFoundation / UserNotifications bridge for iOS, XcodeGen project configuration (`project.yml`), and an automated `.ipa` packaging script (`build_ipa.sh`).

## Option A: Build an `.ipa` without a Mac (GitHub Actions)

1. Push the `npgorust-ios` directory as the root of a GitHub repository.
2. Open the **Actions** tab in your GitHub repository and select **Build iOS IPA** (runs on `macos-latest`).
3. Click **Run workflow** (or push to `main`/`master`).
4. When the workflow finishes, download **`NPGo-unsigned-ipa`** from **Artifacts** and unzip it to get `NPGo-unsigned.ipa`.
5. Sideload `NPGo-unsigned.ipa` onto your iPhone/iPad using **SideStore**, **AltStore**, **Sideloadly**, or **TrollStore**.

## Option B: Build locally on macOS

### Prerequisites
- Xcode (with iOS SDK installed) and Xcode Command Line Tools (`xcode-select --install`)
- Rust toolchain (`curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh`)
- XcodeGen (`brew install xcodegen`)

### Build command
From the repository root (`npgorust-ios/`):

```bash
chmod +x ios/build_ipa.sh
./ios/build_ipa.sh
```

The script compiles `libapprewrite_app.a` for `aarch64-apple-ios`, generates `ios/NPGo.xcodeproj`, builds `NPGo.app` unsigned, and outputs:

```
ios/build/NPGo-unsigned.ipa
```

Then install `ios/build/NPGo-unsigned.ipa` using your preferred sideloading tool (SideStore, AltStore, Sideloadly, or TrollStore).
