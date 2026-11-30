# Handover

Handover connects an Android phone to a Linux desktop. It shares files, links,
and clipboard contents, shows phone notifications, controls media playback,
and exposes calls and contacts. The Android app also provides presentation,
pointer, keyboard, and Linux volume controls.

`handoverd` runs in the background. Use `handoverctl` in a terminal, the native
control center or Messages app, or the included Quickshell reference client.
The Android app connects directly to the native Linux backend.

Handover is pre-1.0. Some features need Android permissions or depend on the
phone model. The IPC contract is still experimental. See the [known
limitations](docs/KNOWN_LIMITATIONS.md) for current gaps and test coverage.

## Install

### Linux

Download the Linux tarball and `SHA256SUMS` from
[Releases](https://github.com/mananlalwani/handover/releases). Check the archive
and its GitHub provenance attestation with the commands below, then unpack it
and run `./install.sh` from the extracted directory. Release builds target x86_64
Linux with glibc and are built on Ubuntu 24.04.
They use the system OpenSSL 3 libraries. The native Messages app also needs
GTK 4.10 or newer and libadwaita 1.4 or newer. Locally built tarballs inherit their
builder's library requirements, which `BUILD.txt` records.

Remote desktop needs GStreamer with the base and good plugins. Sharing a Linux
screen also needs Wayland, PipeWire, and a working desktop screen-capture portal.
Each session requires approval on the device sharing its screen.

The installer copies binaries to `~/.local/bin` and starts `handoverd` as a
systemd user service. Add `~/.local/bin` to your shell's `PATH`, then check:

```sh
systemctl --user status handoverd
handoverctl devices
```

Set `PREFIX` to choose a different binary directory, such as
`PREFIX="$HOME/apps/handover" ./install.sh`. The generated services use that
prefix. Assets and service units follow `XDG_DATA_HOME`, which defaults to
`~/.local/share`. Installation succeeds after the daemon answers an IPC request.

To build from source, install Rust, a C/C++ toolchain, CMake, pkg-config, and
OpenSSL, GTK4, and libadwaita development headers, then run:

```sh
git clone https://github.com/mananlalwani/handover.git
cd handover
make install-user
# Optional Google Messages sign-in using an installed Chromium browser:
make install-user GOOGLE_MESSAGES_SETUP=1
```

On Arch Linux, you can build a system package from the clone instead:

```sh
cd packaging/arch/handover-git
makepkg -si
systemctl --user enable --now handoverd.service
```

If you previously used `make install-user`, follow the
[Arch installation guide](packaging/arch/README.md) to switch installations.

### Development builds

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

Release assets include `SHA256SUMS` and a GitHub build provenance attestation
for the Linux archive and Android APK. After downloading an artifact and
`SHA256SUMS`, verify both from the directory containing them with GitHub CLI
installed and authenticated:

```sh
sha256sum --check --ignore-missing SHA256SUMS
gh attestation verify handover-VERSION-x86_64-unknown-linux-gnu.tar.gz \
  --repo mananlalwani/handover \
  --signer-workflow mananlalwani/handover/.github/workflows/release.yml
gh attestation verify handover-android-VERSION.apk \
  --repo mananlalwani/handover \
  --signer-workflow mananlalwani/handover/.github/workflows/release.yml
```

Replace `VERSION` with the release version. The checksum catches file changes;
the attestation command verifies that GitHub recorded the archive as an output
of this repository's workflow.

Before tagging a release, manually run the `Release` workflow on the candidate
commit. It builds production-signed assets, validates Linux upgrades, and verifies
checksums and provenance without creating a tag or publishing a release. The
verified files are saved as a release-candidate workflow artifact. Release notes
combine `docs/releases/VERSION.md` with every commit since the preceding version
tag, including direct commits and merged branch history. A later `vX.Y.Z` tag
builds and publishes the release through the same verification steps.

To correct published release notes, run `Refresh release notes` with the release
tag. It uses the current curated notes and the tagged commit range, verifies the
existing binaries, and publishes updated notes and checksums with new provenance.

### Android and pairing

Install the signed Android APK from [Releases](https://github.com/mananlalwani/handover/releases),
or follow the [build instructions](CONTRIBUTING.md) for a local debug build.
Open Handover on the phone and enable the connection while the phone and
computer can reach each other. The Updates page checks GitHub for later signed
releases and verifies the downloaded APK before asking Android to install it.

APKs from v0.3.2 and earlier used changing debug signing keys. To switch to
signed releases, uninstall the old app, install the new APK, and pair again.
Android cannot install an APK signed with a different key over the old app.

On Linux, list pending pairing requests:

```sh
handoverctl native pending
```

Compare the eight-digit code shown on Linux with the code on the phone. Approve
the request only when they match:

```sh
handoverctl native pair <pending-id> <eight-digit-code>
handoverctl devices
```

If discovery does not find the computer, enter its address and port `24837` in
the Android app. A reachable Tailscale address works too. Grant the Android
permissions for the capabilities you want to use.

### Send from Android to PC

In another app, choose Share, then Send to PC, and confirm the paired computer.
The phone must be connected. You can share an HTTP(S) link or up to 32 files,
with a 100 MiB limit per file. Files arrive in your desktop Downloads directory
under `Handover/YYYY-MM-DD_HH-MM-SS/`, using the PC's local date and time. Original
filenames are preserved; simultaneous transfers get a numbered folder suffix.
Check Handover's transfer history for results.
Plain text without a web link is not supported by this action.

### Native control center

Open **Handover** from your launcher or run `handover-control`. It brings device
status and pairing, notifications, file/link sharing, recent transfer activity,
synced contacts, and phone media controls into one native app. It uses the same
daemon as Messages. See the [control center guide](docs/control-center.md).
`handover-gui` prefers this app; `handover-gui --qml` opens the reference client.

### Native Messages app

Launch `handover-messages` from the terminal or open Handover Messages in your
application launcher. It reads conversations through the daemon, searches saved
messages, restores drafts, and sends replies when the account is connected.
See the [Messages app guide](docs/messages-app.md) for shortcuts, account setup,
and the limits of saved history and send confirmation.

### Optional desktop interface

`handover-desktop` mirrors phone notifications through the Linux desktop
notification service and exposes phone media with a known playback state as local MPRIS
players. It runs without Quickshell. Installations do not enable it
automatically. It also shows new incoming message alerts, with actions that
open the native Messages app. Recovered message snapshots stay silent. Start it
when you want desktop alerts and media controls:

```sh
systemctl --user enable --now handover-desktop.service
```

The desktop actions shown by a notification come from the phone. Dismiss is
available only when the phone marks that notification clearable. Closing or
letting a desktop popup expire does not dismiss the notification on the phone.
Existing snapshot entries establish a silent baseline; live notification events
create alerts. The client tracks up to 512 notifications. Inline replies are
not supported by this client. Each phone media session gets its own MPRIS
player, with a limit of 32 sessions and 64 remembered device records. The bridge omits
players whose playback state is unknown. It supports only controls advertised
by the phone: Play, Pause, Play/Pause, Next, and Previous. It does not expose
seeking or volume changes. Position shows the latest value reported by the
phone. Commands are accepted for delivery, not proof that playback changed,
and the bridge does not retry them.

Desktop media panels discover the phone players automatically. With `playerctl`,
list them with `playerctl --list-all`, then use a listed name such as
`playerctl --player=handover.player1 play-pause`. Names can change after
reconnection. Media controls also work when no desktop notification service is
running.

With Quickshell installed, launch the reference client:

```sh
quickshell --path ~/.local/share/handover/quickshell/example.qml
```

For an Arch package installation, use
`/usr/share/handover/quickshell/example.qml`. The [Quickshell
guide](quickshell/README.md) documents its views and QML API.

## Everyday use

Replace `"Phone"` with a device name or ID from `handoverctl devices`.

```sh
handoverctl devices
handoverctl notifications
handoverctl media
handoverctl audio start "Phone"
handoverctl audio stop "Phone"
handoverctl send-url "Phone" https://example.com
handoverctl send-file "Phone" ./photo.jpg
handoverctl clipboard "Phone" "Text to copy to the phone"
handoverctl notify "Phone" app title body
handoverctl monitor
```

The [laptop audio guide](docs/laptop-audio.md) covers phone playback,
dependencies, and latency limits.

To send the current Wayland clipboard, run `handoverctl clipboard "Phone"`
without a text argument. For the other direction, use "Send current clipboard
to Linux" in the Android app. Background clipboard mirroring is an opt-in
Android setting and is off by default.

A successful command means the backend accepted the request. When available,
completion and state updates appear in `handoverctl monitor`.

The [user guide](docs/user-guide.md) covers setup, permissions, troubleshooting,
and removal. The [CLI reference](docs/cli/handoverctl.md) is also available as
`man handoverctl` after installation.

## Optional integrations

Google Messages SMS/RCS support uses the native MIT helper included with
Handover. It still requires Google Messages on the phone and Google's service.
See the [setup guide](docs/user-guide.md#google-messages). Credentials stay in
the helper and desktop credential store.

The optional setup component discovers installed Chromium browsers and lets
you choose one. It needs Python 3, with no Handover extension or browser
download. Tarball installs offer this component interactively, or accept
`./install.sh --with-google-messages-setup`.

## Development and support

See [Contributing](CONTRIBUTING.md) for build and test instructions,
[Design](DESIGN.md) for the architecture, the [desktop IPC contract](docs/ipc.md)
for client integration, and the [Roadmap](ROADMAP.md) for planned work.

Report bugs through [GitHub Issues](https://github.com/mananlalwani/handover/issues).
For security vulnerabilities, follow [SECURITY.md](SECURITY.md) and use private
reporting.

Handover's original code is licensed under [MIT](LICENSE). Included UKEY2 code
retains Apache-2.0 licensing; see [third-party notices](THIRD_PARTY_NOTICES.md).
