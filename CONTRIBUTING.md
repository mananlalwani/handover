# Contributing to Handover

## Repository layout

- `handoverd/` — daemon, authoritative runtime state, and in-process desktop notification/MPRIS bridge (`src/desktop/`).
- `handoverctl/` — CLI client (`handoverctl`) and man/completion generator (`handoverctl-gen`).
- `handover-control/` — unified GTK4/libadwaita app (control center and Messages window via `--messages` or the `handover-messages` symlink).
- `crates/handover-core/` — backend-independent domain models.
- `crates/handover-ipc/` — local Unix-socket protocol.
- `crates/handover-native/` — Linux native TLS transport and pairing.
- `crates/handover-google-messages/` — independent Google Messages client, normalized contract, media staging, and in-process service.
- `android/` — Kotlin Android companion app.

## Change context

| Change | Read before editing |
| --- | --- |
| Public models or backend boundaries | [Design](DESIGN.md), affected `handover-core` types, and backend adapter |
| Desktop IPC or client recovery | [Design](DESIGN.md), [IPC contract](docs/ipc.md), `crates/handover-ipc` |
| Google Messages auth, pairing, media, or service lifecycle | [Native client](google-messages/README.md), [service contract](docs/gmessages-helper.md), [protocol evidence](google-messages/protocol-evidence.md) |
| CLI arguments, man pages, or completions | `handoverctl/src/cli.rs` (regenerate with `cargo run -p handoverctl --bin handoverctl-gen -- <out-dir>`) |
| User-facing behavior or limits | [User guide](docs/user-guide.md) |

Report bugs via GitHub Issues; report security issues privately per [SECURITY.md](SECURITY.md).

## Prerequisites

- Rust 1.91+ and Cargo
- C/C++ toolchain, CMake, `pkg-config`, OpenSSL dev headers
- GTK 4.10+ and libadwaita 1.4+ dev headers (`libgtk-4-dev libadwaita-1-dev` on Ubuntu 24.04)
- `cargo-deny`
- JDK and Android SDK (for Android work)

## Verification

Run the Rust checks from the repo root:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check
```

Run the isolated integration suites when touching credentials or GTK apps (requires `dbus-daemon`, `gnome-keyring-daemon`, and `Xvfb`; pass `--screenshot /tmp/out.png` to GUI runners with ImageMagick `import` for visual checks):

```sh
python3 scripts/test-secret-service.py
python3 scripts/test-handover-messages.py
python3 scripts/test-handover-control.py
```

Run Android checks from `android/`:

```sh
./gradlew assembleDebug lintDebug testDebugUnitTest
```

For the optional camera and photo import checks, use an English Android 15 Dev emulator with an emulated rear camera supporting 1280×720. Start the disposable AVD with `-read-only -no-snapshot -no-audio -camera-back emulated`. Set `ANDROID_SERIAL` to its emulator serial. These tests grant camera, microphone and storage access and drive the system folder picker. Use a fresh AVD and discard the session afterward.

From `android/`, with the Dev signing key configured, run

```sh
./gradlew -PhandoverTestBuildType=dev assembleDev assembleDevAndroidTest
adb install -r -t app/build/outputs/apk/dev/app-dev.apk
adb install -r -t app/build/outputs/apk/androidTest/dev/app-dev-androidTest.apk
adb shell pm grant org.handover.android.dev android.permission.CAMERA
adb shell pm grant org.handover.android.dev android.permission.RECORD_AUDIO
adb shell cmd appops set --uid org.handover.android.dev MANAGE_EXTERNAL_STORAGE allow
adb shell am instrument -w -r -e syntheticCamera true -e photoPicker true \
  -e class org.handover.android.CameraSessionInstrumentedTest,org.handover.android.PhotoImportInstrumentedTest,org.handover.android.MarkupInstrumentedTest \
  org.handover.android.dev.test/androidx.test.runner.AndroidJUnitRunner
