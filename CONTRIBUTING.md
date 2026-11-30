# Contributing to Handover

Handover has a Rust daemon and CLI, an Android companion, native GTK4/libadwaita
control center and Messages apps, and a Quickshell reference client. The native
Google Messages client and helper live here.

## Repository layout

- `handoverd/` contains the daemon and its authoritative runtime state.
- `handoverctl/` contains the CLI.
- `handover-control/` contains the native Rust GTK4/libadwaita control center.
- `handover-messages/` contains the native Rust GTK4/libadwaita app.
- `handover-desktop/` contains the optional Linux desktop notification client.
  Its integration tests start a private session bus and need `dbus-daemon`
  and `playerctl`. They do not use the real desktop session or a phone.
- `crates/handover-core/` contains backend-independent domain types.
- `crates/handover-ipc/` contains the Unix-socket protocol.
- `crates/handover-native/` contains the Linux native transport.
- `crates/handover-gmessages/` contains the helper contract, normalization,
  staging, and supervision code. It does not contain Google protocol code.
- `crates/handover-google-messages/` contains the independent Google Messages
  protocol client and its daemon-supervised helper process. It depends on the
  helper contract, never the reverse.
- `android/` contains the Android companion.
- `quickshell/` contains the reference client.

## Change context

For contributors and coding agents, choose the references that match the change:

| Change | Read before editing |
| --- | --- |
| Public models or backend boundaries | [Design](DESIGN.md), then the affected `handover-core` types and backend adapter |
| Desktop IPC or client recovery | [Design](DESIGN.md), [IPC contract](docs/ipc.md), `crates/handover-ipc`, and the affected daemon and client handlers |
| Message persistence, drafts, or history recovery | [Storage and recovery](docs/message-storage.md), then the linked storage sources |
| Google Messages authentication, pairing, media, or helper lifecycle | [Native client](google-messages/README.md), [helper contract](docs/gmessages-helper.md), [protocol evidence](google-messages/protocol-evidence.md), and the native client sources |
| CLI arguments, man pages, or shell completions | `handoverctl/src/cli.rs` and [generated artifacts](docs/cli/operations.md#generated-artifacts) |
| App behavior or user-facing limits | The [user guide](docs/user-guide.md), its linked app guides, and [known limitations](docs/KNOWN_LIMITATIONS.md) |

Use [Prerequisites](#prerequisites) for build setup and [Verification](#verification)
for required checks. Update the affected guide or contract when behavior changes;
keep implementation history in commits.

Ordinary bugs go to GitHub Issues. Security reports go through
[SECURITY.md](SECURITY.md), not a public issue.

## Prerequisites

Install:

- Rust 1.91 or newer and Cargo.
- A C/C++ toolchain, CMake, pkg-config, and OpenSSL development headers for Linux builds.
- GTK 4.10 and libadwaita 1.4 or newer, with development headers. On Ubuntu
  24.04, install `libgtk-4-dev libadwaita-1-dev`.
- `cargo-deny` for dependency advisory, license, and source checks.
- A JDK and Android SDK for Android work.
- Qt Quickshell and `qmllint` for QML work.

The Android Gradle versions are declared in the Android build files.

## Verification

Run the Rust checks from the repository root:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check
```

Validate Google Messages credential storage against a real GNOME Keyring service:

```sh
python3 scripts/test-secret-service.py
```

This requires `dbus-daemon` and `gnome-keyring-daemon`. The launcher builds the
ignored integration test, creates a private bus with service activation disabled,
and gives GNOME Keyring temporary storage. It checks dummy credential updates,
lock/unlock notifications, persistence across service restart, deletion, and
invalid or duplicate records. It neither uses the desktop keyring nor contacts
Google. Run this launcher rather than invoking the ignored test on a desktop bus.

Validate the native Messages app and control center without a phone or desktop account:

```sh
python3 scripts/test-handover-messages.py
python3 scripts/test-handover-control.py
```

This requires `Xvfb` and `dbus-daemon`. It starts a private display, session bus,
state directories, and fake daemon. It exercises real GTK widgets and IPC,
including draft restore, search navigation, reconnects, lost send replies, and
single-instance application routing. The setup dialog uses a fake setup helper.
The control center runner covers pairing comparison, notification actions,
sharing, contact copy, and reconnect behavior with fictional devices.
Run these launchers rather than invoking the ignored GUI tests on your desktop.

CI compiles workspace tests once and passes their Cargo JSON manifest through
`HANDOVER_TEST_ARTIFACTS` to the credential and GUI runners. Without that variable,
the runners build their own test executable as before. A supplied manifest must
contain an existing executable for the requested test target; invalid manifests
fail rather than triggering another build. The Messages runner also builds its
ordinary application binary for the single-instance checks.

For visual checks, add `--screenshot /tmp/messages.png`, optionally with
`--dark` or `--width 760`. PNG capture needs ImageMagick `import` and contains
only the synthetic conversation on the private display.

Run the Android checks from `android/`:

```sh
./gradlew assembleDebug lintDebug testDebugUnitTest
```

Run the QML check from the repository root:

```sh
qmllint -I /usr/lib/qt6/qml quickshell/IpcRequest.qml quickshell/HandoverService.qml quickshell/example.qml quickshell/send.qml quickshell/pages/*.qml
```

The JavaScript checks and offscreen send-window fixture also run without a phone:

```sh
node --test quickshell/tests/*.test.mjs
python3 scripts/test-handover-send.py
```

Run all checks affected by a change.
Report checks that are unavailable on the current machine.

Check Linux installer behavior without changing the installed user services:

```sh
python3 scripts/test-install-from-dist.py
./scripts/dist.sh
python3 scripts/test-install-from-dist.py --archive dist/handover-0.4.4-x86_64-unknown-linux-gnu.tar.gz
```

The installer tests use private directories and service/IPC fixtures. They check
file placement, upgrades, launcher arguments, custom prefixes, and bounded IPC
readiness. They do not start the packaged daemon or validate phone behavior.
Pass `--previous-archive PATH` to check an upgrade from an existing tarball too.
Archive names follow the version and host triple printed by `dist.sh`.

For real installed-service checks, use a disposable Ubuntu 24.04 VM or CI runner
with `dbus-user-session`, `iproute2`, Python 3.12, and a running systemd system
manager. Native TCP port 24837 must be free. Build there with `build-essential`, `cmake`,
`pkg-config`, `libssl-dev`, `libgtk-4-dev`, and `libadwaita-1-dev`, then run:

```sh
sudo python3 scripts/test-package-runtime.py --disposable-environment \
  --archive dist/handover-0.4.4-x86_64-unknown-linux-gnu.tar.gz \
  --previous-archive /path/to/previous-release.tar.gz
```

This test creates temporary users and their systemd user managers, runs the
real installer and daemon, then removes the users. It checks clean installation
with a custom prefix, reinstallation, native listener ownership, IPC permissions,
preserved native identity, and replaced client assets. An earlier package that
fails with `218/CAPABILITIES` remains a failed baseline; the upgrade must recover
it. Identity preservation is still checked through a running current package.
Omitting `--previous-archive` checks reinstallation of the current build.
CI and release jobs use the published 0.4.0 tarball with a fixed SHA256 checksum.

## Running from the source tree

Stop the installed daemon before starting a source-tree instance:

```sh
systemctl --user stop handoverd
RUST_LOG=info cargo run -p handoverd
```

In another terminal, inspect the daemon through the source-tree CLI:

```sh
cargo run -p handoverctl -- devices
cargo run -p handoverctl -- monitor
```

The daemon owns state. Clients reconnect and ask for a fresh snapshot. They do
not keep their own authoritative copy.

## Development builds

Use `./scripts/handover-dev deploy` with one USB-connected or wirelessly paired
ADB device. It builds and installs **Handover Dev** beside Stable, preserving
both apps' data. With multiple devices, add `--serial DEVICE`.

`handover-dev build` prepares a new build without needing the phone connected.
Open the **Handover Dev** desktop launcher to switch to its isolated backend.
In the phone's Dev app, use **Updates → Get latest Dev build from laptop**, then
confirm installation. This uses the paired connection and verifies the APK's
package, version, and signing certificate. It needs no release, tag, or ADB
connection after initial setup.

Run `handover-dev stable` to restore the Stable desktop services. Dev keeps its
own discovery service, port, socket, state, and signing key. Keep
`~/.config/handover/dev/android.keystore` across builds so Dev can update in place.

## Android development

Build the debug APK from `android/`:

```sh
./gradlew assembleDebug
```

The output is
`android/app/build/outputs/apk/debug/app-debug.apk`. Native transport changes
must preserve the certificate identity and pairing model. Do not replace
certificate checks with permissive trust or disable TLS verification.

For production signing and CI keys, see [Releases](#releases).

Do not commit private device identifiers, credentials, pairing codes, message
content, or live logs.

## Google Messages client

The native protocol client lives in `crates/handover-google-messages`. It uses
[helper IPC v1](docs/gmessages-helper.md) to publish normalized state to the daemon.
Keep Google protocol details, cookies, tokens, and keys inside the helper process.
Normalized messages and staged media cross the contract under its validation and
size limits. Run the Rust workspace checks for client and contract changes.

## Releases

### Android signing

GitHub releases build `assembleRelease` with a dedicated signing key. Keep the
keystore and passwords backed up outside this repository. A lost signing key
prevents Android from installing later releases over the current app.

The production Android job uses a GitHub Actions environment named
`android-release` with required reviewers. Store these four production values
as secrets in that environment, and remove any repository copies:

- `HANDOVER_ANDROID_KEYSTORE_B64`
- `HANDOVER_ANDROID_STORE_PASSWORD`
- `HANDOVER_ANDROID_KEY_ALIAS`
- `HANDOVER_ANDROID_KEY_PASSWORD`

Repository secrets are available to jobs that omit the environment, so keeping
repository copies bypasses its review gate. Keep the production values separate
from `HANDOVER_DEV_KEYSTORE_B64`.

To migrate existing repository values without knowing or printing them, run the
manual `Migrate Android signing secrets` workflow from a reviewed commit and
approve its `android-release` job. It encrypts the existing values to the
environment's public key and uploads only ciphertext. Then run:

```sh
python3 scripts/migrate-android-signing.py install --run-id RUN_ID --commit FULL_COMMIT_SHA
```

The local command requires repository administration access through GitHub CLI.
It verifies the workflow run and destination key, installs all four environment
secrets, checks that they exist, then removes the repository copies. It preserves
the existing Android signing identity. The migration is incomplete until this
command succeeds. Remove the migration workflow after the move.

### Dev CI signing

The `dev` branch CI build uses a separate persistent Android key. Create it once
with the alias and passwords already used by the Dev build:

```sh
keytool -genkeypair -keystore handover-dev-ci.jks -storepass android \
  -keypass android -alias handover-dev -keyalg RSA -keysize 3072 \
  -validity 10000 -dname "CN=Handover Dev CI"
base64 -w0 handover-dev-ci.jks
```

Save the base64 output as the repository Actions secret
`HANDOVER_DEV_KEYSTORE_B64`. Keep the same keystore for future builds so
Android can update installed Dev builds. This CI key must remain separate from
the local Dev keystore and the production release key.

### Build and publish

Before tagging a release, manually run the `Release` workflow on the candidate
commit. It builds production-signed assets, validates Linux upgrades, and verifies
checksums and provenance without creating a tag or publishing a release. The
verified files are saved as a release-candidate workflow artifact. Release notes
list every commit since the preceding version tag, including direct commits and
merged branch history. A later `vX.Y.Z` tag builds and publishes the release
through the same verification steps.

Edit release notes on GitHub Releases. To update the downloadable notes, run
`Refresh release notes` with the release tag. It copies the published body,
verifies the existing binaries, and uploads updated notes and checksums with
new provenance. Release notes are not stored in the repository.

Download verification commands are in [Verify downloads](README.md#verify-downloads).

## Code and review expectations

- Keep public models and IPC semantics independent of backend names and
  protocols.
- Treat daemon snapshots as authoritative after reconnects and restarts.
- Report command acceptance separately from delivery or eventual effect.
- Bound queues, retries, frame sizes, and stored windows.
- Use established cryptographic libraries and keep secrets out of logs.
- Add tests for changes to validation, protocol parsing, recovery, trust, or
  delivery status.
- Keep changes focused and explain behavior changes.

Use `area: imperative` subjects, matching `git log` on `main`. Do not commit
generated build output, credentials, local state, or private test data.