```

Check for three `INSTRUMENTATION_STATUS_CODE: 0` results. The runner can include skipped tests in its final count. The camera test checks encoded frames, microphone packets, mute and background shutdown using an in-memory receiver. It cannot measure physical microphone fidelity or end-to-end latency.

Check Linux packaging and installer behavior without touching your installed services:

```sh
python3 scripts/test-install-from-dist.py
./scripts/dist.sh
python3 scripts/test-install-from-dist.py --archive dist/handover-VERSION-x86_64-unknown-linux-gnu.tar.gz
```

For real systemd install/upgrade checks in a disposable Ubuntu 24.04 VM or CI runner (port `24837` free):

```sh
sudo python3 scripts/test-package-runtime.py --disposable-environment \
  --archive dist/handover-VERSION-x86_64-unknown-linux-gnu.tar.gz \
  --previous-archive /path/to/previous-release.tar.gz
```

## Running from source

Stop the installed daemon before running from the source tree:

```sh
systemctl --user stop handoverd
RUST_LOG=info cargo run -p handoverd
```

In another terminal:

```sh
cargo run -p handoverctl -- devices
cargo run -p handoverctl -- monitor
```

## Development builds

Use `./scripts/handover-dev deploy` with one USB or wirelessly paired ADB device (`--serial DEVICE` if multiple) to build and install **Handover Dev** alongside Stable without touching Stable data.

- `handover-dev build` builds a new Dev APK/desktop bundle without the phone connected.
- Launch **Handover Dev** on desktop and use **Updates → Get latest Dev build from laptop** on the phone to update over the paired connection.
- `handover-dev stable` restores the Stable desktop service.
- Keep `~/.config/handover/dev/android.keystore` so Dev updates in place.

## Android development

Build a debug APK from `android/` with `./gradlew assembleDebug` (`android/app/build/outputs/apk/debug/app-debug.apk`). Never weaken TLS verification or certificate pinning, and never commit device IDs, credentials, pairing codes, message content, or live logs.

## Google Messages client

`crates/handover-google-messages` implements the independent MIT protocol client and in-process service for `handoverd` (see [docs/gmessages-helper.md](docs/gmessages-helper.md)). Keep Google protocol types, cookies, tokens, and keys below the normalized contract, and never import or vendor AGPL code.

## Releases

### Android signing

- **Production:** Built with `assembleRelease` using secrets stored only in the protected `android-release` GitHub Actions environment (`HANDOVER_ANDROID_KEYSTORE_B64`, `HANDOVER_ANDROID_STORE_PASSWORD`, `HANDOVER_ANDROID_KEY_ALIAS`, `HANDOVER_ANDROID_KEY_PASSWORD`). Back up the keystore outside the repo; losing it breaks in-place APK upgrades.
- **Dev CI:** Uses a separate persistent repository secret (`HANDOVER_DEV_KEYSTORE_B64`). Generate once with `keytool` (`-alias handover-dev`, store/key password `android`, RSA 3072) and keep it separate from local Dev and production keys.

### Build and publish

1. Run the manual `Release` workflow on a candidate commit to verify signed assets, Linux upgrades, checksums, and provenance without publishing.
2. Push a `vX.Y.Z` tag to build and publish the GitHub Release.
3. Edit curated release notes directly on GitHub Releases (release notes are not stored in the repository). Run `Refresh release notes` if you want to regenerate the downloadable `RELEASE_NOTES.md` asset and `SHA256SUMS`.

Download verification commands are in [Verify downloads](README.md#verify-downloads).

## Code and review expectations

- Keep public models and IPC independent of backend names and protocols.
- Treat daemon snapshots as authoritative after reconnects and restarts.
- Distinguish command acceptance from eventual delivery or effect.
- Bound queues, retries, frame sizes, and stored windows.
- Use established cryptographic libraries and keep secrets out of logs.
- Add tests for validation, protocol parsing, recovery, trust, or delivery status changes.
- Use `area: imperative` commit subjects matching `git log` on `main`.
